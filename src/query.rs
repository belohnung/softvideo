//! Query results become visible as a unit when the recording executes

use crate::{
    abi::{Object, find},
    layer::{Memory, Software},
    memory::Bitstream,
};
use lye::{VkResult, vk};
use std::{
    ffi::c_void,
    sync::{Condvar, Mutex},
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
}

pub struct Pool {
    kind: Kind,
    results: Mutex<Vec<ResultState>>,
    ready: Condvar,
}

impl Object for vk::QueryPool {
    type Data = Pool;
}

/// Whether a pool is for one of our codecs, which its profile names. The driver has no codecs of its
/// own where a pool names none.
pub(crate) unsafe fn is_ours(info: &vk::QueryPoolCreateInfo, software: &Software) -> bool {
    matches!(
        info.query_type,
        vk::QueryType::RESULT_STATUS_ONLY_KHR | vk::QueryType::VIDEO_ENCODE_FEEDBACK_KHR
    ) && match unsafe { find::<vk::VideoProfileInfoKHR>(info.p_next) } {
        Some(profile) => software.owns(profile),
        None => !software.driver_has_codecs(),
    }
}

pub unsafe fn create(info: &vk::QueryPoolCreateInfo) -> VkResult<vk::QueryPool> {
    let kind = match info.query_type {
        vk::QueryType::RESULT_STATUS_ONLY_KHR => Kind::Status,
        vk::QueryType::VIDEO_ENCODE_FEEDBACK_KHR if crate::encode::available() => {
            let i = unsafe { find::<vk::QueryPoolVideoEncodeFeedbackCreateInfoKHR>(info.p_next) }
                .ok_or(vk::Result::ERROR_INITIALIZATION_FAILED)?;
            if !(Feedback::BITSTREAM_BUFFER_OFFSET | Feedback::BITSTREAM_BYTES_WRITTEN)
                .contains(i.encode_feedback_flags)
            {
                return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
            }
            Kind::Encode(i.encode_feedback_flags)
        }
        _ => return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT),
    };
    let pool = Pool {
        kind,
        ready: Condvar::new(),
        results: Mutex::new(vec![ResultState::Unavailable; info.query_count as usize]),
    };
    Ok(vk::QueryPool::allocate(pool))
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

    pub unsafe fn publish(self, result: VkResult<usize>) {
        let slot = match result {
            Ok(bytes) => ResultState::Complete(bytes as u64),
            Err(vk::Result::ERROR_NOT_ENOUGH_SPACE_KHR) => {
                ResultState::Failed(Status::INSUFFICIENTSTREAM_BUFFER_RANGE)
            }
            Err(_) => ResultState::Failed(Status::ERROR),
        };
        let pool = unsafe { self.pool.get() };
        pool.results.lock().unwrap()[self.index as usize] = slot;
        pool.ready.notify_all();
    }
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
    pub unsafe fn execute(&self, memory: &Memory) -> VkResult<()> {
        let dst = unsafe {
            memory.bytes(Bitstream {
                buffer: self.dst,
                offset: self.offset,
                size: vk::WHOLE_SIZE,
            })?
        };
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

pub(crate) unsafe fn write_results(
    query: Query,
    count: u32,
    data_size: usize,
    data: *mut c_void,
    stride: u64,
    flags: Flags,
) -> vk::Result {
    let pool = unsafe { query.pool.get() };
    let mut slots = pool.results.lock().unwrap();
    if flags.contains(Flags::WAIT) {
        let start = query.index as usize;
        slots = pool
            .ready
            .wait_while(slots, |results| {
                results[start..start + count as usize]
                    .iter()
                    .any(|slot| matches!(slot, ResultState::Unavailable))
            })
            .unwrap();
    }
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
