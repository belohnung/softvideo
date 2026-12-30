//! Record the host portion alongside Mesa's command buffer; Mesa owns the dispatchable handle

use super::device;
use crate::{
    abi::{Allocator, Object, array},
    command::{self, Event, Recorder},
    query::{self, Query},
    session::{Operation, Scope},
};
use lye::vk;
use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub(super) struct Commands {
    pools: Mutex<HashSet<vk::CommandPool>>,
    records: Mutex<HashMap<vk::CommandBuffer, Recording>>,
    queries: Mutex<HashSet<vk::QueryPool>>,
}
struct Recording {
    pool: vk::CommandPool,
    queue: QueueOwner,
    host: Arc<Recorder>,
}

/// Whose queue a command buffer is for
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum QueueOwner {
    Ours,
    Driver,
}

impl Commands {
    fn record(&self, cmd: vk::CommandBuffer, event: Event) -> vk::Result {
        let mut records = self.records.lock().unwrap();
        let rec = records.get_mut(&cmd).unwrap();
        Arc::get_mut(&mut rec.host).unwrap().step(event)
    }

    pub(super) fn work(&self, cmd: vk::CommandBuffer) -> Option<Arc<Recorder>> {
        let records = self.records.lock().unwrap();
        let host = &records.get(&cmd)?.host;
        (!host.commands.is_empty()).then(|| Arc::clone(host))
    }

    pub(super) fn owns(&self, pool: vk::QueryPool) -> bool {
        self.queries.lock().unwrap().contains(&pool)
    }

    pub(super) fn add_pool(&self, pool: vk::CommandPool) {
        self.pools.lock().unwrap().insert(pool);
    }

    pub(super) fn queue(&self, cmd: vk::CommandBuffer) -> QueueOwner {
        let records = self.records.lock().unwrap();
        records.get(&cmd).map_or(QueueOwner::Driver, |r| r.queue)
    }
}

pub(super) unsafe extern "system" fn allocate(
    d: vk::Device,
    info: *const vk::CommandBufferAllocateInfo,
    out: *mut vk::CommandBuffer,
) -> vk::Result {
    let dev = device(d);
    let result = unsafe { (dev.next.fp_v1_0().allocate_command_buffers)(d, info, out) };
    if result == vk::Result::SUCCESS && dev.video_enabled() {
        let info = unsafe { &*info };
        let ours = dev
            .commands
            .pools
            .lock()
            .unwrap()
            .contains(&info.command_pool);
        let mut records = dev.commands.records.lock().unwrap();
        for &cmd in unsafe { array(out, info.command_buffer_count) } {
            records.insert(
                cmd,
                Recording {
                    pool: info.command_pool,
                    queue: if ours {
                        QueueOwner::Ours
                    } else {
                        QueueOwner::Driver
                    },
                    host: Arc::default(),
                },
            );
        }
    }
    result
}

pub(super) unsafe extern "system" fn free(
    d: vk::Device,
    pool: vk::CommandPool,
    count: u32,
    buffers: *const vk::CommandBuffer,
) {
    let dev = device(d);
    if dev.video_enabled() {
        let mut records = dev.commands.records.lock().unwrap();
        for cmd in unsafe { array(buffers, count) } {
            records.remove(cmd);
        }
    }
    unsafe { (dev.next.fp_v1_0().free_command_buffers)(d, pool, count, buffers) };
}

pub(super) unsafe extern "system" fn destroy_pool(
    d: vk::Device,
    pool: vk::CommandPool,
    a: Allocator,
) {
    let dev = device(d);
    dev.commands.pools.lock().unwrap().remove(&pool);
    dev.commands
        .records
        .lock()
        .unwrap()
        .retain(|_, r| r.pool != pool);
    unsafe { (dev.next.fp_v1_0().destroy_command_pool)(d, pool, a) };
}

pub(super) unsafe extern "system" fn begin(
    cmd: vk::CommandBuffer,
    info: *const vk::CommandBufferBeginInfo,
) -> vk::Result {
    let d = device(cmd);
    let result = unsafe { (d.next.fp_v1_0().begin_command_buffer)(cmd, info) };
    if result == vk::Result::SUCCESS && d.video_enabled() {
        return d.commands.record(cmd, Event::Begin);
    }
    result
}

pub(super) unsafe extern "system" fn end(cmd: vk::CommandBuffer) -> vk::Result {
    let d = device(cmd);
    let result = unsafe { (d.next.fp_v1_0().end_command_buffer)(cmd) };
    if result == vk::Result::SUCCESS && d.video_enabled() {
        return d.commands.record(cmd, Event::End);
    }
    result
}

pub(super) unsafe extern "system" fn begin_video(
    cmd: vk::CommandBuffer,
    info: *const vk::VideoBeginCodingInfoKHR,
) {
    let d = device(cmd);
    if d.commands.queue(cmd) == QueueOwner::Driver {
        return unsafe { (d.driver.video.cmd_begin_video_coding)(cmd, info) };
    }
    let i = unsafe { &*info };
    d.commands.record(
        cmd,
        Event::BeginCoding(Scope {
            session: i.video_session,
            params: i.video_session_parameters,
        }),
    );
}

pub(super) unsafe extern "system" fn end_video(
    cmd: vk::CommandBuffer,
    info: *const vk::VideoEndCodingInfoKHR,
) {
    let d = device(cmd);
    if d.commands.queue(cmd) == QueueOwner::Driver {
        return unsafe { (d.driver.video.cmd_end_video_coding)(cmd, info) };
    }
    d.commands.record(cmd, Event::EndCoding);
}

pub(super) unsafe extern "system" fn control(
    cmd: vk::CommandBuffer,
    info: *const vk::VideoCodingControlInfoKHR,
) {
    let d = device(cmd);
    if d.commands.queue(cmd) == QueueOwner::Driver {
        return unsafe { (d.driver.video.cmd_control_video_coding)(cmd, info) };
    }
    unsafe {
        command::read_control(&*info, |event| {
            d.commands.record(cmd, event);
        })
    };
}

pub(super) unsafe extern "system" fn decode(
    cmd: vk::CommandBuffer,
    info: *const vk::VideoDecodeInfoKHR,
) {
    let d = device(cmd);
    if d.commands.queue(cmd) == QueueOwner::Driver {
        return unsafe { (d.driver.decode.cmd_decode_video)(cmd, info) };
    }
    let event = unsafe { Event::Video(Operation::decode(&*info), command::inline((*info).p_next)) };
    d.commands.record(cmd, event);
}

pub(super) unsafe extern "system" fn encode(
    cmd: vk::CommandBuffer,
    info: *const vk::VideoEncodeInfoKHR,
) {
    let d = device(cmd);
    if d.commands.queue(cmd) == QueueOwner::Driver {
        return unsafe { (d.driver.encode.cmd_encode_video)(cmd, info) };
    }
    let event = unsafe { Event::Video(Operation::encode(&*info), command::inline((*info).p_next)) };
    d.commands.record(cmd, event);
}

pub(super) unsafe extern "system" fn create_query(
    d: vk::Device,
    info: *const vk::QueryPoolCreateInfo,
    a: Allocator,
    out: *mut vk::QueryPool,
) -> vk::Result {
    let dev = device(d);
    if !dev.video_enabled() || !unsafe { query::is_ours(&*info, dev.software()) } {
        return unsafe { (dev.next.fp_v1_0().create_query_pool)(d, info, a, out) };
    }
    let pool = match unsafe { query::create(&*info) } {
        Ok(pool) => pool,
        Err(e) => return e,
    };
    dev.commands.queries.lock().unwrap().insert(pool);
    unsafe { out.write(pool) };
    vk::Result::SUCCESS
}

pub(super) unsafe extern "system" fn destroy_query(
    d: vk::Device,
    pool: vk::QueryPool,
    a: Allocator,
) {
    let dev = device(d);
    if dev.commands.queries.lock().unwrap().remove(&pool) {
        unsafe { pool.destroy() };
    } else {
        unsafe { (dev.next.fp_v1_0().destroy_query_pool)(d, pool, a) };
    }
}

pub(super) unsafe extern "system" fn reset_query(
    d: vk::Device,
    pool: vk::QueryPool,
    index: u32,
    count: u32,
) {
    let dev = device(d);
    if dev.commands.owns(pool) {
        unsafe { Query { pool, index }.reset(count) };
    } else {
        unsafe { (dev.next.fp_v1_2().reset_query_pool)(d, pool, index, count) };
    }
}

pub(super) unsafe extern "system" fn results(
    d: vk::Device,
    pool: vk::QueryPool,
    index: u32,
    count: u32,
    size: usize,
    data: *mut c_void,
    stride: u64,
    flags: vk::QueryResultFlags,
) -> vk::Result {
    let dev = device(d);
    if dev.commands.owns(pool) {
        unsafe { query::write_results(Query { pool, index }, count, size, data, stride, flags) }
    } else {
        if flags.contains(vk::QueryResultFlags::WAIT) {
            dev.queues.rest();
        }
        unsafe {
            (dev.next.fp_v1_0().get_query_pool_results)(
                d, pool, index, count, size, data, stride, flags,
            )
        }
    }
}

pub(super) unsafe extern "system" fn reset_queries(
    cmd: vk::CommandBuffer,
    pool: vk::QueryPool,
    index: u32,
    count: u32,
) {
    let d = device(cmd);
    if d.commands.owns(pool) {
        d.commands
            .record(cmd, Event::ResetQueries(Query { pool, index }, count));
    } else {
        unsafe { (d.next.fp_v1_0().cmd_reset_query_pool)(cmd, pool, index, count) };
    }
}

pub(super) unsafe extern "system" fn begin_query(
    cmd: vk::CommandBuffer,
    pool: vk::QueryPool,
    index: u32,
    flags: vk::QueryControlFlags,
) {
    let d = device(cmd);
    if d.commands.owns(pool) {
        d.commands
            .record(cmd, Event::BeginQuery(Query { pool, index }));
    } else {
        unsafe { (d.next.fp_v1_0().cmd_begin_query)(cmd, pool, index, flags) };
    }
}

pub(super) unsafe extern "system" fn end_query(
    cmd: vk::CommandBuffer,
    pool: vk::QueryPool,
    index: u32,
) {
    let d = device(cmd);
    if d.commands.owns(pool) {
        d.commands
            .record(cmd, Event::EndQuery(Query { pool, index }));
    } else {
        unsafe { (d.next.fp_v1_0().cmd_end_query)(cmd, pool, index) };
    }
}

pub(super) unsafe extern "system" fn copy_queries(
    cmd: vk::CommandBuffer,
    pool: vk::QueryPool,
    index: u32,
    count: u32,
    dst: vk::Buffer,
    offset: u64,
    stride: u64,
    flags: vk::QueryResultFlags,
) {
    let d = device(cmd);
    if d.commands.owns(pool) {
        let copy = query::CopyResults {
            first: Query { pool, index },
            count,
            dst,
            offset,
            stride,
            flags,
        };
        d.commands.record(cmd, Event::CopyQueries(copy));
    } else {
        unsafe {
            d.next
                .cmd_copy_query_pool_results(cmd, pool, index, count, dst, offset, stride, flags)
        };
    }
}
