//! Record handles and values only; client pNext chains expire on return

use crate::abi::{Allocator, Dispatch, Object, array, find};
use crate::memory::{Direction, Transfer};
use crate::query::{CopyResults, Query};
use events::Signal;
use std::collections::VecDeque;

pub mod events;
use crate::session::{Operation, Scope};
use lye::{VkResult, vk};

const INVALID: vk::Result = vk::Result::ERROR_VALIDATION_FAILED_EXT;

pub struct Pool {
    buffers: Vec<vk::CommandBuffer>,
    device: vk::Device,
}

impl Drop for Pool {
    fn drop(&mut self) {
        for buffer in self.buffers.drain(..) {
            unsafe { buffer.destroy_child(self.device) };
        }
    }
}

impl Object for vk::CommandPool {
    type Data = Pool;
}
impl Object for vk::CommandBuffer {
    type Data = Dispatch<Recorder>;
}

pub unsafe extern "system" fn create_pool(
    device: vk::Device,
    _: *const vk::CommandPoolCreateInfo,
    _: Allocator,
    out: *mut vk::CommandPool,
) -> vk::Result {
    unsafe {
        out.write(vk::CommandPool::allocate(Pool {
            buffers: Vec::new(),
            device,
        }))
    };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy_pool(
    device: vk::Device,
    pool: vk::CommandPool,
    _: Allocator,
) {
    unsafe { pool.destroy_child(device) };
}

pub unsafe extern "system" fn allocate(
    _: vk::Device,
    info: *const vk::CommandBufferAllocateInfo,
    out: *mut vk::CommandBuffer,
) -> vk::Result {
    let i = unsafe { &*info };
    let pool = unsafe { i.command_pool.exclusive() };
    for index in 0..i.command_buffer_count {
        let cmd = vk::CommandBuffer::allocate(Dispatch::new(Recorder::default()));
        pool.buffers.push(cmd);
        unsafe { out.add(index as usize).write(cmd) };
    }
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn free(
    device: vk::Device,
    pool: vk::CommandPool,
    count: u32,
    buffers: *const vk::CommandBuffer,
) {
    let freed = unsafe { array(buffers, count) };
    unsafe { pool.exclusive() }
        .buffers
        .retain(|cmd| !freed.contains(cmd));
    for cmd in freed {
        unsafe { cmd.destroy_child(device) };
    }
}

enum Command {
    Copy(Transfer),
    Secondary(vk::CommandBuffer),
    Signal(vk::Event, Signal),
    Wait(vk::Event),
    Timestamp(Query),
    CopyQueries(CopyResults),
    ResetQueries(Query, u32),
    Video(Scope, Operation, Option<Query>),
}

#[derive(Default)]
pub struct Recorder {
    state: RecordingState,
    commands: Vec<Command>,
}

#[derive(Default)]
enum RecordingState {
    #[default]
    Initial,
    Recording,
    Coding(Scope),
    Querying(Scope, Query),
    Executable,
    Invalid(vk::Result),
}

enum Event {
    Reset,
    Begin,
    End,
    Outside(Command),
    Sync(Command),
    Invalid,
    BeginCoding(Scope),
    EndCoding,
    BeginQuery(Query),
    EndQuery(Query),
    Video(VkResult<Operation>, Option<Query>),
}

impl Recorder {
    fn step(&mut self, event: Event) -> vk::Result {
        use RecordingState as S;
        match (&self.state, event) {
            (_, Event::Reset) => {
                self.commands.clear();
                self.state = S::Initial;
            }
            (S::Initial | S::Executable | S::Invalid(_), Event::Begin) => {
                self.commands.clear();
                self.state = S::Recording;
            }
            (S::Invalid(e), _) => return *e,
            (S::Recording, Event::End) => self.state = S::Executable,
            (S::Recording, Event::Outside(command))
            | (S::Recording | S::Coding(_) | S::Querying(..), Event::Sync(command)) => {
                self.commands.push(command)
            }
            (S::Recording, Event::BeginCoding(scope)) => self.state = S::Coding(scope),
            (S::Coding(_), Event::EndCoding) => self.state = S::Recording,
            (S::Coding(scope), Event::BeginQuery(q)) => self.state = S::Querying(*scope, q),
            (S::Querying(scope, current), Event::EndQuery(q)) if *current == q => {
                self.state = S::Coding(*scope)
            }
            (S::Querying(scope, q), Event::Video(Ok(op), None)) => {
                self.commands.push(Command::Video(*scope, op, Some(*q)))
            }
            (S::Coding(scope), Event::Video(Ok(op), inline)) => {
                self.commands.push(Command::Video(*scope, op, inline))
            }
            (_, Event::Video(Err(e), _)) => self.state = S::Invalid(e),
            _ => self.state = S::Invalid(INVALID),
        }
        if let S::Invalid(e) = self.state {
            e
        } else {
            vk::Result::SUCCESS
        }
    }
}

unsafe fn record(cmd: vk::CommandBuffer, event: Event) -> vk::Result {
    unsafe { cmd.exclusive() }.data.step(event)
}

pub unsafe extern "system" fn reset_pool(
    _: vk::Device,
    pool: vk::CommandPool,
    _: vk::CommandPoolResetFlags,
) -> vk::Result {
    for &cmd in &unsafe { pool.get() }.buffers {
        unsafe { record(cmd, Event::Reset) };
    }
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn reset(
    cmd: vk::CommandBuffer,
    _: vk::CommandBufferResetFlags,
) -> vk::Result {
    unsafe { record(cmd, Event::Reset) }
}
pub unsafe extern "system" fn begin(
    cmd: vk::CommandBuffer,
    _: *const vk::CommandBufferBeginInfo,
) -> vk::Result {
    unsafe { record(cmd, Event::Begin) }
}
pub unsafe extern "system" fn end(cmd: vk::CommandBuffer) -> vk::Result {
    unsafe { record(cmd, Event::End) }
}

// Commands run in order over coherent memory; layouts share a single representation
pub unsafe extern "system" fn barrier(
    _: vk::CommandBuffer,
    _: vk::PipelineStageFlags,
    _: vk::PipelineStageFlags,
    _: vk::DependencyFlags,
    _: u32,
    _: *const vk::MemoryBarrier,
    _: u32,
    _: *const vk::BufferMemoryBarrier,
    _: u32,
    _: *const vk::ImageMemoryBarrier,
) {
}
pub unsafe extern "system" fn barrier2(_: vk::CommandBuffer, _: *const vk::DependencyInfo) {}

mod transfer;
pub use transfer::*;

pub unsafe extern "system" fn reset_queries(
    cmd: vk::CommandBuffer,
    pool: vk::QueryPool,
    index: u32,
    count: u32,
) {
    unsafe {
        record(
            cmd,
            Event::Outside(Command::ResetQueries(Query { pool, index }, count)),
        )
    };
}

pub unsafe extern "system" fn begin_query(
    cmd: vk::CommandBuffer,
    pool: vk::QueryPool,
    index: u32,
    _: vk::QueryControlFlags,
) {
    unsafe { record(cmd, Event::BeginQuery(Query { pool, index })) };
}

pub unsafe extern "system" fn end_query(cmd: vk::CommandBuffer, pool: vk::QueryPool, index: u32) {
    unsafe { record(cmd, Event::EndQuery(Query { pool, index })) };
}

pub unsafe extern "system" fn begin_video(
    cmd: vk::CommandBuffer,
    info: *const vk::VideoBeginCodingInfoKHR,
) {
    let i = unsafe { &*info };
    let scope = Scope {
        session: i.video_session,
        params: i.video_session_parameters,
    };
    unsafe { record(cmd, Event::BeginCoding(scope)) };
}

pub unsafe extern "system" fn end_video(
    cmd: vk::CommandBuffer,
    _: *const vk::VideoEndCodingInfoKHR,
) {
    unsafe { record(cmd, Event::EndCoding) };
}

pub unsafe extern "system" fn control(
    cmd: vk::CommandBuffer,
    info: *const vk::VideoCodingControlInfoKHR,
) {
    let i = unsafe { &*info };
    if i.flags.contains(vk::VideoCodingControlFlagsKHR::RESET) {
        unsafe { record(cmd, Event::Video(Ok(Operation::Reset), None)) };
    }
    if i.flags
        .contains(vk::VideoCodingControlFlagsKHR::ENCODE_RATE_CONTROL)
    {
        let rate = unsafe { find::<vk::VideoEncodeRateControlInfoKHR>(i.p_next) }
            .ok_or(INVALID)
            .and_then(|control| unsafe { crate::encode::Rate::read(control) });
        unsafe { record(cmd, Event::Video(rate.map(Operation::RateControl), None)) };
    }
}

unsafe fn inline(next: *const std::ffi::c_void) -> Option<Query> {
    unsafe { find::<vk::VideoInlineQueryInfoKHR>(next) }.map(|i| Query {
        pool: i.query_pool,
        index: i.first_query,
    })
}

pub unsafe extern "system" fn decode(cmd: vk::CommandBuffer, info: *const vk::VideoDecodeInfoKHR) {
    unsafe {
        record(
            cmd,
            Event::Video(Operation::decode(&*info), inline((*info).p_next)),
        )
    };
}

pub unsafe extern "system" fn encode(cmd: vk::CommandBuffer, info: *const vk::VideoEncodeInfoKHR) {
    unsafe {
        record(
            cmd,
            Event::Video(Operation::encode(&*info), inline((*info).p_next)),
        )
    };
}

pub unsafe extern "system" fn execute_commands(
    cmd: vk::CommandBuffer,
    count: u32,
    buffers: *const vk::CommandBuffer,
) {
    for &buffer in unsafe { array(buffers, count) } {
        unsafe { record(cmd, Event::Outside(Command::Secondary(buffer))) };
    }
}

pub unsafe extern "system" fn trim(
    _: vk::Device,
    pool: vk::CommandPool,
    _: vk::CommandPoolTrimFlags,
) {
    unsafe { pool.exclusive() }.buffers.shrink_to_fit();
}

// The device group has one member; the only valid mask is 1
pub unsafe extern "system" fn set_device_mask(_: vk::CommandBuffer, _: u32) {}

pub unsafe extern "system" fn timestamp(
    cmd: vk::CommandBuffer,
    _: vk::PipelineStageFlagBits,
    pool: vk::QueryPool,
    index: u32,
) {
    unsafe { record(cmd, Event::Sync(Command::Timestamp(Query { pool, index }))) };
}

pub unsafe extern "system" fn timestamp2(
    cmd: vk::CommandBuffer,
    _: vk::PipelineStageFlags2,
    pool: vk::QueryPool,
    index: u32,
) {
    unsafe { record(cmd, Event::Sync(Command::Timestamp(Query { pool, index }))) };
}

pub unsafe extern "system" fn copy_queries(
    cmd: vk::CommandBuffer,
    pool: vk::QueryPool,
    index: u32,
    count: u32,
    dst: vk::Buffer,
    offset: u64,
    stride: u64,
    flags: vk::QueryResultFlags,
) {
    let copy = CopyResults {
        first: Query { pool, index },
        count,
        dst,
        offset,
        stride,
        flags,
    };
    unsafe { record(cmd, Event::Outside(Command::CopyQueries(copy))) };
}

pub(crate) enum Dependency {
    Signal(vk::Event),
    Queries(Query, u32),
}

impl Dependency {
    pub(crate) unsafe fn ready(&self) -> bool {
        match *self {
            Self::Signal(event) => *unsafe { event.get() }.lock().unwrap() == Signal::Set,
            Self::Queries(first, count) => unsafe { first.available(count) },
        }
    }
}

// The cursor belongs to the submission; simultaneous use shares only immutable recordings
#[derive(Default)]
pub(crate) struct Execution(VecDeque<(vk::CommandBuffer, usize)>);

impl Execution {
    pub(crate) fn new(buffers: impl Iterator<Item = vk::CommandBuffer>) -> Self {
        Self(buffers.map(|buffer| (buffer, 0)).collect())
    }

    pub(crate) unsafe fn run(&mut self) -> VkResult<Option<Dependency>> {
        while let Some((cmd, next)) = self.0.front_mut() {
            let recorder = &unsafe { cmd.get() }.data;
            if !matches!(recorder.state, RecordingState::Executable) {
                return Err(INVALID);
            }
            let Some(command) = recorder.commands.get(*next) else {
                self.0.pop_front();
                continue;
            };
            match command {
                Command::Secondary(buffer) => {
                    *next += 1;
                    self.0.push_front((*buffer, 0));
                    continue;
                }
                Command::Signal(event, value) => *unsafe { event.get() }.lock().unwrap() = *value,
                Command::Wait(event) => {
                    let wait = Dependency::Signal(*event);
                    if !unsafe { wait.ready() } {
                        return Ok(Some(wait));
                    }
                }
                Command::Timestamp(query) => unsafe { query.timestamp() },
                Command::Copy(copy) => unsafe { copy.execute()? },
                Command::ResetQueries(query, count) => unsafe { query.reset(*count) },
                Command::CopyQueries(copy) => {
                    if copy.flags.contains(vk::QueryResultFlags::WAIT)
                        && !unsafe { copy.first.available(copy.count) }
                    {
                        return Ok(Some(Dependency::Queries(copy.first, copy.count)));
                    }
                    unsafe { copy.execute()? };
                }
                Command::Video(scope, op, query) => {
                    let result = unsafe { op.execute(*scope) };
                    if let Some(q) = query {
                        unsafe { q.publish(result) };
                    } else {
                        result?;
                    }
                }
            }
            *next += 1;
        }
        Ok(None)
    }
}
