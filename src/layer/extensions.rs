use super::{Backend, Software, instance};
use crate::{
    abi::{enumerate, extension, fill},
    profile::{self, Profile},
};
use lye::{khr, vk};
use std::ffi::{CStr, c_char};
use vk::VideoCodecOperationFlagsKHR as Ops;

const DECODE: Ops = Ops::from_raw(Ops::DECODE_H264.as_raw() | Ops::DECODE_VP9.as_raw());

/// Each with the codecs that need it
const VIDEO_EXTENSIONS: &[(&CStr, u32, Ops)] = &[
    (
        khr::video_queue::NAME,
        khr::video_queue::SPEC_VERSION,
        Ops::from_raw(u32::MAX),
    ),
    (
        khr::video_decode_queue::NAME,
        khr::video_decode_queue::SPEC_VERSION,
        DECODE,
    ),
    (
        khr::video_decode_h264::NAME,
        khr::video_decode_h264::SPEC_VERSION,
        Ops::DECODE_H264,
    ),
    (
        khr::video_decode_vp9::NAME,
        khr::video_decode_vp9::SPEC_VERSION,
        Ops::DECODE_VP9,
    ),
    (
        khr::video_encode_queue::NAME,
        khr::video_encode_queue::SPEC_VERSION,
        Ops::ENCODE_H264,
    ),
    (
        khr::video_encode_h264::NAME,
        khr::video_encode_h264::SPEC_VERSION,
        Ops::ENCODE_H264,
    ),
];
const MAINTENANCE1: (&CStr, u32) = (
    khr::video_maintenance1::NAME,
    khr::video_maintenance1::SPEC_VERSION,
);

fn needed_by(codecs: Ops) -> impl Iterator<Item = (&'static CStr, u32)> {
    VIDEO_EXTENSIONS
        .iter()
        .filter(move |(.., ops)| ops.intersects(codecs))
        .map(|&(name, version, _)| (name, version))
}

pub(crate) fn video_extensions() -> impl Iterator<Item = (&'static CStr, u32)> {
    needed_by(profile::operations()).chain([MAINTENANCE1])
}

impl Software {
    /// Maintenance 1 is about the driver's sessions too; where it has any, it's the driver's to offer
    pub(super) fn extensions(&self) -> impl Iterator<Item = (&'static CStr, u32)> {
        needed_by(self.codecs).chain((!self.driver_has_codecs()).then_some(MAINTENANCE1))
    }
}

pub(super) fn contains(list: &[vk::ExtensionProperties], name: &CStr) -> bool {
    list.iter()
        .any(|e| e.extension_name_as_c_str().is_ok_and(|n| n == name))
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
    let Backend::Software(software) = i.backend(pd) else {
        return unsafe {
            (i.next.fp_v1_0().enumerate_device_extension_properties)(pd, layer, count, out)
        };
    };
    let mut list = if layer.is_null() {
        match unsafe { i.next.enumerate_device_extension_properties(pd, None) } {
            Ok(list) => list,
            Err(e) => return e,
        }
    } else {
        Vec::new()
    };
    let ours: Vec<_> = software
        .extensions()
        .filter(|(name, _)| !contains(&list, name))
        .map(extension)
        .collect();
    list.extend(ours);
    unsafe { enumerate(count, out, &list) }
}

pub(super) unsafe extern "system" fn features(
    pd: vk::PhysicalDevice,
    out: *mut vk::PhysicalDeviceFeatures2,
) {
    let i = instance(pd);
    unsafe { (i.next.fp_v1_1().get_physical_device_features2)(pd, out) };
    let Backend::Software(software) = i.backend(pd) else {
        return;
    };
    let offers = |name: &CStr| software.extensions().any(|(n, _)| n == name);
    if offers(khr::video_maintenance1::NAME) {
        let feature =
            vk::PhysicalDeviceVideoMaintenance1FeaturesKHR::default().video_maintenance1(true);
        unsafe { fill((*out).p_next, feature) };
    }
    if offers(khr::video_decode_vp9::NAME) {
        let feature = vk::PhysicalDeviceVideoDecodeVP9FeaturesKHR::default().video_decode_vp9(true);
        unsafe { fill((*out).p_next, feature) };
    }
}

pub(super) unsafe extern "system" fn video_capabilities(
    pd: vk::PhysicalDevice,
    info: *const vk::VideoProfileInfoKHR,
    out: *mut vk::VideoCapabilitiesKHR,
) -> vk::Result {
    let i = instance(pd);
    let codec = Ops::from_raw(unsafe { (*info).video_codec_operation }.as_raw());
    match i.backend(pd) {
        Backend::Software(software) if software.codecs.contains(codec) => unsafe {
            profile::capabilities(&*info, out)
        },
        Backend::Software(software) if !software.driver_has_codecs() => {
            vk::Result::ERROR_VIDEO_PROFILE_OPERATION_NOT_SUPPORTED_KHR
        }
        _ => unsafe { (i.video.get_physical_device_video_capabilities)(pd, info, out) },
    }
}

pub(super) unsafe extern "system" fn encode_quality(
    pd: vk::PhysicalDevice,
    info: *const vk::PhysicalDeviceVideoEncodeQualityLevelInfoKHR,
    out: *mut vk::VideoEncodeQualityLevelPropertiesKHR,
) -> vk::Result {
    let i = instance(pd);
    let profile = unsafe { &*(*info).p_video_profile };
    let codec = Ops::from_raw(profile.video_codec_operation.as_raw());
    match i.backend(pd) {
        Backend::Software(software) if software.codecs.contains(codec) => {
            match unsafe { Profile::read(profile) } {
                Ok(profile) => unsafe { profile::quality(profile, &*info, out) },
                Err(e) => e,
            }
        }
        Backend::Software(software) if !software.driver_has_codecs() => {
            vk::Result::ERROR_VIDEO_PROFILE_OPERATION_NOT_SUPPORTED_KHR
        }
        _ => unsafe {
            (i.encode
                .get_physical_device_video_encode_quality_level_properties)(
                pd, info, out
            )
        },
    }
}
