//! One query per picture; the result is published as a unit at submission

use crate::abi::{Allocator, Object, find};
use lye::{VkResult, vk};
use std::{ffi::c_void, sync::Mutex};
use vk::{
    QueryResultFlags as Flags, QueryResultStatusKHR as Status,
    VideoEncodeFeedbackFlagsKHR as Feedback,
};

#[derive(Clone, Copy)]
enum ResultState {
    Unavailable,
    Complete(usize),
    Failed(Status),
}

pub struct Pool {
    feedback: Feedback,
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
    let feedback = match info.query_type {
        vk::QueryType::RESULT_STATUS_ONLY_KHR => Feedback::empty(),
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
            i.encode_feedback_flags
        }
        _ => return vk::Result::ERROR_FEATURE_NOT_PRESENT,
    };
    let pool = Pool {
        feedback,
        results: Mutex::new(vec![ResultState::Unavailable; info.query_count as usize]),
    };
    unsafe { out.write(vk::QueryPool::allocate(pool)) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy(_: vk::Device, pool: vk::QueryPool, _: Allocator) {
    unsafe { pool.destroy() };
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
            Ok(bytes) => ResultState::Complete(bytes),
            Err(vk::Result::ERROR_NOT_ENOUGH_SPACE_KHR) => {
                ResultState::Failed(Status::INSUFFICIENTSTREAM_BUFFER_RANGE)
            }
            Err(_) => ResultState::Failed(Status::ERROR),
        };
        unsafe { self.pool.get() }.results.lock().unwrap()[self.index as usize] = slot;
    }
}

pub unsafe extern "system" fn results(
    _: vk::Device,
    pool: vk::QueryPool,
    first: u32,
    count: u32,
    data_size: usize,
    data: *mut c_void,
    stride: u64,
    flags: Flags,
) -> vk::Result {
    let pool = unsafe { pool.get() };
    let slots = pool.results.lock().unwrap();
    let width = if flags.contains(Flags::TYPE_64) { 8 } else { 4 };
    let mut result = vk::Result::SUCCESS;
    for (i, slot) in slots
        .iter()
        .skip(first as usize)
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
        let mut n = 0;
        if pool.feedback.contains(Feedback::BITSTREAM_BUFFER_OFFSET) {
            n += 1;
        }
        if pool.feedback.contains(Feedback::BITSTREAM_BYTES_WRITTEN) {
            words[n] = size as i64;
            n += 1;
        }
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
        for (j, &word) in words.iter().take(n).enumerate() {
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
