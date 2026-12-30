//! Our pictures are linear images the CPU can write; the driver's stay as the app asks for them

use super::{Backend, Instance, Software, instance};
use crate::{
    abi::{Chain, array, find},
    profile::{self, Layout, Profile},
};
use lye::{TaggedStructure, VkResult, vk};
use std::ffi::c_void;
use vk::{ImageUsageFlags as U, VideoCodecOperationFlagsKHR as Ops};

const DECODE: U = U::from_raw(U::VIDEO_DECODE_DST_KHR.as_raw() | U::VIDEO_DECODE_DPB_KHR.as_raw());
const ENCODE: U = U::from_raw(U::VIDEO_ENCODE_SRC_KHR.as_raw() | U::VIDEO_ENCODE_DPB_KHR.as_raw());

/// Says nothing to a driver without our codecs
pub(super) const PROFILES: &[vk::StructureType] = &[vk::StructureType::VIDEO_PROFILE_LIST_INFO_KHR];

/// Every video usage, also of codecs that are only the driver's
pub(super) fn video_usage() -> U {
    DECODE | U::VIDEO_DECODE_SRC_KHR | U::VIDEO_ENCODE_DST_KHR | ENCODE
}

/// Whose codecs a picture or a buffer is for
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ResourceOwner {
    Ours,
    Driver,
}

impl Software {
    pub(crate) fn owns(&self, profile: &vk::VideoProfileInfoKHR) -> bool {
        self.codecs
            .contains(Ops::from_raw(profile.video_codec_operation.as_raw()))
    }

    pub(crate) fn driver_has_codecs(&self) -> bool {
        !self.driver.is_empty()
    }

    /// Goes by the profiles in the chain; one without any is the driver's where it has codecs
    pub(super) unsafe fn owner(&self, next: *const c_void) -> VkResult<ResourceOwner> {
        let profiles = unsafe { find::<vk::VideoProfileListInfoKHR>(next) }
            .map_or(&[][..], |list| unsafe {
                array(list.p_profiles, list.profile_count)
            });
        let ours = profiles.iter().filter(|p| self.owns(p)).count();
        if ours == profiles.len() && (ours > 0 || !self.driver_has_codecs()) {
            Ok(ResourceOwner::Ours)
        } else if ours == 0 && self.driver_has_codecs() {
            Ok(ResourceOwner::Driver)
        } else {
            // No picture can be both linear and laid out for the driver's codec
            Err(vk::Result::ERROR_VIDEO_PROFILE_OPERATION_NOT_SUPPORTED_KHR)
        }
    }

    fn usage(&self, layout: Layout) -> U {
        let mut usage = layout.usage();
        if !self.codecs.intersects(Ops::DECODE_H264 | Ops::DECODE_VP9) {
            usage &= !DECODE;
        }
        if !self.codecs.intersects(Ops::ENCODE_H264) {
            usage &= !ENCODE;
        }
        usage
    }
}

/// What the driver is asked in place of a video image
#[derive(Clone, Copy)]
pub(super) struct Request {
    pub format: vk::Format,
    pub ty: vk::ImageType,
    pub tiling: vk::ImageTiling,
    pub usage: U,
    pub flags: vk::ImageCreateFlags,
}

pub(super) enum Translated {
    /// Not a video image, or one for the driver's codecs
    Driver,
    Ours(Request, Layout),
}

impl Request {
    /// SAFETY: a valid chain
    pub(super) unsafe fn translate(
        self,
        software: &Software,
        next: *const c_void,
    ) -> VkResult<Translated> {
        let video = video_usage();
        if !self.usage.intersects(video)
            || unsafe { software.owner(next) }
                .map_err(|_| vk::Result::ERROR_FORMAT_NOT_SUPPORTED)?
                == ResourceOwner::Driver
        {
            return Ok(Translated::Driver);
        }
        let layout =
            Layout::from_format(self.format).ok_or(vk::Result::ERROR_FORMAT_NOT_SUPPORTED)?;
        if unsafe { Profile::picture_layout(next)? }.is_some_and(|wanted| wanted != layout)
            || self.ty != vk::ImageType::TYPE_2D
            || self.tiling != vk::ImageTiling::OPTIMAL
            || !profile::supports_flags(self.flags)
        {
            return Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
        }
        if !software.usage(layout).contains(self.usage)
            || (self.usage.contains(U::STORAGE)
                && !self.flags.contains(
                    vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE,
                ))
        {
            return Err(vk::Result::ERROR_IMAGE_USAGE_NOT_SUPPORTED_KHR);
        }
        let native = Self {
            tiling: vk::ImageTiling::LINEAR,
            // Views need one of the usages for shaders; ours are for transfers instead
            usage: self.usage & !video | U::SAMPLED | U::TRANSFER_SRC,
            flags: self.flags & !vk::ImageCreateFlags::VIDEO_PROFILE_INDEPENDENT_KHR,
            ..self
        };
        Ok(Translated::Ours(native, layout))
    }
}

const REACHABLE: U =
    U::from_raw(U::SAMPLED.as_raw() | U::TRANSFER_SRC.as_raw() | U::TRANSFER_DST.as_raw());

/// Whether the driver takes pictures the CPU writes, and lets shaders and copies read them
pub(super) unsafe fn reachable(next: &lye::Instance, pd: vk::PhysicalDevice) -> bool {
    unsafe { takes(next, pd, Layout::Nv12, REACHABLE) }
}

unsafe fn takes(next: &lye::Instance, pd: vk::PhysicalDevice, layout: Layout, usage: U) -> bool {
    unsafe {
        next.get_physical_device_image_format_properties(
            pd,
            layout.format(),
            vk::ImageType::TYPE_2D,
            vk::ImageTiling::LINEAR,
            usage,
            profile::image_flags(),
        )
    }
    .is_ok()
}

fn features(software: &Software, format: vk::Format) -> vk::FormatFeatureFlags {
    use vk::FormatFeatureFlags as F;
    let Some(layout) = Layout::from_format(format) else {
        return F::empty();
    };
    let usage = software.usage(layout);
    let mut flags = F::empty();
    if usage.intersects(DECODE) {
        flags |= F::VIDEO_DECODE_OUTPUT_KHR | F::VIDEO_DECODE_DPB_KHR;
    }
    if usage.intersects(ENCODE) {
        flags |= F::VIDEO_ENCODE_INPUT_KHR | F::VIDEO_ENCODE_DPB_KHR;
    }
    flags
}

impl Instance {
    fn extra_features(&self, pd: vk::PhysicalDevice, format: vk::Format) -> vk::FormatFeatureFlags {
        match self.backend(pd) {
            Backend::Software(software) => features(&software, format),
            Backend::Native => vk::FormatFeatureFlags::empty(),
        }
    }
}

pub(super) unsafe extern "system" fn format(
    pd: vk::PhysicalDevice,
    fmt: vk::Format,
    out: *mut vk::FormatProperties,
) {
    let i = instance(pd);
    unsafe { (i.next.fp_v1_0().get_physical_device_format_properties)(pd, fmt, out) };
    unsafe { (*out).optimal_tiling_features |= i.extra_features(pd, fmt) }
}

pub(super) unsafe extern "system" fn format2(
    pd: vk::PhysicalDevice,
    fmt: vk::Format,
    out: *mut vk::FormatProperties2,
) {
    let i = instance(pd);
    unsafe { (i.next.fp_v1_1().get_physical_device_format_properties2)(pd, fmt, out) };
    let extra = i.extra_features(pd, fmt);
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
    format: vk::Format,
    ty: vk::ImageType,
    tiling: vk::ImageTiling,
    usage: U,
    flags: vk::ImageCreateFlags,
    out: *mut vk::ImageFormatProperties,
) -> vk::Result {
    let i = instance(pd);
    let mut request = Request {
        format,
        ty,
        tiling,
        usage,
        flags,
    };
    if let Backend::Software(software) = i.backend(pd) {
        match unsafe { request.translate(&software, std::ptr::null()) } {
            Ok(Translated::Ours(native, _)) => request = native,
            Ok(Translated::Driver) => {}
            Err(e) => {
                unsafe { out.write(Default::default()) };
                return e;
            }
        }
    }
    unsafe {
        (i.next.fp_v1_0().get_physical_device_image_format_properties)(
            pd,
            request.format,
            request.ty,
            request.tiling,
            request.usage,
            request.flags,
            out,
        )
    }
}

pub(super) unsafe extern "system" fn image_format2(
    pd: vk::PhysicalDevice,
    info: *const vk::PhysicalDeviceImageFormatInfo2,
    out: *mut vk::ImageFormatProperties2,
) -> vk::Result {
    let i = instance(pd);
    let get = i
        .next
        .fp_v1_1()
        .get_physical_device_image_format_properties2;
    let Backend::Software(software) = i.backend(pd) else {
        return unsafe { get(pd, info, out) };
    };
    let mut native = unsafe { *info };
    let request = Request {
        format: native.format,
        ty: native.ty,
        tiling: native.tiling,
        usage: native.usage,
        flags: native.flags,
    };
    let request = match unsafe { request.translate(&software, native.p_next) } {
        Ok(Translated::Ours(request, _)) => request,
        Ok(Translated::Driver) => return unsafe { get(pd, info, out) },
        Err(e) => {
            unsafe { (*out).image_format_properties = Default::default() };
            return e;
        }
    };
    let chain = unsafe { Chain::without(native.p_next, PROFILES) };
    native.p_next = chain.head;
    (native.tiling, native.usage, native.flags) = (request.tiling, request.usage, request.flags);
    let result = unsafe { get(pd, &native, out) };
    if result == vk::Result::SUCCESS {
        unsafe { (*out).image_format_properties.max_mip_levels = 1 };
    }
    result
}

pub(super) unsafe extern "system" fn video_formats(
    pd: vk::PhysicalDevice,
    info: *const vk::PhysicalDeviceVideoFormatInfoKHR,
    count: *mut u32,
    out: *mut vk::VideoFormatPropertiesKHR,
) -> vk::Result {
    let i = instance(pd);
    let next = i.video.get_physical_device_video_format_properties;
    let Backend::Software(software) = i.backend(pd) else {
        return unsafe { next(pd, info, count, out) };
    };
    let info = unsafe { &*info };
    match unsafe { software.owner(info.p_next) } {
        Ok(ResourceOwner::Ours) => {}
        Ok(ResourceOwner::Driver) => return unsafe { next(pd, info, count, out) },
        Err(e) => return e,
    }
    let layout = match unsafe { Profile::picture_layout(info.p_next) } {
        Ok(Some(layout)) => layout,
        Ok(None) => Layout::Nv12,
        Err(error) => return error,
    };
    if !unsafe { takes(&i.next, pd, layout, REACHABLE) } {
        return vk::Result::ERROR_VIDEO_PROFILE_FORMAT_NOT_SUPPORTED_KHR;
    }
    let mut usage = software.usage(layout);
    if usage.contains(U::STORAGE) && !unsafe { takes(&i.next, pd, layout, usage & !video_usage()) }
    {
        usage &= !U::STORAGE;
    }
    if !usage.contains(info.image_usage) {
        return vk::Result::ERROR_IMAGE_USAGE_NOT_SUPPORTED_KHR;
    }
    unsafe {
        if !out.is_null() {
            if *count == 0 {
                return vk::Result::INCOMPLETE;
            }
            out.write(
                vk::VideoFormatPropertiesKHR {
                    p_next: (*out).p_next,
                    ..Default::default()
                }
                .format(layout.format())
                .image_create_flags(profile::image_flags())
                .image_type(vk::ImageType::TYPE_2D)
                .image_tiling(vk::ImageTiling::OPTIMAL)
                .image_usage_flags(usage),
            );
        }
        count.write(1);
    }
    vk::Result::SUCCESS
}
