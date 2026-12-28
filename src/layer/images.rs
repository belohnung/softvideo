//! Keep Mesa's format features and check video images against the linear backing format

use super::instance;
use crate::profile::{self, Layout, Profile};
use lye::{TaggedStructure, VkResult, vk};
use vk::ImageUsageFlags as U;

pub(super) fn video_usage() -> U {
    U::VIDEO_DECODE_DST_KHR
        | U::VIDEO_DECODE_DPB_KHR
        | U::VIDEO_ENCODE_SRC_KHR
        | U::VIDEO_ENCODE_DPB_KHR
}

pub(super) unsafe fn check_profile(
    format: vk::Format,
    next: *const std::ffi::c_void,
) -> VkResult<()> {
    if let Some(layout) = unsafe { Profile::picture_layout(next)? }
        && format != layout.format()
    {
        return Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
    }
    Ok(())
}

pub(super) fn translate(
    format: vk::Format,
    ty: vk::ImageType,
    tiling: vk::ImageTiling,
    requested: U,
    flags: vk::ImageCreateFlags,
) -> VkResult<(vk::ImageTiling, U, vk::ImageCreateFlags)> {
    let video = video_usage();
    if !requested.intersects(video) {
        return Ok((tiling, requested, flags));
    }
    let layout = Layout::from_format(format).ok_or(vk::Result::ERROR_FORMAT_NOT_SUPPORTED)?;
    if ty != vk::ImageType::TYPE_2D
        || tiling != vk::ImageTiling::OPTIMAL
        || !profile::supports_flags(flags)
    {
        return Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
    }
    if !layout.usage().contains(requested)
        || (requested.contains(U::STORAGE)
            && !flags.contains(
                vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE,
            ))
    {
        return Err(vk::Result::ERROR_IMAGE_USAGE_NOT_SUPPORTED_KHR);
    }
    Ok((
        vk::ImageTiling::LINEAR,
        requested & !video | U::SAMPLED,
        flags & !vk::ImageCreateFlags::VIDEO_PROFILE_INDEPENDENT_KHR,
    ))
}

fn features(format: vk::Format) -> vk::FormatFeatureFlags {
    use vk::FormatFeatureFlags as F;
    let Some(layout) = Layout::from_format(format) else {
        return F::empty();
    };
    let mut flags = F::VIDEO_DECODE_OUTPUT_KHR | F::VIDEO_DECODE_DPB_KHR;
    if layout.usage().contains(U::VIDEO_ENCODE_SRC_KHR) {
        flags |= F::VIDEO_ENCODE_INPUT_KHR | F::VIDEO_ENCODE_DPB_KHR;
    }
    flags
}

pub(super) unsafe extern "system" fn format(
    pd: vk::PhysicalDevice,
    fmt: vk::Format,
    out: *mut vk::FormatProperties,
) {
    let i = instance(pd);
    unsafe { (i.next.fp_v1_0().get_physical_device_format_properties)(pd, fmt, out) };
    unsafe { (*out).optimal_tiling_features |= features(fmt) }
}

pub(super) unsafe extern "system" fn format2(
    pd: vk::PhysicalDevice,
    fmt: vk::Format,
    out: *mut vk::FormatProperties2,
) {
    let i = instance(pd);
    unsafe { (i.next.fp_v1_1().get_physical_device_format_properties2)(pd, fmt, out) };
    let extra = features(fmt);
    unsafe {
        (*out).format_properties.optimal_tiling_features |= extra;
        let mut p = (*out).p_next.cast::<vk::BaseOutStructure>();
        while !p.is_null() {
            if (*p).s_type == vk::FormatProperties3::STRUCTURE_TYPE {
                (*p.cast::<vk::FormatProperties3>()).optimal_tiling_features |=
                    vk::FormatFeatureFlags2::from_raw(extra.as_raw().into());
            }
            p = (*p).p_next;
        }
    }
}

pub(super) unsafe extern "system" fn image_format(
    pd: vk::PhysicalDevice,
    fmt: vk::Format,
    ty: vk::ImageType,
    tiling: vk::ImageTiling,
    usage: U,
    flags: vk::ImageCreateFlags,
    out: *mut vk::ImageFormatProperties,
) -> vk::Result {
    let i = instance(pd);
    let (tiling, usage, flags) = match translate(fmt, ty, tiling, usage, flags) {
        Ok(props) => props,
        Err(e) => {
            unsafe { out.write(Default::default()) };
            return e;
        }
    };
    unsafe {
        (i.next.fp_v1_0().get_physical_device_image_format_properties)(
            pd, fmt, ty, tiling, usage, flags, out,
        )
    }
}

pub(super) unsafe extern "system" fn image_format2(
    pd: vk::PhysicalDevice,
    info: *const vk::PhysicalDeviceImageFormatInfo2,
    out: *mut vk::ImageFormatProperties2,
) -> vk::Result {
    let i = instance(pd);
    let mut request = unsafe { *info };
    unsafe { (*out).image_format_properties = Default::default() };
    if let Err(e) = unsafe { check_profile(request.format, request.p_next) } {
        return e;
    }
    (request.tiling, request.usage, request.flags) = match translate(
        request.format,
        request.ty,
        request.tiling,
        request.usage,
        request.flags,
    ) {
        Ok(props) => props,
        Err(e) => return e,
    };
    let result = unsafe {
        (i.next
            .fp_v1_1()
            .get_physical_device_image_format_properties2)(pd, &request, out)
    };
    if result == vk::Result::SUCCESS && unsafe { (*info).usage }.intersects(video_usage()) {
        unsafe {
            (*out).image_format_properties.max_mip_levels = 1;
        }
    }
    result
}
