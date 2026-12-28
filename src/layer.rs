//! Opt-in Vulkan layer; the loader's first dispatch word is shared with child handles

mod barriers;
mod commands;
mod extensions;
mod images;
mod loader;
mod memory;
mod queues;
mod submit;

use crate::{
    abi::{Allocator, array, find},
    profile, session,
};
pub(crate) use extensions::video_extensions;
use lye::{Handle, TaggedStructure, khr, vk};
pub(crate) use memory::Memory;
use std::{
    collections::HashMap,
    ffi::{CStr, c_char},
    sync::{Arc, LazyLock, RwLock},
};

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
    backend: Backend,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Backend {
    Native,
    Lavapipe,
}

impl Backend {
    // Instance lookups also return device commands; keep native video handles out of Softvideo
    unsafe fn detect(next: &lye::Instance) -> Self {
        let Ok(devices) = (unsafe { next.enumerate_physical_devices() }) else {
            return Self::Native;
        };
        let &[pd] = devices.as_slice() else {
            return Self::Native;
        };
        let mut driver = vk::PhysicalDeviceDriverProperties::default();
        let mut props = vk::PhysicalDeviceProperties2::default().push(&mut driver);
        unsafe { next.get_physical_device_properties2(pd, &mut props) };
        if props.properties.api_version >= vk::API_VERSION_1_3
            && driver.driver_id == vk::DriverId::MESA_LLVMPIPE
            && matches!(unsafe {next.get_physical_device_queue_family_properties(pd)}.as_slice(), [q] if q.queue_count >= 2)
        {
            Self::Lavapipe
        } else {
            Self::Native
        }
    }
}

struct Device {
    proc: vk::PFN_vkGetDeviceProcAddr,
    next: lye::Device,
    backend: Backend,
    video: Vec<&'static CStr>,
    memory: Arc<Memory>,
    commands: commands::Commands,
    queues: submit::Queues,
}
impl Device {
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
        let backend = if api >= vk::API_VERSION_1_3 {
            unsafe { Backend::detect(&next) }
        } else {
            Backend::Native
        };
        let state = Instance {
            proc,
            physical,
            backend,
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
    let priorities;
    let queues;
    if i.backend == Backend::Lavapipe {
        for &p in unsafe {
            array(
                request.pp_enabled_extension_names,
                request.enabled_extension_count,
            )
        } {
            let name = unsafe { CStr::from_ptr(p) };
            if let Some((owned, _)) = video_extensions().find(|&(n, _)| n == name) {
                video.push(owned);
            } else {
                native.push(p);
            }
        }
        priorities = match unsafe { queues::priorities(&request) } {
            Ok(v) => v,
            Err(e) => return e,
        };
        queues = [vk::DeviceQueueCreateInfo::default().queue_priorities(&priorities)];
        request = request
            .queue_create_infos(&queues)
            .enabled_extension_names(&native);
        if video.contains(&khr::video_queue::NAME)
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
    let state = Device {
        proc,
        next,
        backend: i.backend,
        video,
        memory: Arc::default(),
        commands: Default::default(),
        queues: Default::default(),
    };
    DEVICES
        .write()
        .unwrap()
        .insert(key(handle), Arc::new(state));
    vk::Result::SUCCESS
}

unsafe extern "system" fn destroy_device(handle: vk::Device, alloc: Allocator) {
    let d = DEVICES.write().unwrap().remove(&key(handle)).unwrap();
    unsafe { d.queues.shutdown() };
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
    if i.backend == Backend::Lavapipe
        && let Some(f) = physical_entry(name)
            .or_else(|| native_entry(name))
            .or_else(|| video_entry(name, |s| video_extensions().any(|(n, _)| n == s)))
    {
        return Some(f);
    }
    unsafe { (i.proc)(handle, p) }
}

unsafe extern "system" fn physical_proc(
    handle: vk::Instance,
    p: *const c_char,
) -> vk::PFN_vkVoidFunction {
    let name = unsafe { CStr::from_ptr(p) }.to_bytes();
    let i = instance(handle);
    if i.backend == Backend::Lavapipe
        && let Some(f) = physical_entry(name)
    {
        return Some(f);
    }
    unsafe { (i.physical?)(handle, p) }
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
        PFN_vkGetPhysicalDeviceVideoCapabilitiesKHR => profile::capabilities,
        PFN_vkGetPhysicalDeviceVideoFormatPropertiesKHR => profile::formats,
    );
    if crate::encode::available() {
        lookup!(name, PFN_vkGetPhysicalDeviceVideoEncodeQualityLevelPropertiesKHR => profile::quality);
    }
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
    if d.backend == Backend::Lavapipe
        && let Some(f) = video_entry(name, |s| d.video.contains(&s))
    {
        return Some(f);
    }
    let native = unsafe { (d.proc)(handle, p) }?;
    if d.backend == Backend::Lavapipe
        && let Some(f) = native_entry(name)
    {
        return Some(f);
    }
    Some(native)
}

fn native_entry(name: &[u8]) -> vk::PFN_vkVoidFunction {
    lookup!(name,
        PFN_vkGetDeviceQueue => queues::queue,
        PFN_vkGetDeviceQueue2 => queues::queue2,
        PFN_vkCreateCommandPool => queues::create_pool,
        PFN_vkQueueSubmit => submit::submit,
        PFN_vkQueueSubmit2 => submit::submit2,
        PFN_vkQueueSubmit2KHR => submit::submit2,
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
        PFN_vkGetDeviceImageMemoryRequirements => memory::device_image_requirements,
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
            PFN_vkCreateVideoSessionKHR => queues::session,
            PFN_vkDestroyVideoSessionKHR => session::destroy,
            PFN_vkGetVideoSessionMemoryRequirementsKHR => session::requirements,
            PFN_vkBindVideoSessionMemoryKHR => session::bind,
            PFN_vkCreateVideoSessionParametersKHR => session::create_parameters,
            PFN_vkUpdateVideoSessionParametersKHR => session::update_parameters,
            PFN_vkDestroyVideoSessionParametersKHR => session::destroy_parameters,
        );
    }
    if enabled(khr::video_decode_queue::NAME) {
        lookup!(name, PFN_vkCmdDecodeVideoKHR => commands::decode);
    }
    if enabled(khr::video_encode_queue::NAME) {
        lookup!(name,
            PFN_vkCmdEncodeVideoKHR => commands::encode,
            PFN_vkGetEncodedVideoSessionParametersKHR => session::encoded_parameters,
        );
    }
    None
}
