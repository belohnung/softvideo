use super::instance;
use crate::{
    abi::{enumerate, extension, fill},
    encode,
};
use lye::{khr, vk};
use std::ffi::{CStr, c_char};

const VIDEO_EXTENSIONS: &[(&CStr, u32)] = &[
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

pub(crate) fn video_extensions() -> impl Iterator<Item = (&'static CStr, u32)> {
    let encode = if encode::available() {
        ENCODE_EXTENSIONS
    } else {
        &[]
    };
    VIDEO_EXTENSIONS.iter().chain(encode).copied()
}

pub(super) unsafe extern "system" fn enumerate_device(
    pd: vk::PhysicalDevice,
    layer: *const c_char,
    count: *mut u32,
    out: *mut vk::ExtensionProperties,
) -> vk::Result {
    let i = instance(pd);
    if !layer.is_null() && unsafe { CStr::from_ptr(layer) } != c"VK_LAYER_SOFTVIDEO_video" {
        return unsafe {
            (i.next.fp_v1_0().enumerate_device_extension_properties)(pd, layer, count, out)
        };
    }
    let mut list = if layer.is_null() {
        match unsafe { i.next.enumerate_device_extension_properties(pd, None) } {
            Ok(list) => list,
            Err(e) => return e,
        }
    } else {
        Vec::new()
    };
    list.extend(video_extensions().map(extension));
    unsafe { enumerate(count, out, &list) }
}

pub(super) unsafe extern "system" fn features(
    pd: vk::PhysicalDevice,
    out: *mut vk::PhysicalDeviceFeatures2,
) {
    let i = instance(pd);
    unsafe { (i.next.fp_v1_1().get_physical_device_features2)(pd, out) };
    unsafe {
        fill(
            (*out).p_next,
            vk::PhysicalDeviceVideoMaintenance1FeaturesKHR::default().video_maintenance1(true),
        );
        fill(
            (*out).p_next,
            vk::PhysicalDeviceVideoDecodeVP9FeaturesKHR::default().video_decode_vp9(true),
        );
    }
}
