//! Owned queue submissions; host and queue signals drive runnable batches

mod scheduler;

use crate::abi::{Allocator, Dispatch, Object, array, find};
use lye::{Handle, vk};
use scheduler::Batch;
pub(crate) use scheduler::IdleScope;
pub use scheduler::{Queue, Wake};
use std::sync::atomic::{AtomicU64, Ordering};

impl Object for vk::Queue {
    type Data = Dispatch<Queue>;
}
impl Object for vk::Fence {
    type Data = AtomicU64;
}
impl Object for vk::Semaphore {
    type Data = Semaphore;
}

pub struct Semaphore {
    kind: vk::SemaphoreType,
    value: AtomicU64,
}

pub unsafe extern "system" fn create_semaphore(
    _: vk::Device,
    info: *const vk::SemaphoreCreateInfo,
    _: Allocator,
    out: *mut vk::Semaphore,
) -> vk::Result {
    let ty = unsafe { find::<vk::SemaphoreTypeCreateInfo>((*info).p_next) }
        .copied()
        .unwrap_or_default();
    let semaphore = Semaphore {
        kind: ty.semaphore_type,
        value: AtomicU64::new(ty.initial_value),
    };
    unsafe { out.write(vk::Semaphore::allocate(semaphore)) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy_semaphore(
    device: vk::Device,
    sem: vk::Semaphore,
    _: Allocator,
) {
    unsafe { sem.destroy_child(device) };
}

pub unsafe extern "system" fn counter(
    _: vk::Device,
    sem: vk::Semaphore,
    out: *mut u64,
) -> vk::Result {
    unsafe { out.write(sem.get().value.load(Ordering::Acquire)) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn signal(
    device: vk::Device,
    info: *const vk::SemaphoreSignalInfo,
) -> vk::Result {
    let info = unsafe { &*info };
    unsafe { device.get() }
        .data
        .wake
        .signal(info.semaphore, info.value)
}

pub unsafe extern "system" fn wait(
    device: vk::Device,
    info: *const vk::SemaphoreWaitInfo,
    timeout: u64,
) -> vk::Result {
    let i = unsafe { &*info };
    let sems = unsafe { array(i.p_semaphores, i.semaphore_count) };
    let values = unsafe { array(i.p_values, i.semaphore_count) };
    let any = i.flags.contains(vk::SemaphoreWaitFlags::ANY);
    unsafe { device.get() }.data.wake.wait(timeout, |_| {
        let mut done = sems
            .iter()
            .zip(values)
            .map(|(s, &v)| unsafe { s.get() }.value.load(Ordering::Acquire) >= v);
        if any {
            done.any(|v| v)
        } else {
            done.all(|v| v)
        }
    })
}

pub unsafe extern "system" fn create_fence(
    _: vk::Device,
    info: *const vk::FenceCreateInfo,
    _: Allocator,
    out: *mut vk::Fence,
) -> vk::Result {
    let signaled = unsafe { (*info).flags }.contains(vk::FenceCreateFlags::SIGNALED);
    unsafe { out.write(vk::Fence::allocate(AtomicU64::new(signaled.into()))) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy_fence(device: vk::Device, fence: vk::Fence, _: Allocator) {
    unsafe { fence.destroy_child(device) };
}

pub unsafe extern "system" fn fence_status(_: vk::Device, fence: vk::Fence) -> vk::Result {
    if unsafe { fence.get() }.load(Ordering::Acquire) != 0 {
        vk::Result::SUCCESS
    } else {
        vk::Result::NOT_READY
    }
}

pub unsafe extern "system" fn reset_fences(
    _: vk::Device,
    n: u32,
    fences: *const vk::Fence,
) -> vk::Result {
    for f in unsafe { array(fences, n) } {
        unsafe { f.get() }.store(0, Ordering::Release);
    }
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn wait_fences(
    device: vk::Device,
    n: u32,
    fences: *const vk::Fence,
    all: vk::Bool32,
    timeout: u64,
) -> vk::Result {
    let fences = unsafe { array(fences, n) };
    unsafe { device.get() }.data.wake.wait(timeout, |_| {
        let mut done = fences
            .iter()
            .map(|f| unsafe { f.get() }.load(Ordering::Acquire) != 0);
        if all == vk::TRUE {
            done.all(|v| v)
        } else {
            done.any(|v| v)
        }
    })
}

pub unsafe extern "system" fn submit2(
    queue: vk::Queue,
    count: u32,
    submits: *const vk::SubmitInfo2,
    fence: vk::Fence,
) -> vk::Result {
    let mut batches = std::collections::VecDeque::new();
    for s in unsafe { array(submits, count) } {
        let point = |p: &vk::SemaphoreSubmitInfo| (p.semaphore, p.value);
        batches.push_back(unsafe {
            Batch::new(
                array(s.p_wait_semaphore_infos, s.wait_semaphore_info_count)
                    .iter()
                    .map(point),
                array(s.p_command_buffer_infos, s.command_buffer_info_count)
                    .iter()
                    .map(|i| i.command_buffer),
                array(s.p_signal_semaphore_infos, s.signal_semaphore_info_count)
                    .iter()
                    .map(point),
            )
        });
    }
    unsafe { queue.get() }.data.enqueue(batches, fence)
}

pub unsafe extern "system" fn submit(
    queue: vk::Queue,
    count: u32,
    submits: *const vk::SubmitInfo,
    fence: vk::Fence,
) -> vk::Result {
    let mut batches = std::collections::VecDeque::new();
    for s in unsafe { array(submits, count) } {
        let timeline = unsafe { find::<vk::TimelineSemaphoreSubmitInfo>(s.p_next) }
            .copied()
            .unwrap_or_default();
        let waits = unsafe {
            array(
                timeline.p_wait_semaphore_values,
                timeline.wait_semaphore_value_count,
            )
        };
        let signals = unsafe {
            array(
                timeline.p_signal_semaphore_values,
                timeline.signal_semaphore_value_count,
            )
        };
        batches.push_back(unsafe {
            Batch::new(
                array(s.p_wait_semaphores, s.wait_semaphore_count)
                    .iter()
                    .enumerate()
                    .map(|(i, &sem)| (sem, waits.get(i).copied().unwrap_or_default())),
                array(s.p_command_buffers, s.command_buffer_count)
                    .iter()
                    .copied(),
                array(s.p_signal_semaphores, s.signal_semaphore_count)
                    .iter()
                    .enumerate()
                    .map(|(i, &sem)| (sem, signals.get(i).copied().unwrap_or_default())),
            )
        });
    }
    unsafe { queue.get() }.data.enqueue(batches, fence)
}

#[cfg(test)]
mod tests;
