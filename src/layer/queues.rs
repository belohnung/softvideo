//! Split lavapipe's two native queues; one graphics queue and one compute/video queue

use super::{device, instance};
use crate::{
    abi::{Allocator, Object, array, fill},
    encode,
    session::Session,
};
use lye::{VkResult, vk};
use vk::{QueueFlags as Q, VideoCodecOperationFlagsKHR as Ops};

pub(super) const VIDEO: u32 = 1;

fn operations(family: u32) -> Ops {
    if family != VIDEO {
        return Ops::NONE;
    }
    let mut ops = Ops::DECODE_H264 | Ops::DECODE_VP9;
    if encode::available() {
        ops |= Ops::ENCODE_H264;
    }
    ops
}

fn properties(native: vk::QueueFamilyProperties, family: u32) -> vk::QueueFamilyProperties {
    let flags = if family == VIDEO {
        let mut flags = Q::COMPUTE | Q::TRANSFER | Q::VIDEO_DECODE_KHR;
        if encode::available() {
            flags |= Q::VIDEO_ENCODE_KHR;
        }
        flags
    } else {
        native.queue_flags
    };
    native.queue_count(1).queue_flags(flags)
}

pub(super) unsafe extern "system" fn queues(
    pd: vk::PhysicalDevice,
    count: *mut u32,
    out: *mut vk::QueueFamilyProperties,
) {
    let i = instance(pd);
    let get = i.next.fp_v1_0().get_physical_device_queue_family_properties;
    if out.is_null() {
        return unsafe { count.write(2) };
    }
    let n = unsafe { (*count).min(2) };
    let mut native = vk::QueueFamilyProperties::default();
    unsafe { get(pd, &mut 1, &mut native) };
    for family in 0..n {
        unsafe { out.add(family as usize).write(properties(native, family)) };
    }
    unsafe { count.write(n) };
}

pub(super) unsafe extern "system" fn queues2(
    pd: vk::PhysicalDevice,
    count: *mut u32,
    out: *mut vk::QueueFamilyProperties2,
) {
    let i = instance(pd);
    let get = i
        .next
        .fp_v1_1()
        .get_physical_device_queue_family_properties2;
    if out.is_null() {
        return unsafe { count.write(2) };
    }
    let n = unsafe { (*count).min(2) };
    for family in 0..n {
        unsafe {
            let dst = &mut *out.add(family as usize);
            get(pd, &mut 1, dst);
            dst.queue_family_properties = properties(dst.queue_family_properties, family);
            fill(
                dst.p_next,
                vk::QueueFamilyVideoPropertiesKHR::default()
                    .video_codec_operations(operations(family)),
            );
            fill(
                dst.p_next,
                vk::QueueFamilyQueryResultStatusPropertiesKHR::default()
                    .query_result_status_support(family == VIDEO),
            );
        }
    }
    unsafe { count.write(n) };
}

pub(super) unsafe fn priorities(info: &vk::DeviceCreateInfo) -> VkResult<Vec<f32>> {
    let mut priorities = Vec::new();
    for q in unsafe { array(info.p_queue_create_infos, info.queue_create_info_count) } {
        if q.queue_count != 1
            || q.queue_family_index > VIDEO
            || !q.flags.is_empty()
            || !q.p_next.is_null()
        {
            return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
        }
        priorities.resize(priorities.len().max(q.queue_family_index as usize + 1), 0.0);
        priorities[q.queue_family_index as usize] = unsafe { *q.p_queue_priorities };
    }
    Ok(priorities)
}

pub(super) unsafe extern "system" fn queue(
    d: vk::Device,
    family: u32,
    _: u32,
    out: *mut vk::Queue,
) {
    let dev = device(d);
    unsafe { (dev.next.fp_v1_0().get_device_queue)(d, 0, family, out) };
}

pub(super) unsafe extern "system" fn queue2(
    d: vk::Device,
    info: *const vk::DeviceQueueInfo2,
    out: *mut vk::Queue,
) {
    let dev = device(d);
    let mut request = unsafe { *info };
    request.queue_index = request.queue_family_index;
    request.queue_family_index = 0;
    unsafe { (dev.next.fp_v1_1().get_device_queue2)(d, &request, out) };
}

pub(super) unsafe extern "system" fn create_pool(
    d: vk::Device,
    info: *const vk::CommandPoolCreateInfo,
    alloc: Allocator,
    out: *mut vk::CommandPool,
) -> vk::Result {
    let dev = device(d);
    let mut request = unsafe { *info };
    request.queue_family_index = 0;
    unsafe { (dev.next.fp_v1_0().create_command_pool)(d, &request, alloc, out) }
}

pub(super) unsafe extern "system" fn session(
    _: vk::Device,
    info: *const vk::VideoSessionCreateInfoKHR,
    _: Allocator,
    out: *mut vk::VideoSessionKHR,
) -> vk::Result {
    let info = unsafe { &*info };
    let session = match unsafe { Session::new(info, operations(info.queue_family_index)) } {
        Ok(session) => session,
        Err(e) => return e,
    };
    unsafe { out.write(vk::VideoSessionKHR::allocate(session)) };
    vk::Result::SUCCESS
}
