//! A CPU video ICD; see `vk_icd.h` for loader negotiation and dispatch

mod abi;
mod command;
mod decode_h264;
mod device;
mod encode;
mod h264;
mod memory;
mod profile;
mod query;
mod session;
mod sync;
mod vp9;

#[cfg(test)]
mod tests;

use lye::{Handle, vk};
use std::ffi::{CStr, c_char};

// Type check each entry before erasing its signature for the loader
macro_rules! lookup {
    ($name:expr, $($pfn:ident => $func:path),+ $(,)?) => {{
        $(if $name == &stringify!($pfn).as_bytes()[4..] {
            let f: vk::$pfn = $func;
            return unsafe { std::mem::transmute::<vk::$pfn, vk::PFN_vkVoidFunction>(f) };
        })+
    }};
}

#[unsafe(no_mangle)]
unsafe extern "system" fn vk_icdNegotiateLoaderICDInterfaceVersion(
    version: *mut u32,
) -> vk::Result {
    unsafe { *version = (*version).min(7) };
    vk::Result::SUCCESS
}

#[unsafe(no_mangle)]
unsafe extern "system" fn vk_icdGetInstanceProcAddr(
    instance: vk::Instance,
    p: *const c_char,
) -> vk::PFN_vkVoidFunction {
    let name = unsafe { CStr::from_ptr(p) }.to_bytes();
    if name == b"vk_icdNegotiateLoaderICDInterfaceVersion" {
        type Negotiate = unsafe extern "system" fn(*mut u32) -> vk::Result;
        return unsafe {
            std::mem::transmute::<Negotiate, vk::PFN_vkVoidFunction>(
                vk_icdNegotiateLoaderICDInterfaceVersion,
            )
        };
    }
    if name == b"vk_icdGetPhysicalDeviceProcAddr" {
        return unsafe {
            std::mem::transmute::<vk::PFN_vkGetInstanceProcAddr, vk::PFN_vkVoidFunction>(
                vk_icdGetPhysicalDeviceProcAddr,
            )
        };
    }
    lookup!(name,
        PFN_vkGetInstanceProcAddr => vk_icdGetInstanceProcAddr,
        PFN_vkEnumerateInstanceVersion => device::version,
        PFN_vkEnumerateInstanceExtensionProperties => device::instance_extensions,
        PFN_vkCreateInstance => device::create_instance,
    );
    if instance.is_null() {
        return None;
    }
    lookup!(name,
        PFN_vkDestroyInstance => device::destroy_instance,
        PFN_vkEnumeratePhysicalDevices => device::physical_devices,
        PFN_vkEnumeratePhysicalDeviceGroups => device::groups,
        PFN_vkGetDeviceProcAddr => device_proc,
    );
    physical_proc(name).or_else(|| device_entry(name))
}

#[unsafe(no_mangle)]
unsafe extern "system" fn vk_icdGetPhysicalDeviceProcAddr(
    _: vk::Instance,
    p: *const c_char,
) -> vk::PFN_vkVoidFunction {
    physical_proc(unsafe { CStr::from_ptr(p) }.to_bytes())
}

fn physical_proc(name: &[u8]) -> vk::PFN_vkVoidFunction {
    lookup!(name,
        PFN_vkGetPhysicalDeviceProperties => device::properties,
        PFN_vkGetPhysicalDeviceProperties2 => device::properties2,
        PFN_vkGetPhysicalDeviceFeatures => device::features,
        PFN_vkGetPhysicalDeviceFeatures2 => device::features2,
        PFN_vkGetPhysicalDeviceMemoryProperties => device::memory,
        PFN_vkGetPhysicalDeviceMemoryProperties2 => device::memory2,
        PFN_vkGetPhysicalDeviceQueueFamilyProperties => device::queues,
        PFN_vkGetPhysicalDeviceQueueFamilyProperties2 => device::queues2,
        PFN_vkGetPhysicalDeviceFormatProperties => device::format,
        PFN_vkGetPhysicalDeviceFormatProperties2 => device::format2,
        PFN_vkGetPhysicalDeviceImageFormatProperties => device::image_format,
        PFN_vkGetPhysicalDeviceImageFormatProperties2 => device::image_format2,
        PFN_vkGetPhysicalDeviceSparseImageFormatProperties => device::sparse_formats,
        PFN_vkEnumerateDeviceExtensionProperties => device::extensions,
        PFN_vkCreateDevice => device::create_device,
        PFN_vkGetPhysicalDeviceVideoCapabilitiesKHR => profile::capabilities,
        PFN_vkGetPhysicalDeviceVideoFormatPropertiesKHR => profile::formats,
    );
    if encode::available() {
        lookup!(name,
            PFN_vkGetPhysicalDeviceVideoEncodeQualityLevelPropertiesKHR => profile::quality,
        );
    }
    None
}

unsafe extern "system" fn device_proc(_: vk::Device, p: *const c_char) -> vk::PFN_vkVoidFunction {
    device_entry(unsafe { CStr::from_ptr(p) }.to_bytes())
}

fn device_entry(name: &[u8]) -> vk::PFN_vkVoidFunction {
    lookup!(name,
        PFN_vkGetDeviceProcAddr => device_proc,
        PFN_vkDestroyDevice => device::destroy_device,
        PFN_vkGetDeviceQueue => device::queue,
        PFN_vkGetDeviceQueue2 => device::queue2,
        PFN_vkDeviceWaitIdle => device::device_wait,
        PFN_vkQueueWaitIdle => device::queue_wait,
        PFN_vkAllocateMemory => memory::allocate,
        PFN_vkFreeMemory => memory::free,
        PFN_vkMapMemory => memory::map,
        PFN_vkUnmapMemory => memory::unmap,
        PFN_vkFlushMappedMemoryRanges => memory::coherent,
        PFN_vkInvalidateMappedMemoryRanges => memory::coherent,
        PFN_vkCreateBuffer => memory::create_buffer,
        PFN_vkDestroyBuffer => memory::destroy_buffer,
        PFN_vkGetBufferMemoryRequirements => memory::buffer_requirements,
        PFN_vkGetBufferMemoryRequirements2 => memory::buffer_requirements2,
        PFN_vkBindBufferMemory => memory::bind_buffer,
        PFN_vkBindBufferMemory2 => memory::bind_buffers,
        PFN_vkCreateImage => memory::create_image,
        PFN_vkDestroyImage => memory::destroy_image,
        PFN_vkGetImageMemoryRequirements => memory::image_requirements,
        PFN_vkGetImageMemoryRequirements2 => memory::image_requirements2,
        PFN_vkBindImageMemory => memory::bind_image,
        PFN_vkBindImageMemory2 => memory::bind_images,
        PFN_vkCreateImageView => memory::create_view,
        PFN_vkDestroyImageView => memory::destroy_view,
        PFN_vkCreateSemaphore => sync::create_semaphore,
        PFN_vkDestroySemaphore => sync::destroy_semaphore,
        PFN_vkGetSemaphoreCounterValue => sync::counter,
        PFN_vkSignalSemaphore => sync::signal,
        PFN_vkWaitSemaphores => sync::wait,
        PFN_vkGetSemaphoreCounterValueKHR => sync::counter,
        PFN_vkSignalSemaphoreKHR => sync::signal,
        PFN_vkWaitSemaphoresKHR => sync::wait,
        PFN_vkCreateFence => sync::create_fence,
        PFN_vkDestroyFence => sync::destroy_fence,
        PFN_vkGetFenceStatus => sync::fence_status,
        PFN_vkResetFences => sync::reset_fences,
        PFN_vkWaitForFences => sync::wait_fences,
        PFN_vkQueueSubmit => sync::submit,
        PFN_vkQueueSubmit2 => sync::submit2,
        PFN_vkCreateQueryPool => query::create,
        PFN_vkDestroyQueryPool => query::destroy,
        PFN_vkGetQueryPoolResults => query::results,
        PFN_vkCreateVideoSessionKHR => session::create,
        PFN_vkDestroyVideoSessionKHR => session::destroy,
        PFN_vkGetVideoSessionMemoryRequirementsKHR => session::requirements,
        PFN_vkBindVideoSessionMemoryKHR => session::bind,
        PFN_vkCreateVideoSessionParametersKHR => session::create_parameters,
        PFN_vkUpdateVideoSessionParametersKHR => session::update_parameters,
        PFN_vkDestroyVideoSessionParametersKHR => session::destroy_parameters,
        PFN_vkCreateCommandPool => command::create_pool,
        PFN_vkDestroyCommandPool => command::destroy_pool,
        PFN_vkResetCommandPool => command::reset_pool,
        PFN_vkAllocateCommandBuffers => command::allocate,
        PFN_vkFreeCommandBuffers => command::free,
        PFN_vkResetCommandBuffer => command::reset,
        PFN_vkBeginCommandBuffer => command::begin,
        PFN_vkEndCommandBuffer => command::end,
        PFN_vkCmdPipelineBarrier => command::barrier,
        PFN_vkCmdPipelineBarrier2 => command::barrier2,
        PFN_vkCmdCopyBufferToImage => command::upload,
        PFN_vkCmdCopyImageToBuffer => command::download,
        PFN_vkCmdResetQueryPool => command::reset_queries,
        PFN_vkCmdBeginQuery => command::begin_query,
        PFN_vkCmdEndQuery => command::end_query,
        PFN_vkCmdBeginVideoCodingKHR => command::begin_video,
        PFN_vkCmdControlVideoCodingKHR => command::control,
        PFN_vkCmdEndVideoCodingKHR => command::end_video,
        PFN_vkCmdDecodeVideoKHR => command::decode,
    );
    if encode::available() {
        lookup!(name,
            PFN_vkGetEncodedVideoSessionParametersKHR => session::encoded_parameters,
            PFN_vkCmdEncodeVideoKHR => command::encode,
        );
    }
    None
}
