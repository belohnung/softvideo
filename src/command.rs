//! Record handles and values only; client pNext chains expire on return

use crate::abi::{Allocator, Dispatch, Object, array, find};
use crate::memory::{Direction, Transfer};
use crate::query::Query;
use crate::session::{Operation, Scope};
use lye::{VkResult, vk};

const INVALID: vk::Result = vk::Result::ERROR_VALIDATION_FAILED_EXT;

pub struct Pool(Vec<vk::CommandBuffer>);

impl Drop for Pool {
    fn drop(&mut self) {
        for buffer in self.0.drain(..) {
            unsafe { buffer.destroy() };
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
    _: vk::Device,
    _: *const vk::CommandPoolCreateInfo,
    _: Allocator,
    out: *mut vk::CommandPool,
) -> vk::Result {
    unsafe { out.write(vk::CommandPool::allocate(Pool(Vec::new()))) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy_pool(_: vk::Device, pool: vk::CommandPool, _: Allocator) {
    unsafe { pool.destroy() };
}

pub unsafe extern "system" fn allocate(
    _: vk::Device,
    info: *const vk::CommandBufferAllocateInfo,
    out: *mut vk::CommandBuffer,
) -> vk::Result {
    let i = unsafe { &*info };
    if i.level != vk::CommandBufferLevel::PRIMARY {
        return vk::Result::ERROR_FEATURE_NOT_PRESENT;
    }
    let pool = unsafe { i.command_pool.exclusive() };
    for index in 0..i.command_buffer_count {
        let cmd = vk::CommandBuffer::allocate(Dispatch::new(Recorder::default()));
        pool.0.push(cmd);
        unsafe { out.add(index as usize).write(cmd) };
    }
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn free(
    _: vk::Device,
    pool: vk::CommandPool,
    count: u32,
    buffers: *const vk::CommandBuffer,
) {
    let freed = unsafe { array(buffers, count) };
    unsafe { pool.exclusive() }
        .0
        .retain(|cmd| !freed.contains(cmd));
    for cmd in freed {
        unsafe { cmd.destroy() };
    }
}

enum Command {
    Copy(Transfer),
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
    Transfer(Transfer),
    ResetQueries(Query, u32),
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
            (S::Recording, Event::Transfer(copy)) => self.commands.push(Command::Copy(copy)),
            (S::Recording, Event::ResetQueries(q, n)) => {
                self.commands.push(Command::ResetQueries(q, n))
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
    for &cmd in &unsafe { pool.get() }.0 {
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

pub unsafe extern "system" fn upload(
    cmd: vk::CommandBuffer,
    buffer: vk::Buffer,
    image: vk::Image,
    _: vk::ImageLayout,
    count: u32,
    regions: *const vk::BufferImageCopy,
) {
    for &region in unsafe { array(regions, count) } {
        unsafe {
            record(
                cmd,
                Event::Transfer(Transfer {
                    direction: Direction::Upload,
                    buffer,
                    image,
                    region,
                }),
            )
        };
    }
}

pub unsafe extern "system" fn download(
    cmd: vk::CommandBuffer,
    image: vk::Image,
    _: vk::ImageLayout,
    buffer: vk::Buffer,
    count: u32,
    regions: *const vk::BufferImageCopy,
) {
    for &region in unsafe { array(regions, count) } {
        unsafe {
            record(
                cmd,
                Event::Transfer(Transfer {
                    direction: Direction::Download,
                    buffer,
                    image,
                    region,
                }),
            )
        };
    }
}

pub unsafe extern "system" fn reset_queries(
    cmd: vk::CommandBuffer,
    pool: vk::QueryPool,
    index: u32,
    count: u32,
) {
    unsafe { record(cmd, Event::ResetQueries(Query { pool, index }, count)) };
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

pub unsafe fn execute(cmd: vk::CommandBuffer) -> VkResult<()> {
    let recorder = &unsafe { cmd.get() }.data;
    if !matches!(recorder.state, RecordingState::Executable) {
        return Err(INVALID);
    }
    for command in &recorder.commands {
        match command {
            Command::Copy(copy) => unsafe { copy.execute()? },
            Command::ResetQueries(query, count) => unsafe { query.reset(*count) },
            Command::Video(scope, op, query) => {
                let result = unsafe { op.execute(*scope) };
                if let Some(q) = query {
                    unsafe { q.publish(result) };
                } else {
                    result?;
                }
            }
        }
    }
    Ok(())
}
