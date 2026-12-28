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
    lookup!(name, PFN_vkGetInstanceProcAddr => vk_icdGetInstanceProcAddr);
    if instance.is_null() {
        lookup!(name,
            PFN_vkEnumerateInstanceVersion => device::version,
            PFN_vkEnumerateInstanceExtensionProperties => device::instance_extensions,
            PFN_vkEnumerateInstanceLayerProperties => device::base::instance_layers,
            PFN_vkCreateInstance => device::create_instance,
        );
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
        PFN_vkGetPhysicalDeviceSparseImageFormatProperties2 => device::base::sparse_formats2,
        PFN_vkGetPhysicalDeviceExternalBufferProperties => device::base::external_buffer,
        PFN_vkGetPhysicalDeviceExternalFenceProperties => device::base::external_fence,
        PFN_vkGetPhysicalDeviceExternalSemaphoreProperties => device::base::external_semaphore,
        PFN_vkGetPhysicalDeviceToolProperties => device::base::tools,
        PFN_vkEnumerateDeviceLayerProperties => device::base::device_layers,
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

unsafe extern "system" fn device_proc(
    device: vk::Device,
    p: *const c_char,
) -> vk::PFN_vkVoidFunction {
    use abi::Object;
    if device.is_null() {
        return None;
    }
    let name = unsafe { CStr::from_ptr(p) }.to_bytes();
    let extensions = &unsafe { device.get() }.data.extensions;
    device_lookup(name, |extension| extensions.contains(&extension))
}

fn device_entry(name: &[u8]) -> vk::PFN_vkVoidFunction {
    device_lookup(name, device::available)
}

fn device_lookup(name: &[u8], enabled: impl Fn(&CStr) -> bool) -> vk::PFN_vkVoidFunction {
    use lye::{ext, khr};
    lookup!(name,
        PFN_vkGetDeviceProcAddr => device_proc,
        PFN_vkDestroyDevice => device::destroy_device,
        PFN_vkGetDeviceQueue => device::queue,
        PFN_vkGetDeviceQueue2 => device::queue2,
        PFN_vkGetDeviceGroupPeerMemoryFeatures => device::base::peer_memory,
        PFN_vkQueueBindSparse => device::base::bind_sparse,
        PFN_vkGetBufferDeviceAddress => device::base::buffer_address,
        PFN_vkGetBufferOpaqueCaptureAddress => device::base::buffer_address,
        PFN_vkGetDeviceMemoryOpaqueCaptureAddress => device::base::capture_address,
        PFN_vkCreatePrivateDataSlot => device::private::create,
        PFN_vkDestroyPrivateDataSlot => device::private::destroy,
        PFN_vkGetPrivateData => device::private::get,
        PFN_vkSetPrivateData => device::private::set,
        PFN_vkDeviceWaitIdle => device::device_wait,
        PFN_vkQueueWaitIdle => device::queue_wait,
        PFN_vkAllocateMemory => memory::allocate,
        PFN_vkFreeMemory => memory::free,
        PFN_vkMapMemory => memory::map,
        PFN_vkUnmapMemory => memory::unmap,
        PFN_vkFlushMappedMemoryRanges => memory::coherent,
        PFN_vkInvalidateMappedMemoryRanges => memory::coherent,
        PFN_vkGetDeviceMemoryCommitment => memory::commitment,
        PFN_vkGetDeviceBufferMemoryRequirements => memory::device_buffer_requirements,
        PFN_vkGetDeviceImageMemoryRequirements => memory::device_image_requirements,
        PFN_vkGetDeviceImageSparseMemoryRequirements => memory::device_sparse_requirements,
        PFN_vkGetImageSparseMemoryRequirements => memory::sparse_requirements,
        PFN_vkGetImageSparseMemoryRequirements2 => memory::sparse_requirements2,
        PFN_vkGetImageSubresourceLayout => memory::subresource_layout,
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
        PFN_vkCreateFence => sync::create_fence,
        PFN_vkDestroyFence => sync::destroy_fence,
        PFN_vkGetFenceStatus => sync::fence_status,
        PFN_vkResetFences => sync::reset_fences,
        PFN_vkWaitForFences => sync::wait_fences,
        PFN_vkQueueSubmit => sync::submit,
        PFN_vkQueueSubmit2 => sync::submit2,
        PFN_vkCreateEvent => command::events::create,
        PFN_vkDestroyEvent => command::events::destroy,
        PFN_vkGetEventStatus => command::events::status,
        PFN_vkSetEvent => command::events::set,
        PFN_vkResetEvent => command::events::reset,
        PFN_vkCmdSetEvent => command::events::cmd_set,
        PFN_vkCmdResetEvent => command::events::cmd_reset,
        PFN_vkCmdWaitEvents => command::events::cmd_wait,
        PFN_vkCmdSetEvent2 => command::events::cmd_set2,
        PFN_vkCmdResetEvent2 => command::events::cmd_reset2,
        PFN_vkCmdWaitEvents2 => command::events::cmd_wait2,
        PFN_vkCreateQueryPool => query::create,
        PFN_vkDestroyQueryPool => query::destroy,
        PFN_vkResetQueryPool => query::reset,
        PFN_vkGetQueryPoolResults => query::results,
        PFN_vkCreateCommandPool => command::create_pool,
        PFN_vkDestroyCommandPool => command::destroy_pool,
        PFN_vkTrimCommandPool => command::trim,
        PFN_vkResetCommandPool => command::reset_pool,
        PFN_vkAllocateCommandBuffers => command::allocate,
        PFN_vkFreeCommandBuffers => command::free,
        PFN_vkResetCommandBuffer => command::reset,
        PFN_vkBeginCommandBuffer => command::begin,
        PFN_vkEndCommandBuffer => command::end,
        PFN_vkCmdExecuteCommands => command::execute_commands,
        PFN_vkCmdSetDeviceMask => command::set_device_mask,
        PFN_vkCmdWriteTimestamp => command::timestamp,
        PFN_vkCmdWriteTimestamp2 => command::timestamp2,
        PFN_vkCmdCopyQueryPoolResults => command::copy_queries,
        PFN_vkCmdPipelineBarrier => command::barrier,
        PFN_vkCmdPipelineBarrier2 => command::barrier2,
        PFN_vkCmdCopyBuffer => command::copy_buffer,
        PFN_vkCmdFillBuffer => command::fill_buffer,
        PFN_vkCmdUpdateBuffer => command::update_buffer,
        PFN_vkCmdCopyImage => command::copy_image,
        PFN_vkCmdCopyBuffer2 => command::copy_buffer2,
        PFN_vkCmdCopyImage2 => command::copy_image2,
        PFN_vkCmdCopyBufferToImage2 => command::upload2,
        PFN_vkCmdCopyImageToBuffer2 => command::download2,
        PFN_vkCmdCopyBufferToImage => command::upload,
        PFN_vkCmdCopyImageToBuffer => command::download,
        PFN_vkCmdResetQueryPool => command::reset_queries,
        PFN_vkCmdBeginQuery => command::begin_query,
        PFN_vkCmdEndQuery => command::end_query,
    );
    if enabled(khr::timeline_semaphore::NAME) {
        lookup!(name,
            PFN_vkGetSemaphoreCounterValueKHR => sync::counter,
            PFN_vkSignalSemaphoreKHR => sync::signal,
            PFN_vkWaitSemaphoresKHR => sync::wait,
        );
    }
    if enabled(khr::synchronization2::NAME) {
        lookup!(name,
            PFN_vkCmdSetEvent2KHR => command::events::cmd_set2,
            PFN_vkCmdResetEvent2KHR => command::events::cmd_reset2,
            PFN_vkCmdWaitEvents2KHR => command::events::cmd_wait2,
            PFN_vkCmdWriteTimestamp2KHR => command::timestamp2,
            PFN_vkCmdPipelineBarrier2KHR => command::barrier2,
            PFN_vkQueueSubmit2KHR => sync::submit2,
        );
    }
    if enabled(ext::private_data::NAME) {
        lookup!(name,
            PFN_vkCreatePrivateDataSlotEXT => device::private::create,
            PFN_vkDestroyPrivateDataSlotEXT => device::private::destroy,
            PFN_vkGetPrivateDataEXT => device::private::get,
            PFN_vkSetPrivateDataEXT => device::private::set,
        );
    }
    if enabled(ext::host_query_reset::NAME) {
        lookup!(name, PFN_vkResetQueryPoolEXT => query::reset);
    }
    if enabled(khr::maintenance4::NAME) {
        lookup!(name,
            PFN_vkGetDeviceBufferMemoryRequirementsKHR => memory::device_buffer_requirements,
            PFN_vkGetDeviceImageMemoryRequirementsKHR => memory::device_image_requirements,
            PFN_vkGetDeviceImageSparseMemoryRequirementsKHR => memory::device_sparse_requirements,
        );
    }
    if enabled(khr::video_queue::NAME) {
        lookup!(name,
            PFN_vkCreateVideoSessionKHR => session::create,
            PFN_vkDestroyVideoSessionKHR => session::destroy,
            PFN_vkGetVideoSessionMemoryRequirementsKHR => session::requirements,
            PFN_vkBindVideoSessionMemoryKHR => session::bind,
            PFN_vkCreateVideoSessionParametersKHR => session::create_parameters,
            PFN_vkUpdateVideoSessionParametersKHR => session::update_parameters,
            PFN_vkDestroyVideoSessionParametersKHR => session::destroy_parameters,
            PFN_vkCmdBeginVideoCodingKHR => command::begin_video,
            PFN_vkCmdControlVideoCodingKHR => command::control,
            PFN_vkCmdEndVideoCodingKHR => command::end_video,
        );
    }
    if enabled(khr::video_decode_queue::NAME) {
        lookup!(name, PFN_vkCmdDecodeVideoKHR => command::decode);
    }
    if enabled(khr::video_encode_queue::NAME) {
        lookup!(name,
            PFN_vkGetEncodedVideoSessionParametersKHR => session::encoded_parameters,
            PFN_vkCmdEncodeVideoKHR => command::encode,
        );
    }
    None
}
