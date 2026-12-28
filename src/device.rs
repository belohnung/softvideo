//! Device discovery; dispatchable children live as long as their parent

pub(crate) mod base;
mod families;
mod features;
pub(crate) mod private;
pub(crate) use features::{features, features2};

use crate::abi::{Allocator, Dispatch, Object, array, enumerate, fill};
use crate::encode;
use crate::profile::{self, Layout, Profile};
use crate::sync::{IdleScope, Queue, Wake};
use families::MAX_FAMILIES;
pub(crate) use families::{queues, queues2, supports};
use lye::{Handle, ext, khr, vk};
use std::{ffi::CStr, sync::Arc};

impl Object for vk::Instance {
    type Data = Dispatch<Dispatch<()>>;
}
pub struct Device {
    pub(crate) wake: Arc<Wake>,
    pub(crate) extensions: Vec<&'static CStr>,
    private: private::Store,
    queues: [Dispatch<Queue>; MAX_FAMILIES],
}

impl Object for vk::Device {
    type Data = Dispatch<Device>;
}

pub unsafe extern "system" fn version(out: *mut u32) -> vk::Result {
    unsafe { out.write(vk::API_VERSION_1_3) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn instance_extensions(
    _: *const std::ffi::c_char,
    count: *mut u32,
    _: *mut vk::ExtensionProperties,
) -> vk::Result {
    unsafe { count.write(0) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn create_instance(
    info: *const vk::InstanceCreateInfo,
    _: Allocator,
    out: *mut vk::Instance,
) -> vk::Result {
    if unsafe { (*info).enabled_extension_count } != 0 {
        return vk::Result::ERROR_EXTENSION_NOT_PRESENT;
    }
    unsafe { out.write(vk::Instance::allocate(Dispatch::new(Dispatch::new(())))) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy_instance(instance: vk::Instance, _: Allocator) {
    unsafe { instance.destroy() };
}

unsafe fn physical(instance: vk::Instance) -> vk::PhysicalDevice {
    vk::PhysicalDevice::from_raw(std::ptr::from_ref(&unsafe { instance.get() }.data) as u64)
}

pub unsafe extern "system" fn physical_devices(
    instance: vk::Instance,
    count: *mut u32,
    out: *mut vk::PhysicalDevice,
) -> vk::Result {
    unsafe { enumerate(count, out, &[physical(instance)]) }
}

pub unsafe extern "system" fn groups(
    instance: vk::Instance,
    count: *mut u32,
    out: *mut vk::PhysicalDeviceGroupProperties,
) -> vk::Result {
    unsafe {
        if !out.is_null() {
            if *count == 0 {
                return vk::Result::INCOMPLETE;
            }
            (*out).physical_device_count = 1;
            (*out).physical_devices[0] = physical(instance);
            (*out).subset_allocation = vk::FALSE;
        }
        count.write(1);
    }
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn properties(
    _: vk::PhysicalDevice,
    out: *mut vk::PhysicalDeviceProperties,
) {
    let limits = vk::PhysicalDeviceLimits::default()
        .max_image_dimension2_d(profile::MAX_SIDE)
        .max_image_array_layers(profile::MAX_LAYERS)
        .max_memory_allocation_count(4096)
        .min_memory_map_alignment(64)
        .min_texel_buffer_offset_alignment(1)
        .min_uniform_buffer_offset_alignment(1)
        .min_storage_buffer_offset_alignment(1)
        .non_coherent_atom_size(1)
        .buffer_image_granularity(1)
        .timestamp_period(1.0)
        .optimal_buffer_copy_offset_alignment(1)
        .optimal_buffer_copy_row_pitch_alignment(1);
    let props = vk::PhysicalDeviceProperties::default()
        .api_version(vk::API_VERSION_1_3)
        .driver_version(vk::make_api_version(0, 0, 1, 0))
        .device_type(vk::PhysicalDeviceType::CPU)
        .limits(limits)
        .device_name(c"Softvideo (CPU)")
        .unwrap();
    unsafe { out.write(props) };
}

pub unsafe extern "system" fn properties2(
    pd: vk::PhysicalDevice,
    out: *mut vk::PhysicalDeviceProperties2,
) {
    let driver = vk::PhysicalDeviceDriverProperties::default()
        .driver_name(c"softvideo")
        .unwrap()
        .driver_info(encode::driver_info())
        .unwrap();
    unsafe {
        properties(pd, &raw mut (*out).properties);
        let chain = (*out).p_next;
        let alignment = (*out).properties.limits.min_texel_buffer_offset_alignment;
        let ids = vk::PhysicalDeviceIDProperties::default()
            .device_uuid(*b"softvideo-cpu-01")
            .driver_uuid(*b"softvideo-0.1.0\0");
        fill(chain, ids);
        // Clear unsupported feature limits in the individual core property structures
        fill(chain, vk::PhysicalDeviceMultiviewProperties::default());
        fill(chain, vk::PhysicalDevicePointClippingProperties::default());
        fill(
            chain,
            vk::PhysicalDeviceProtectedMemoryProperties::default(),
        );
        fill(chain, vk::PhysicalDeviceSubgroupProperties::default());
        fill(chain, vk::PhysicalDeviceFloatControlsProperties::default());
        fill(
            chain,
            vk::PhysicalDeviceDescriptorIndexingProperties::default(),
        );
        fill(
            chain,
            vk::PhysicalDeviceDepthStencilResolveProperties::default(),
        );
        fill(
            chain,
            vk::PhysicalDeviceSamplerFilterMinmaxProperties::default(),
        );
        fill(
            chain,
            vk::PhysicalDeviceInlineUniformBlockProperties::default(),
        );
        fill(
            chain,
            vk::PhysicalDeviceSubgroupSizeControlProperties::default(),
        );
        fill(
            chain,
            vk::PhysicalDeviceTexelBufferAlignmentProperties::default()
                .storage_texel_buffer_offset_alignment_bytes(alignment)
                .uniform_texel_buffer_offset_alignment_bytes(alignment),
        );
        fill(
            chain,
            vk::PhysicalDeviceShaderIntegerDotProductProperties::default(),
        );
        fill(
            chain,
            vk::PhysicalDeviceMaintenance3Properties::default()
                .max_memory_allocation_size(HEAP_SIZE),
        );
        fill(
            chain,
            vk::PhysicalDeviceVulkan11Properties::default()
                .device_uuid(ids.device_uuid)
                .driver_uuid(ids.driver_uuid)
                .max_memory_allocation_size(HEAP_SIZE),
        );
        fill(chain, driver);
        fill(
            chain,
            vk::PhysicalDeviceTimelineSemaphoreProperties::default()
                .max_timeline_semaphore_value_difference(u64::MAX),
        );
        fill(
            chain,
            vk::PhysicalDeviceVulkan13Properties::default()
                .storage_texel_buffer_offset_alignment_bytes(alignment)
                .uniform_texel_buffer_offset_alignment_bytes(alignment)
                .max_buffer_size(HEAP_SIZE),
        );
        fill(
            chain,
            vk::PhysicalDeviceMaintenance4Properties::default().max_buffer_size(HEAP_SIZE),
        );
        fill(
            chain,
            vk::PhysicalDeviceVulkan12Properties {
                driver_name: driver.driver_name,
                driver_info: driver.driver_info,
                max_timeline_semaphore_value_difference: u64::MAX,
                ..Default::default()
            },
        );
    }
}

pub(crate) const HEAP_SIZE: u64 = 1 << 32;

pub unsafe extern "system" fn memory(
    _: vk::PhysicalDevice,
    out: *mut vk::PhysicalDeviceMemoryProperties,
) {
    use vk::MemoryPropertyFlags as F;
    let mut m = vk::PhysicalDeviceMemoryProperties {
        memory_type_count: 1,
        memory_heap_count: 1,
        ..Default::default()
    };
    m.memory_heaps[0] = vk::MemoryHeap {
        size: HEAP_SIZE,
        flags: vk::MemoryHeapFlags::DEVICE_LOCAL,
    };
    m.memory_types[0].property_flags =
        F::DEVICE_LOCAL | F::HOST_VISIBLE | F::HOST_COHERENT | F::HOST_CACHED;
    unsafe { out.write(m) };
}

pub unsafe extern "system" fn memory2(
    pd: vk::PhysicalDevice,
    out: *mut vk::PhysicalDeviceMemoryProperties2,
) {
    unsafe { memory(pd, &raw mut (*out).memory_properties) };
}

pub unsafe extern "system" fn format(
    _: vk::PhysicalDevice,
    fmt: vk::Format,
    out: *mut vk::FormatProperties,
) {
    use vk::FormatFeatureFlags as F;
    let mut props = vk::FormatProperties::default();
    if let Some(layout) = Layout::from_format(fmt) {
        props.optimal_tiling_features = F::TRANSFER_SRC
            | F::TRANSFER_DST
            | F::VIDEO_DECODE_OUTPUT_KHR
            | F::VIDEO_DECODE_DPB_KHR;
        if layout == Layout::Nv12 && encode::available() {
            props.optimal_tiling_features |= F::VIDEO_ENCODE_INPUT_KHR | F::VIDEO_ENCODE_DPB_KHR;
        }
    }
    unsafe { out.write(props) };
}

pub unsafe extern "system" fn format2(
    pd: vk::PhysicalDevice,
    fmt: vk::Format,
    out: *mut vk::FormatProperties2,
) {
    unsafe {
        format(pd, fmt, &raw mut (*out).format_properties);
        let flags = (*out).format_properties.optimal_tiling_features;
        fill(
            (*out).p_next,
            vk::FormatProperties3::default()
                .optimal_tiling_features(vk::FormatFeatureFlags2::from_raw(flags.as_raw().into())),
        );
    }
}

pub unsafe extern "system" fn image_format(
    _: vk::PhysicalDevice,
    fmt: vk::Format,
    ty: vk::ImageType,
    tiling: vk::ImageTiling,
    usage: vk::ImageUsageFlags,
    flags: vk::ImageCreateFlags,
    out: *mut vk::ImageFormatProperties,
) -> vk::Result {
    if ty != vk::ImageType::TYPE_2D
        || tiling != vk::ImageTiling::OPTIMAL
        || !profile::supports_flags(flags)
        || !Layout::from_format(fmt).is_some_and(|layout| layout.usage().contains(usage))
    {
        unsafe { out.write(Default::default()) };
        return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
    }
    let extent = vk::Extent3D {
        width: profile::MAX_SIDE,
        height: profile::MAX_SIDE,
        depth: 1,
    };
    let props = vk::ImageFormatProperties::default()
        .max_extent(extent)
        .max_mip_levels(1)
        .max_array_layers(profile::MAX_LAYERS)
        .sample_counts(vk::SampleCountFlags::TYPE_1)
        .max_resource_size(HEAP_SIZE);
    unsafe { out.write(props) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn image_format2(
    pd: vk::PhysicalDevice,
    info: *const vk::PhysicalDeviceImageFormatInfo2,
    out: *mut vk::ImageFormatProperties2,
) -> vk::Result {
    let i = unsafe { &*info };
    unsafe { (*out).image_format_properties = Default::default() };
    if let Some(external) =
        unsafe { crate::abi::find::<vk::PhysicalDeviceExternalImageFormatInfo>(i.p_next) }
        && external.handle_type.as_raw() != 0
    {
        return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
    }
    match unsafe { Profile::picture_layout(i.p_next) } {
        Ok(Some(layout)) if i.format != layout.format() => {
            return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
        }
        Ok(Some(layout)) if !layout.usage().contains(i.usage) => {
            return vk::Result::ERROR_IMAGE_USAGE_NOT_SUPPORTED_KHR;
        }
        Err(error) => return error,
        _ => (),
    }
    unsafe {
        image_format(
            pd,
            i.format,
            i.ty,
            i.tiling,
            i.usage,
            i.flags,
            &raw mut (*out).image_format_properties,
        )
    }
}

pub unsafe extern "system" fn sparse_formats(
    _: vk::PhysicalDevice,
    _: vk::Format,
    _: vk::ImageType,
    _: vk::SampleCountFlagBits,
    _: vk::ImageUsageFlags,
    _: vk::ImageTiling,
    count: *mut u32,
    _: *mut vk::SparseImageFormatProperties,
) {
    unsafe { count.write(0) };
}

pub fn extension((name, version): (&CStr, u32)) -> vk::ExtensionProperties {
    vk::ExtensionProperties::default()
        .spec_version(version)
        .extension_name(name)
        .unwrap()
}

const EXTENSIONS: &[(&CStr, u32)] = &[
    (ext::private_data::NAME, ext::private_data::SPEC_VERSION),
    (
        ext::host_query_reset::NAME,
        ext::host_query_reset::SPEC_VERSION,
    ),
    (khr::maintenance4::NAME, khr::maintenance4::SPEC_VERSION),
    (
        khr::synchronization2::NAME,
        khr::synchronization2::SPEC_VERSION,
    ),
    (
        khr::timeline_semaphore::NAME,
        khr::timeline_semaphore::SPEC_VERSION,
    ),
    (khr::video_queue::NAME, khr::video_queue::SPEC_VERSION),
    (
        khr::video_maintenance1::NAME,
        khr::video_maintenance1::SPEC_VERSION,
    ),
    (
        khr::video_decode_queue::NAME,
        khr::video_decode_queue::SPEC_VERSION,
    ),
    (
        khr::video_decode_h264::NAME,
        khr::video_decode_h264::SPEC_VERSION,
    ),
    (
        khr::video_decode_vp9::NAME,
        khr::video_decode_vp9::SPEC_VERSION,
    ),
];
const ENCODE_EXTENSIONS: &[(&CStr, u32)] = &[
    (
        khr::video_encode_queue::NAME,
        khr::video_encode_queue::SPEC_VERSION,
    ),
    (
        khr::video_encode_h264::NAME,
        khr::video_encode_h264::SPEC_VERSION,
    ),
];

fn device_extensions() -> impl Iterator<Item = (&'static CStr, u32)> {
    let encode = if encode::available() {
        ENCODE_EXTENSIONS
    } else {
        &[]
    };
    EXTENSIONS.iter().chain(encode).copied()
}

pub(crate) fn available(extension: &CStr) -> bool {
    device_extensions().any(|(name, _)| extension == name)
}

pub unsafe extern "system" fn extensions(
    _: vk::PhysicalDevice,
    _: *const std::ffi::c_char,
    count: *mut u32,
    out: *mut vk::ExtensionProperties,
) -> vk::Result {
    let values = device_extensions().map(extension).collect::<Vec<_>>();
    unsafe { enumerate(count, out, &values) }
}

pub unsafe extern "system" fn create_device(
    _: vk::PhysicalDevice,
    info: *const vk::DeviceCreateInfo,
    _: Allocator,
    out: *mut vk::Device,
) -> vk::Result {
    let info = unsafe { &*info };
    let mut extensions = Vec::new();
    for &p in unsafe {
        array(
            info.pp_enabled_extension_names,
            info.enabled_extension_count,
        )
    } {
        let name = unsafe { CStr::from_ptr(p) };
        let Some((extension, _)) = device_extensions().find(|&(n, _)| n == name) else {
            return vk::Result::ERROR_EXTENSION_NOT_PRESENT;
        };
        extensions.push(extension);
    }
    if !unsafe { features::supported(info) } {
        return vk::Result::ERROR_FEATURE_NOT_PRESENT;
    }
    for q in unsafe { array(info.p_queue_create_infos, info.queue_create_info_count) } {
        if q.queue_count != 1 || q.queue_family_index >= families::count() {
            return vk::Result::ERROR_INITIALIZATION_FAILED;
        }
    }
    let wake = Arc::new(Wake::new(MAX_FAMILIES));
    let queues = std::array::from_fn(|index| {
        Dispatch::new(Queue {
            index,
            wake: wake.clone(),
        })
    });
    let device = Dispatch::new(Device {
        wake,
        queues,
        extensions,
        private: private::Store::default(),
    });
    unsafe { out.write(vk::Device::allocate(device)) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy_device(device: vk::Device, _: Allocator) {
    unsafe { device.destroy() };
}

pub unsafe extern "system" fn queue(device: vk::Device, family: u32, _: u32, out: *mut vk::Queue) {
    let q = &unsafe { device.get() }.data.queues[family as usize];
    unsafe { out.write(vk::Queue::from_raw(std::ptr::from_ref(q) as u64)) };
}

pub unsafe extern "system" fn queue2(
    device: vk::Device,
    info: *const vk::DeviceQueueInfo2,
    out: *mut vk::Queue,
) {
    unsafe { queue(device, (*info).queue_family_index, (*info).queue_index, out) };
}

pub unsafe extern "system" fn device_wait(device: vk::Device) -> vk::Result {
    unsafe { device.get() }.data.wake.idle(IdleScope::Device)
}
pub unsafe extern "system" fn queue_wait(queue: vk::Queue) -> vk::Result {
    let q = &unsafe { queue.get() }.data;
    q.wake.idle(IdleScope::Queue(q.index))
}
