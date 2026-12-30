//! One queue family after the driver's own; a queue of the driver's runs what isn't video

use super::{
    Backend, Software, device, instance,
    submit::{Backing, BackingUse},
};
use crate::abi::{Allocator, array, fill};
use lye::{TaggedStructure, vk};
use std::ffi::c_void;
use vk::{QueueFlags as Q, VideoCodecOperationFlagsKHR as Ops};

/// The driver's families and all the codecs they have
pub(super) unsafe fn driver(
    next: &lye::Instance,
    pd: vk::PhysicalDevice,
) -> (Vec<vk::QueueFamilyProperties>, Ops) {
    let count = unsafe { next.get_physical_device_queue_family_properties2_len(pd) };
    let mut video = vec![vk::QueueFamilyVideoPropertiesKHR::default(); count];
    let mut families: Vec<_> = video
        .iter_mut()
        .map(|v| vk::QueueFamilyProperties2::default().push(v))
        .collect();
    unsafe { next.get_physical_device_queue_family_properties2(pd, &mut families) };
    let families = families.iter().map(|f| f.queue_family_properties).collect();
    let codecs = video
        .iter()
        .fold(Ops::NONE, |ops, v| ops | v.video_codec_operations);
    (families, codecs)
}

impl Software {
    /// The driver's family that stands for `index`
    pub(super) fn native(&self, index: u32) -> u32 {
        if index == self.family {
            self.backing
        } else {
            index
        }
    }

    fn properties(&self, backing: vk::QueueFamilyProperties) -> vk::QueueFamilyProperties {
        let mut flags = Q::COMPUTE | Q::TRANSFER;
        if self.codecs.intersects(Ops::DECODE_H264 | Ops::DECODE_VP9) {
            flags |= Q::VIDEO_DECODE_KHR;
        }
        if self.codecs.intersects(Ops::ENCODE_H264) {
            flags |= Q::VIDEO_ENCODE_KHR;
        }
        backing.queue_count(1).queue_flags(flags)
    }
}

pub(super) unsafe extern "system" fn queues(
    pd: vk::PhysicalDevice,
    count: *mut u32,
    out: *mut vk::QueueFamilyProperties,
) {
    let i = instance(pd);
    let get = i.next.fp_v1_0().get_physical_device_queue_family_properties;
    let Backend::Software(software) = i.backend(pd) else {
        return unsafe { get(pd, count, out) };
    };
    if out.is_null() {
        return unsafe { count.write(software.family + 1) };
    }
    let families = unsafe { i.next.get_physical_device_queue_family_properties(pd) };
    let ours = software.properties(families[software.backing as usize]);
    let families = families.into_iter().chain([ours]);
    let mut n = 0;
    for family in families.take(unsafe { *count } as usize) {
        unsafe { out.add(n as usize).write(family) };
        n += 1;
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
    let Backend::Software(software) = i.backend(pd) else {
        return unsafe { get(pd, count, out) };
    };
    if out.is_null() {
        return unsafe { count.write(software.family + 1) };
    }
    let n = unsafe { *count }.min(software.family + 1);
    unsafe { get(pd, &mut n.min(software.family), out) };
    if n == software.family + 1 {
        let backing = unsafe { i.next.get_physical_device_queue_family_properties(pd) }
            [software.backing as usize];
        unsafe {
            let ours = &mut *out.add(software.family as usize);
            ours.queue_family_properties = software.properties(backing);
            fill(
                ours.p_next,
                vk::QueueFamilyVideoPropertiesKHR::default()
                    .video_codec_operations(software.codecs),
            );
            fill(
                ours.p_next,
                vk::QueueFamilyQueryResultStatusPropertiesKHR::default()
                    .query_result_status_support(true),
            );
        }
    }
    unsafe { count.write(n) };
}

/// The queues to ask the driver for in place of the app's
#[derive(Default)]
pub(super) struct Plan {
    requests: Vec<vk::DeviceQueueCreateInfo<'static>>,
    // The requests point into these
    _priorities: Vec<Vec<f32>>,
    queue: QueuePlan,
}

#[derive(Default)]
enum QueuePlan {
    #[default]
    NotRequested,
    Requested(Backing),
}

impl Plan {
    /// Takes a spare queue of the backing family, or shares the app's first one where there's none
    ///
    /// SAFETY: valid create info; its chains outlive the plan's use
    pub(super) unsafe fn new(
        info: &vk::DeviceCreateInfo,
        software: &Software,
        families: &[vk::QueueFamilyProperties],
    ) -> Self {
        let mut plan = Self::default();
        let mut ours = None;
        for request in unsafe { array(info.p_queue_create_infos, info.queue_create_info_count) } {
            if request.queue_family_index == software.family {
                ours = Some(unsafe { *request.p_queue_priorities });
            } else {
                // The layer below reads the chain during the same call
                plan.requests.push(unsafe {
                    std::mem::transmute::<
                        vk::DeviceQueueCreateInfo<'_>,
                        vk::DeviceQueueCreateInfo<'static>,
                    >(*request)
                });
            }
        }
        let Some(priority) = ours else {
            return plan;
        };
        let family = software.backing;
        let available = families[family as usize].queue_count;
        let taken: u32 = plan
            .requests
            .iter()
            .filter(|r| r.queue_family_index == family)
            .map(|r| r.queue_count)
            .sum();
        // Protected queues are counted apart and can't run ordinary work
        let plain = plan
            .requests
            .iter_mut()
            .find(|r| r.queue_family_index == family && r.flags.is_empty());
        let (index, used_by) = match plain {
            Some(request) if taken < available => {
                let mut priorities =
                    unsafe { array(request.p_queue_priorities, request.queue_count) }.to_vec();
                priorities.push(priority);
                request.queue_count += 1;
                request.p_queue_priorities = priorities.as_ptr();
                plan._priorities.push(priorities);
                (request.queue_count - 1, BackingUse::Ours)
            }
            Some(_) => (0, BackingUse::SharedWithApp),
            None => {
                let priorities = vec![priority];
                let mut request = vk::DeviceQueueCreateInfo::default().queue_family_index(family);
                request.queue_count = 1;
                request.p_queue_priorities = priorities.as_ptr();
                plan.requests.push(request);
                plan._priorities.push(priorities);
                (0, BackingUse::Ours)
            }
        };
        plan.queue = QueuePlan::Requested(Backing {
            family,
            index,
            used_by,
        });
        plan
    }

    pub(super) fn requests(&self) -> &[vk::DeviceQueueCreateInfo<'static>] {
        &self.requests
    }

    pub(super) fn queue(&self) -> Option<Backing> {
        match self.queue {
            QueuePlan::NotRequested => None,
            QueuePlan::Requested(backing) => Some(backing),
        }
    }
}

pub(super) unsafe extern "system" fn queue(
    d: vk::Device,
    family: u32,
    index: u32,
    out: *mut vk::Queue,
) {
    let dev = device(d);
    unsafe {
        if family == dev.software().family {
            out.write(dev.queues.video());
        } else {
            (dev.next.fp_v1_0().get_device_queue)(d, family, index, out);
        }
    }
}

pub(super) unsafe extern "system" fn queue2(
    d: vk::Device,
    info: *const vk::DeviceQueueInfo2,
    out: *mut vk::Queue,
) {
    let dev = device(d);
    unsafe {
        if (*info).queue_family_index == dev.software().family {
            out.write(dev.queues.video());
        } else {
            (dev.next.fp_v1_1().get_device_queue2)(d, info, out);
        }
    }
}

pub(super) unsafe extern "system" fn create_pool(
    d: vk::Device,
    info: *const vk::CommandPoolCreateInfo,
    alloc: Allocator,
    out: *mut vk::CommandPool,
) -> vk::Result {
    let dev = device(d);
    let software = dev.software();
    let mut request = unsafe { *info };
    let family = request.queue_family_index;
    request.queue_family_index = software.native(family);
    let result = unsafe { (dev.next.fp_v1_0().create_command_pool)(d, &request, alloc, out) };
    if result == vk::Result::SUCCESS && family == software.family {
        dev.commands.add_pool(unsafe { *out });
    }
    result
}

/// Our queue draws nothing, so it shows nothing either; the driver doesn't know its index
macro_rules! presentation {
    ($name:ident, $command:literal, $pfn:ident $(, $arg:ident: $ty:ty)*) => {
        pub(super) unsafe extern "system" fn $name(
            pd: vk::PhysicalDevice,
            family: u32,
            $($arg: $ty),*
        ) -> vk::Bool32 {
            let i = instance(pd);
            if matches!(i.backend(pd), Backend::Software(s) if s.family == family) {
                return vk::FALSE;
            }
            unsafe {
                let next = (i.proc)(i.next.handle(), $command.as_ptr());
                std::mem::transmute::<vk::PFN_vkVoidFunction, vk::$pfn>(next)(pd, family $(, $arg)*)
            }
        }
    };
}
presentation!(wayland_support, c"vkGetPhysicalDeviceWaylandPresentationSupportKHR",
    PFN_vkGetPhysicalDeviceWaylandPresentationSupportKHR, display: *mut c_void);
presentation!(xcb_support, c"vkGetPhysicalDeviceXcbPresentationSupportKHR",
    PFN_vkGetPhysicalDeviceXcbPresentationSupportKHR, connection: *mut c_void, visual: u32);
presentation!(xlib_support, c"vkGetPhysicalDeviceXlibPresentationSupportKHR",
    PFN_vkGetPhysicalDeviceXlibPresentationSupportKHR, display: *mut c_void, visual: u64);

pub(super) unsafe extern "system" fn surface_support(
    pd: vk::PhysicalDevice,
    family: u32,
    surface: vk::SurfaceKHR,
    out: *mut vk::Bool32,
) -> vk::Result {
    let i = instance(pd);
    if matches!(i.backend(pd), Backend::Software(s) if s.family == family) {
        unsafe { out.write(vk::FALSE) };
        return vk::Result::SUCCESS;
    }
    unsafe {
        let next = (i.proc)(
            i.next.handle(),
            c"vkGetPhysicalDeviceSurfaceSupportKHR".as_ptr(),
        );
        std::mem::transmute::<vk::PFN_vkVoidFunction, vk::PFN_vkGetPhysicalDeviceSurfaceSupportKHR>(
            next,
        )(pd, family, surface, out)
    }
}
