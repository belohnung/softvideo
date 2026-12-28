//! Query results become visible as a unit when the recording executes

use crate::abi::{Allocator, Object, find};
use lye::{VkResult, vk};
use std::{
    ffi::c_void,
    sync::{LazyLock, Mutex},
    time::Instant,
};
use vk::{
    QueryResultFlags as Flags, QueryResultStatusKHR as Status,
    VideoEncodeFeedbackFlagsKHR as Feedback,
};

#[derive(Clone, Copy)]
enum ResultState {
    Unavailable,
    Complete(u64),
    Failed(Status),
}

enum Kind {
    Status,
    Encode(Feedback),
    Timestamp,
}

pub struct Pool {
    kind: Kind,
    results: Mutex<Vec<ResultState>>,
}

impl Object for vk::QueryPool {
    type Data = Pool;
}

pub unsafe extern "system" fn create(
    _: vk::Device,
    info: *const vk::QueryPoolCreateInfo,
    _: Allocator,
    out: *mut vk::QueryPool,
) -> vk::Result {
    let info = unsafe { &*info };
    let kind = match info.query_type {
        vk::QueryType::RESULT_STATUS_ONLY_KHR => Kind::Status,
        vk::QueryType::TIMESTAMP => Kind::Timestamp,
        vk::QueryType::VIDEO_ENCODE_FEEDBACK_KHR if crate::encode::available() => {
            let Some(i) =
                (unsafe { find::<vk::QueryPoolVideoEncodeFeedbackCreateInfoKHR>(info.p_next) })
            else {
                return vk::Result::ERROR_INITIALIZATION_FAILED;
            };
            if !(Feedback::BITSTREAM_BUFFER_OFFSET | Feedback::BITSTREAM_BYTES_WRITTEN)
                .contains(i.encode_feedback_flags)
            {
                return vk::Result::ERROR_FEATURE_NOT_PRESENT;
            }
            Kind::Encode(i.encode_feedback_flags)
        }
        _ => return vk::Result::ERROR_FEATURE_NOT_PRESENT,
    };
    let pool = Pool {
        kind,
        results: Mutex::new(vec![ResultState::Unavailable; info.query_count as usize]),
    };
    unsafe { out.write(vk::QueryPool::allocate(pool)) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy(device: vk::Device, pool: vk::QueryPool, _: Allocator) {
    unsafe { pool.destroy_child(device) };
}

#[derive(Clone, Copy, PartialEq)]
pub struct Query {
    pub pool: vk::QueryPool,
    pub index: u32,
}

impl Query {
    pub unsafe fn reset(self, count: u32) {
        let pool = unsafe { self.pool.get() };
        let start = self.index as usize;
        pool.results.lock().unwrap()[start..start + count as usize].fill(ResultState::Unavailable);
    }

    pub unsafe fn available(self, count: u32) -> bool {
        let pool = unsafe { self.pool.get() };
        let start = self.index as usize;
        pool.results.lock().unwrap()[start..start + count as usize]
            .iter()
            .all(|slot| !matches!(slot, ResultState::Unavailable))
    }

    pub unsafe fn timestamp(self) {
        static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
        let value = ORIGIN.elapsed().as_nanos() as u64;
        unsafe { self.pool.get() }.results.lock().unwrap()[self.index as usize] =
            ResultState::Complete(value);
    }

    pub unsafe fn publish(self, result: VkResult<usize>) {
        let slot = match result {
            Ok(bytes) => ResultState::Complete(bytes as u64),
            Err(vk::Result::ERROR_NOT_ENOUGH_SPACE_KHR) => {
                ResultState::Failed(Status::INSUFFICIENTSTREAM_BUFFER_RANGE)
            }
            Err(_) => ResultState::Failed(Status::ERROR),
        };
        unsafe { self.pool.get() }.results.lock().unwrap()[self.index as usize] = slot;
    }
}

pub unsafe extern "system" fn reset(_: vk::Device, pool: vk::QueryPool, index: u32, count: u32) {
    unsafe { Query { pool, index }.reset(count) };
}

pub struct CopyResults {
    pub first: Query,
    pub count: u32,
    pub dst: vk::Buffer,
    pub offset: u64,
    pub stride: u64,
    pub flags: Flags,
}

impl CopyResults {
    pub unsafe fn execute(&self) -> VkResult<()> {
        let dst = unsafe { self.dst.get().region(self.offset, vk::WHOLE_SIZE)? };
        let result = unsafe {
            write_results(
                self.first,
                self.count,
                dst.len(),
                dst.cast(),
                self.stride,
                self.flags,
            )
        };
        match result {
            vk::Result::SUCCESS | vk::Result::NOT_READY => Ok(()),
            error => Err(error),
        }
    }
}

pub unsafe extern "system" fn results(
    device: vk::Device,
    pool: vk::QueryPool,
    first: u32,
    count: u32,
    data_size: usize,
    data: *mut c_void,
    stride: u64,
    flags: Flags,
) -> vk::Result {
    let query = Query { pool, index: first };
    if flags.contains(Flags::WAIT) {
        let result = unsafe { device.get() }
            .data
            .wake
            .wait_until(|| unsafe { query.available(count) });
        if result != vk::Result::SUCCESS {
            return result;
        }
    }
    unsafe { write_results(query, count, data_size, data, stride, flags) }
}

unsafe fn write_results(
    query: Query,
    count: u32,
    data_size: usize,
    data: *mut c_void,
    stride: u64,
    flags: Flags,
) -> vk::Result {
    let pool = unsafe { query.pool.get() };
    let slots = pool.results.lock().unwrap();
    let width = if flags.contains(Flags::TYPE_64) { 8 } else { 4 };
    let mut result = vk::Result::SUCCESS;
    for (i, slot) in slots
        .iter()
        .skip(query.index as usize)
        .take(count as usize)
        .enumerate()
    {
        let (status, size) = match slot {
            ResultState::Unavailable => {
                result = vk::Result::NOT_READY;
                (Status::NOT_READY, 0)
            }
            ResultState::Complete(bytes) => (Status::COMPLETE, *bytes),
            ResultState::Failed(status) => (*status, 0),
        };
        let mut words = [0i64; 3];
        let mut n = match pool.kind {
            Kind::Status => 0,
            Kind::Timestamp => {
                words[0] = size as i64;
                1
            }
            Kind::Encode(flags) => {
                // The encoded bytes start at dstBufferOffset; the relative offset is zero
                let mut n = usize::from(flags.contains(Feedback::BITSTREAM_BUFFER_OFFSET));
                if flags.contains(Feedback::BITSTREAM_BYTES_WRITTEN) {
                    words[n] = size as i64;
                    n += 1;
                }
                n
            }
        };
        let first_word = if status == Status::NOT_READY && !flags.contains(Flags::PARTIAL) {
            n
        } else {
            0
        };
        if flags.contains(Flags::WITH_STATUS_KHR) {
            words[n] = i64::from(status.as_raw());
            n += 1;
        } else if flags.contains(Flags::WITH_AVAILABILITY) {
            words[n] = i64::from(status != Status::NOT_READY);
            n += 1;
        }
        let offset = i.saturating_mul(stride as usize);
        if data_size.saturating_sub(offset) < n * width {
            return vk::Result::ERROR_VALIDATION_FAILED_EXT;
        }
        for (j, &word) in words.iter().take(n).enumerate().skip(first_word) {
            unsafe {
                let ptr = data.byte_add(offset + j * width);
                if width == 8 {
                    ptr.cast::<i64>().write_unaligned(word);
                } else {
                    ptr.cast::<i32>().write_unaligned(word as i32);
                }
            }
        }
    }
    result
}
