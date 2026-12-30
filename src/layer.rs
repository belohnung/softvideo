//! Opt-in Vulkan layer; the loader's first dispatch word is shared with child handles

mod barriers;
mod commands;
mod extensions;
mod images;
mod loader;
mod memory;
mod queues;
mod sessions;
mod submit;

use crate::{
    abi::{Allocator, array, find},
    profile,
};
pub(crate) use extensions::video_extensions;
use lye::{Handle, TaggedStructure, ext, khr, vk};
pub(crate) use memory::Memory;
use std::{
    collections::HashMap,
    ffi::{CStr, c_char, c_void},
    sync::{Arc, LazyLock, RwLock},
};
use vk::{QueueFlags as Q, VideoCodecOperationFlagsKHR as Ops};

type Registry<T> = LazyLock<RwLock<HashMap<usize, Arc<T>>>>;
static INSTANCES: Registry<Instance> = LazyLock::new(Default::default);
static DEVICES: Registry<Device> = LazyLock::new(Default::default);

fn key(handle: impl Handle) -> usize {
    // All callers have a live dispatchable Vulkan handle from the loader
    unsafe { *(handle.as_raw() as *const usize) }
}

fn instance(handle: impl Handle) -> Arc<Instance> {
    INSTANCES.read().unwrap()[&key(handle)].clone()
}
fn device(handle: impl Handle) -> Arc<Device> {
    DEVICES.read().unwrap()[&key(handle)].clone()
}

struct Instance {
    proc: vk::PFN_vkGetInstanceProcAddr,
    physical: Option<vk::PFN_vkGetInstanceProcAddr>,
    next: lye::Instance,
    video: khr::video_queue::InstanceFn,
    encode: khr::video_encode_queue::InstanceFn,
    api: u32,
    backends: RwLock<HashMap<vk::PhysicalDevice, Backend>>,
}

impl Instance {
    fn backend(&self, pd: vk::PhysicalDevice) -> Backend {
        if let Some(&backend) = self.backends.read().unwrap().get(&pd) {
            return backend;
        }
        let backend = if self.api >= vk::API_VERSION_1_3 {
            unsafe { Backend::detect(&self.next, pd) }
        } else {
            Backend::Native
        };
        self.backends.write().unwrap().insert(pd, backend);
        backend
    }
}

#[derive(Clone, Copy)]
enum Backend {
    /// The driver has every codec, or can't take pictures from the CPU
    Native,
    Software(Software),
}

/// The codecs a driver lacks, on one queue family after its own
#[derive(Clone, Copy)]
pub(crate) struct Software {
    codecs: Ops,
    /// The driver's own codecs; its families, sessions and pictures stay its own
    driver: Ops,
    family: u32,
    /// The driver's family that runs our queue's barriers, copies and shaders
    backing: u32,
    memory: memory::Types,
}

impl Backend {
    unsafe fn detect(next: &lye::Instance, pd: vk::PhysicalDevice) -> Self {
        let props = unsafe { next.get_physical_device_properties(pd) };
        if props.api_version < vk::API_VERSION_1_3 || unsafe { misplaces_chroma(next, pd) } {
            return Self::Native;
        }
        let (families, driver) = unsafe { queues::driver(next, pd) };
        let codecs = profile::operations() & !driver;
        // Compute families can also transfer; one without graphics keeps clear of the display
        let compute = |f: &vk::QueueFamilyProperties| f.queue_flags.contains(Q::COMPUTE);
        let backing = families
            .iter()
            .position(|f| compute(f) && !f.queue_flags.contains(Q::GRAPHICS))
            .or_else(|| families.iter().position(compute));
        match backing {
            Some(backing) if !codecs.is_empty() && unsafe { images::reachable(next, pd) } => {
                Self::Software(Software {
                    codecs,
                    driver,
                    family: families.len() as u32,
                    backing: backing as u32,
                    memory: unsafe { memory::Types::read(next, pd) },
                })
            }
            _ => Self::Native,
        }
    }
}

/// Lavapipe says that both planes of a picture start at 0 before Mesa 26.1
unsafe fn misplaces_chroma(next: &lye::Instance, pd: vk::PhysicalDevice) -> bool {
    let mut driver = vk::PhysicalDeviceDriverProperties::default();
    let mut props = vk::PhysicalDeviceProperties2::default().push(&mut driver);
    unsafe { next.get_physical_device_properties2(pd, &mut props) };
    props.properties.driver_version < vk::make_api_version(0, 26, 1, 0)
        && driver.driver_id == vk::DriverId::MESA_LLVMPIPE
}

struct Device {
    proc: vk::PFN_vkGetDeviceProcAddr,
    next: lye::Device,
    backend: Backend,
    driver: DriverFn,
    video: Vec<&'static CStr>,
    memory: Arc<Memory>,
    commands: commands::Commands,
    queues: submit::Queues,
    sessions: sessions::Sessions,
}

/// The driver's own versions of what this layer answers for its objects
struct DriverFn {
    video: khr::video_queue::DeviceFn,
    decode: khr::video_decode_queue::DeviceFn,
    encode: khr::video_encode_queue::DeviceFn,
    present: khr::swapchain::DeviceFn,
    debug: ext::debug_utils::DeviceFn,
    semaphore_fd: khr::external_semaphore_fd::DeviceFn,
    fence_fd: khr::external_fence_fd::DeviceFn,
}

impl DriverFn {
    fn load(mut proc: impl FnMut(&CStr) -> *const c_void) -> Self {
        Self {
            video: khr::video_queue::DeviceFn::load(&mut proc),
            decode: khr::video_decode_queue::DeviceFn::load(&mut proc),
            encode: khr::video_encode_queue::DeviceFn::load(&mut proc),
            present: khr::swapchain::DeviceFn::load(&mut proc),
            debug: ext::debug_utils::DeviceFn::load(&mut proc),
            semaphore_fd: khr::external_semaphore_fd::DeviceFn::load(&mut proc),
            fence_fd: khr::external_fence_fd::DeviceFn::load(&mut proc),
        }
    }
}

impl Device {
    fn software(&self) -> &Software {
        match &self.backend {
            Backend::Software(software) => software,
            Backend::Native => unreachable!("only devices with software codecs are intercepted"),
        }
    }
    fn video_enabled(&self) -> bool {
        self.video.contains(&khr::video_queue::NAME)
    }
}

unsafe extern "system" fn create_instance(
    info: *const vk::InstanceCreateInfo,
    alloc: Allocator,
    out: *mut vk::Instance,
) -> vk::Result {
    let (proc, physical) = match unsafe {
        loader::advance(
            (*info).p_next,
            vk::StructureType::LOADER_INSTANCE_CREATE_INFO,
        )
    } {
        Ok(link) => link,
        Err(e) => return e,
    };
    let Some(create) = (unsafe { proc(vk::Instance::null(), c"vkCreateInstance".as_ptr()) }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let create = unsafe {
        std::mem::transmute::<unsafe extern "system" fn(), vk::PFN_vkCreateInstance>(create)
    };
    let result = unsafe { create(info, alloc, out) };
    if result == vk::Result::SUCCESS {
        let handle = unsafe { *out };
        let next = unsafe {
            lye::Instance::load(
                &lye::StaticFn {
                    get_instance_proc_addr: proc,
                },
                handle,
            )
        };
        let api = unsafe { (*info).p_application_info.as_ref() }
            .map_or(vk::API_VERSION_1_0, |app| app.api_version);
        let load = |name: &CStr| unsafe {
            std::mem::transmute::<vk::PFN_vkVoidFunction, *const c_void>(proc(
                handle,
                name.as_ptr(),
            ))
        };
        let state = Instance {
            proc,
            physical,
            video: khr::video_queue::InstanceFn::load(load),
            encode: khr::video_encode_queue::InstanceFn::load(load),
            api,
            backends: RwLock::default(),
            next,
        };
        INSTANCES
            .write()
            .unwrap()
            .insert(key(handle), Arc::new(state));
    }
    result
}

unsafe extern "system" fn destroy_instance(handle: vk::Instance, alloc: Allocator) {
    let i = INSTANCES.write().unwrap().remove(&key(handle)).unwrap();
    unsafe { (i.next.fp_v1_0().destroy_instance)(handle, alloc) };
}

unsafe extern "system" fn create_device(
    pd: vk::PhysicalDevice,
    info: *const vk::DeviceCreateInfo,
    alloc: Allocator,
    out: *mut vk::Device,
) -> vk::Result {
    let i = instance(pd);
    let (gipa, proc): (_, vk::PFN_vkGetDeviceProcAddr) = match unsafe {
        loader::advance((*info).p_next, vk::StructureType::LOADER_DEVICE_CREATE_INFO)
    } {
        Ok(link) => link,
        Err(e) => return e,
    };
    let Some(create) = (unsafe { gipa(i.next.handle(), c"vkCreateDevice".as_ptr()) }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let create = unsafe {
        std::mem::transmute::<unsafe extern "system" fn(), vk::PFN_vkCreateDevice>(create)
    };
    let mut request = unsafe { *info };
    let mut native = Vec::new();
    let mut video = Vec::new();
    let mut timeline =
        vk::PhysicalDeviceTimelineSemaphoreFeatures::default().timeline_semaphore(true);
    let backend = i.backend(pd);
    let mut plan = queues::Plan::default();
    if let Backend::Software(software) = backend {
        let driver = match unsafe { i.next.enumerate_device_extension_properties(pd, None) } {
            Ok(list) => list,
            Err(e) => return e,
        };
        for &p in unsafe {
            array(
                request.pp_enabled_extension_names,
                request.enabled_extension_count,
            )
        } {
            let name = unsafe { CStr::from_ptr(p) };
            let ours = software.extensions().find(|&(n, _)| n == name);
            if let Some((owned, _)) = ours {
                video.push(owned);
            }
            if ours.is_none() || extensions::contains(&driver, name) {
                native.push(p);
            }
        }
        let families = unsafe { i.next.get_physical_device_queue_family_properties(pd) };
        plan = unsafe { queues::Plan::new(&request, &software, &families) };
        request = request
            .queue_create_infos(plan.requests())
            .enabled_extension_names(&native);
        // Our queue needs them, and so do the driver's once they copy our query results
        if (plan.queue().is_some() || video.contains(&khr::video_queue::NAME))
            && unsafe { find::<vk::PhysicalDeviceTimelineSemaphoreFeatures>(request.p_next) }
                .is_none()
            && unsafe { find::<vk::PhysicalDeviceVulkan12Features>(request.p_next) }.is_none()
        {
            request = request.push(&mut timeline);
        }
    }
    let result = unsafe { create(pd, &request, alloc, out) };
    if result != vk::Result::SUCCESS {
        return result;
    }
    let handle = unsafe { *out };
    let next = unsafe {
        lye::Device::load_with(
            |name| std::mem::transmute(proc(handle, name.as_ptr())),
            handle,
        )
    };
    let driver = DriverFn::load(|name| unsafe {
        std::mem::transmute::<vk::PFN_vkVoidFunction, *const c_void>(proc(handle, name.as_ptr()))
    });
    let memory = Arc::<Memory>::default();
    let queues = match unsafe { submit::Queues::new(&next, plan.queue(), memory.clone()) } {
        Ok(queues) => queues,
        Err(e) => {
            unsafe { next.destroy_device(alloc.as_ref()) };
            return e;
        }
    };
    let state = Device {
        proc,
        next,
        backend,
        driver,
        video,
        memory,
        commands: Default::default(),
        queues,
        sessions: Default::default(),
    };
    DEVICES
        .write()
        .unwrap()
        .insert(key(handle), Arc::new(state));
    vk::Result::SUCCESS
}

unsafe extern "system" fn destroy_device(handle: vk::Device, alloc: Allocator) {
    let d = DEVICES.write().unwrap().remove(&key(handle)).unwrap();
    let d = Arc::into_inner(d).expect("no other call uses a device while it's destroyed");
    d.queues.shutdown();
    unsafe { (d.next.fp_v1_0().destroy_device)(handle, alloc) };
}

// Type check each entry before erasing its signature for the loader
macro_rules! lookup {
    ($name:expr, $($pfn:ident => $func:path),+ $(,)?) => {{
        $(if $name == &stringify!($pfn).as_bytes()[4..] {
            let f: vk::$pfn = $func;
            return unsafe { std::mem::transmute::<vk::$pfn, vk::PFN_vkVoidFunction>(f) };
        })+
    }};
}

unsafe extern "system" fn instance_proc(
    handle: vk::Instance,
    p: *const c_char,
) -> vk::PFN_vkVoidFunction {
    let name = unsafe { CStr::from_ptr(p) }.to_bytes();
    lookup!(name,
        PFN_vkGetInstanceProcAddr => instance_proc,
        PFN_vkCreateInstance => create_instance,
        PFN_vkGetDeviceProcAddr => device_proc,
        PFN_vkCreateDevice => create_device,
    );
    if handle.is_null() {
        return None;
    }
    lookup!(name,
        PFN_vkDestroyInstance => destroy_instance,
        PFN_vkDestroyDevice => destroy_device,
    );
    let i = instance(handle);
    let next = unsafe { (i.proc)(handle, p) };
    if i.api < vk::API_VERSION_1_3 {
        return next;
    }
    video_physical_entry(name)
        .or_else(|| video_entry(name, |s| video_extensions().any(|(n, _)| n == s)))
        .or_else(|| next.and(physical_entry(name).or_else(|| native_entry(name))))
        .or(next)
}

unsafe extern "system" fn physical_proc(
    handle: vk::Instance,
    p: *const c_char,
) -> vk::PFN_vkVoidFunction {
    let name = unsafe { CStr::from_ptr(p) }.to_bytes();
    let i = instance(handle);
    let next = i.physical.and_then(|get| unsafe { get(handle, p) });
    if i.api < vk::API_VERSION_1_3 {
        return next;
    }
    video_physical_entry(name)
        .or_else(|| next.and(physical_entry(name)))
        .or(next)
}

fn physical_entry(name: &[u8]) -> vk::PFN_vkVoidFunction {
    lookup!(name,
        PFN_vkEnumerateDeviceExtensionProperties => extensions::enumerate_device,
        PFN_vkGetPhysicalDeviceQueueFamilyProperties => queues::queues,
        PFN_vkGetPhysicalDeviceQueueFamilyProperties2 => queues::queues2,
        PFN_vkGetPhysicalDeviceQueueFamilyProperties2KHR => queues::queues2,
        PFN_vkGetPhysicalDeviceFeatures2 => extensions::features,
        PFN_vkGetPhysicalDeviceFeatures2KHR => extensions::features,
        PFN_vkGetPhysicalDeviceFormatProperties => images::format,
        PFN_vkGetPhysicalDeviceFormatProperties2 => images::format2,
        PFN_vkGetPhysicalDeviceFormatProperties2KHR => images::format2,
        PFN_vkGetPhysicalDeviceImageFormatProperties => images::image_format,
        PFN_vkGetPhysicalDeviceImageFormatProperties2 => images::image_format2,
        PFN_vkGetPhysicalDeviceImageFormatProperties2KHR => images::image_format2,
        PFN_vkGetPhysicalDeviceSurfaceSupportKHR => queues::surface_support,
        PFN_vkGetPhysicalDeviceWaylandPresentationSupportKHR => queues::wayland_support,
        PFN_vkGetPhysicalDeviceXcbPresentationSupportKHR => queues::xcb_support,
        PFN_vkGetPhysicalDeviceXlibPresentationSupportKHR => queues::xlib_support,
    );
    None
}

fn video_physical_entry(name: &[u8]) -> vk::PFN_vkVoidFunction {
    lookup!(name,
        PFN_vkGetPhysicalDeviceVideoCapabilitiesKHR => extensions::video_capabilities,
        PFN_vkGetPhysicalDeviceVideoFormatPropertiesKHR => images::video_formats,
        PFN_vkGetPhysicalDeviceVideoEncodeQualityLevelPropertiesKHR => extensions::encode_quality,
    );
    None
}

unsafe extern "system" fn device_proc(
    handle: vk::Device,
    p: *const c_char,
) -> vk::PFN_vkVoidFunction {
    let name = unsafe { CStr::from_ptr(p) }.to_bytes();
    lookup!(name, PFN_vkGetDeviceProcAddr => device_proc);
    if handle.is_null() {
        return None;
    }
    let d = device(handle);
    lookup!(name, PFN_vkDestroyDevice => destroy_device);
    let Backend::Software(_) = d.backend else {
        return unsafe { (d.proc)(handle, p) };
    };
    if let Some(f) = video_entry(name, |s| d.video.contains(&s)) {
        return Some(f);
    }
    let native = unsafe { (d.proc)(handle, p) }?;
    native_entry(name).or(Some(native))
}

fn native_entry(name: &[u8]) -> vk::PFN_vkVoidFunction {
    lookup!(name,
        PFN_vkGetDeviceQueue => queues::queue,
        PFN_vkGetDeviceQueue2 => queues::queue2,
        PFN_vkCreateCommandPool => queues::create_pool,
        PFN_vkQueueSubmit => submit::submit,
        PFN_vkQueueSubmit2 => submit::submit2,
        PFN_vkQueueSubmit2KHR => submit::submit2,
        PFN_vkQueueWaitIdle => submit::wait_idle,
        PFN_vkDeviceWaitIdle => submit::device_wait_idle,
        PFN_vkQueueBindSparse => submit::bind_sparse,
        PFN_vkQueuePresentKHR => submit::present,
        PFN_vkQueueBeginDebugUtilsLabelEXT => submit::begin_label,
        PFN_vkQueueEndDebugUtilsLabelEXT => submit::end_label,
        PFN_vkQueueInsertDebugUtilsLabelEXT => submit::insert_label,
        PFN_vkSetDebugUtilsObjectNameEXT => submit::name_object,
        PFN_vkSetDebugUtilsObjectTagEXT => submit::tag_object,
        PFN_vkGetSemaphoreFdKHR => submit::semaphore_fd,
        PFN_vkGetFenceFdKHR => submit::fence_fd,
        PFN_vkCreateSemaphore => submit::create_semaphore,
        PFN_vkDestroySemaphore => submit::destroy_semaphore,
        PFN_vkDestroyCommandPool => commands::destroy_pool,
        PFN_vkAllocateCommandBuffers => commands::allocate,
        PFN_vkFreeCommandBuffers => commands::free,
        PFN_vkBeginCommandBuffer => commands::begin,
        PFN_vkEndCommandBuffer => commands::end,
        PFN_vkCreateQueryPool => commands::create_query,
        PFN_vkDestroyQueryPool => commands::destroy_query,
        PFN_vkGetQueryPoolResults => commands::results,
        PFN_vkResetQueryPool => commands::reset_query,
        PFN_vkResetQueryPoolEXT => commands::reset_query,
        PFN_vkCmdPipelineBarrier => barriers::barrier,
        PFN_vkCmdPipelineBarrier2 => barriers::barrier2,
        PFN_vkCmdPipelineBarrier2KHR => barriers::barrier2,
        PFN_vkCmdResetQueryPool => commands::reset_queries,
        PFN_vkCmdCopyQueryPoolResults => commands::copy_queries,
        PFN_vkCmdBeginQuery => commands::begin_query,
        PFN_vkCmdEndQuery => commands::end_query,
        PFN_vkAllocateMemory => memory::allocate,
        PFN_vkFreeMemory => memory::free,
        PFN_vkMapMemory => memory::map,
        PFN_vkUnmapMemory => memory::unmap,
        PFN_vkMapMemory2 => memory::map2,
        PFN_vkMapMemory2KHR => memory::map2,
        PFN_vkUnmapMemory2 => memory::unmap2,
        PFN_vkUnmapMemory2KHR => memory::unmap2,
        PFN_vkCreateImage => memory::create_image,
        PFN_vkDestroyImage => memory::destroy_image,
        PFN_vkCreateImageView => memory::create_view,
        PFN_vkDestroyImageView => memory::destroy_view,
        PFN_vkCreateBuffer => memory::create_buffer,
        PFN_vkDestroyBuffer => memory::destroy_buffer,
        PFN_vkBindBufferMemory => memory::bind_buffer,
        PFN_vkBindBufferMemory2 => memory::bind_buffers,
        PFN_vkBindBufferMemory2KHR => memory::bind_buffers,
        PFN_vkBindImageMemory => memory::bind_image,
        PFN_vkBindImageMemory2 => memory::bind_images,
        PFN_vkBindImageMemory2KHR => memory::bind_images,
        PFN_vkGetImageMemoryRequirements => memory::image_requirements,
        PFN_vkGetImageMemoryRequirements2 => memory::image_requirements2,
        PFN_vkGetImageMemoryRequirements2KHR => memory::image_requirements2,
        PFN_vkGetBufferMemoryRequirements => memory::buffer_requirements,
        PFN_vkGetBufferMemoryRequirements2 => memory::buffer_requirements2,
        PFN_vkGetBufferMemoryRequirements2KHR => memory::buffer_requirements2,
        PFN_vkGetDeviceImageMemoryRequirements => memory::device_image_requirements,
        PFN_vkGetDeviceImageSparseMemoryRequirements => memory::device_image_sparse_requirements,
        PFN_vkGetDeviceImageSparseMemoryRequirementsKHR => memory::device_image_sparse_requirements,
        PFN_vkGetDeviceImageSubresourceLayout => memory::device_image_layout,
        PFN_vkGetDeviceImageSubresourceLayoutKHR => memory::device_image_layout,
        PFN_vkGetDeviceImageMemoryRequirementsKHR => memory::device_image_requirements,
        PFN_vkGetDeviceBufferMemoryRequirements => memory::device_buffer_requirements,
        PFN_vkGetDeviceBufferMemoryRequirementsKHR => memory::device_buffer_requirements,
    );
    None
}

fn video_entry(name: &[u8], enabled: impl Fn(&CStr) -> bool) -> vk::PFN_vkVoidFunction {
    if enabled(khr::video_queue::NAME) {
        lookup!(name,
            PFN_vkCmdBeginVideoCodingKHR => commands::begin_video,
            PFN_vkCmdEndVideoCodingKHR => commands::end_video,
            PFN_vkCmdControlVideoCodingKHR => commands::control,
            PFN_vkCreateVideoSessionKHR => sessions::create,
            PFN_vkDestroyVideoSessionKHR => sessions::destroy,
            PFN_vkGetVideoSessionMemoryRequirementsKHR => sessions::requirements,
            PFN_vkBindVideoSessionMemoryKHR => sessions::bind,
            PFN_vkCreateVideoSessionParametersKHR => sessions::create_parameters,
            PFN_vkUpdateVideoSessionParametersKHR => sessions::update_parameters,
            PFN_vkDestroyVideoSessionParametersKHR => sessions::destroy_parameters,
        );
    }
    if enabled(khr::video_decode_queue::NAME) {
        lookup!(name, PFN_vkCmdDecodeVideoKHR => commands::decode);
    }
    if enabled(khr::video_encode_queue::NAME) {
        lookup!(name,
            PFN_vkCmdEncodeVideoKHR => commands::encode,
            PFN_vkGetEncodedVideoSessionParametersKHR => sessions::encoded_parameters,
        );
    }
    None
}
