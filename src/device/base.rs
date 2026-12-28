//! Core entry points for a single physical device without layers, tools or external handles

use lye::vk;

pub unsafe extern "system" fn instance_layers(
    count: *mut u32,
    _: *mut vk::LayerProperties,
) -> vk::Result {
    unsafe { count.write(0) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn device_layers(
    _: vk::PhysicalDevice,
    count: *mut u32,
    out: *mut vk::LayerProperties,
) -> vk::Result {
    unsafe { instance_layers(count, out) }
}

pub unsafe extern "system" fn tools(
    _: vk::PhysicalDevice,
    count: *mut u32,
    _: *mut vk::PhysicalDeviceToolProperties,
) -> vk::Result {
    unsafe { count.write(0) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn sparse_formats2(
    _: vk::PhysicalDevice,
    _: *const vk::PhysicalDeviceSparseImageFormatInfo2,
    count: *mut u32,
    _: *mut vk::SparseImageFormatProperties2,
) {
    unsafe { count.write(0) };
}

pub unsafe extern "system" fn bind_sparse(
    _: vk::Queue,
    _: u32,
    _: *const vk::BindSparseInfo,
    _: vk::Fence,
) -> vk::Result {
    vk::Result::ERROR_FEATURE_NOT_PRESENT
}

pub unsafe extern "system" fn peer_memory(
    _: vk::Device,
    _: u32,
    _: u32,
    _: u32,
    out: *mut vk::PeerMemoryFeatureFlags,
) {
    unsafe { out.write(vk::PeerMemoryFeatureFlags::empty()) };
}

pub unsafe extern "system" fn external_buffer(
    _: vk::PhysicalDevice,
    _: *const vk::PhysicalDeviceExternalBufferInfo,
    out: *mut vk::ExternalBufferProperties,
) {
    unsafe { (*out).external_memory_properties = Default::default() };
}

pub unsafe extern "system" fn external_fence(
    _: vk::PhysicalDevice,
    _: *const vk::PhysicalDeviceExternalFenceInfo,
    out: *mut vk::ExternalFenceProperties,
) {
    unsafe {
        (*out).export_from_imported_handle_types = Default::default();
        (*out).compatible_handle_types = Default::default();
        (*out).external_fence_features = Default::default();
    }
}

pub unsafe extern "system" fn external_semaphore(
    _: vk::PhysicalDevice,
    _: *const vk::PhysicalDeviceExternalSemaphoreInfo,
    out: *mut vk::ExternalSemaphoreProperties,
) {
    unsafe {
        (*out).export_from_imported_handle_types = Default::default();
        (*out).compatible_handle_types = Default::default();
        (*out).external_semaphore_features = Default::default();
    }
}

// Address commands require bufferDeviceAddress or capture replay; neither feature is exposed
pub unsafe extern "system" fn buffer_address(
    _: vk::Device,
    _: *const vk::BufferDeviceAddressInfo,
) -> u64 {
    0
}
pub unsafe extern "system" fn capture_address(
    _: vk::Device,
    _: *const vk::DeviceMemoryOpaqueCaptureAddressInfo,
) -> u64 {
    0
}
