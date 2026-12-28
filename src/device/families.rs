//! Queue discovery and session routing share a single, process-wide layout

use crate::{abi::fill, encode};
use lye::vk::{self, QueueFlags as Q, VideoCodecOperationFlagsKHR as Ops};
use std::sync::LazyLock;

#[derive(Clone, Copy)]
enum Family {
    Transfer,
    Decode,
    Encode,
    CompatGeneral,
    CompatCompute,
}

impl Family {
    fn flags(self) -> Q {
        let extra = match self {
            Self::Transfer => Q::empty(),
            Self::Decode => Q::VIDEO_DECODE_KHR,
            Self::Encode => Q::VIDEO_ENCODE_KHR,
            Self::CompatGeneral => Q::GRAPHICS | Q::COMPUTE,
            Self::CompatCompute => Q::COMPUTE,
        };
        Q::TRANSFER | extra
    }

    fn operations(self) -> Ops {
        match self {
            Self::Decode => Ops::DECODE_H264 | Ops::DECODE_VP9,
            Self::Encode => Ops::ENCODE_H264,
            _ => Ops::NONE,
        }
    }

    fn properties(self) -> vk::QueueFamilyProperties {
        vk::QueueFamilyProperties::default()
            .queue_count(1)
            .timestamp_valid_bits(64)
            .queue_flags(self.flags())
            .min_image_transfer_granularity(vk::Extent3D {
                width: 1,
                height: 1,
                depth: 1,
            })
    }
}

use Family::*;
const VIDEO: &[Family] = &[Transfer, Decode, Encode];
const COMPAT: &[Family] = &[CompatGeneral, CompatCompute, Decode, Encode];
pub(super) const MAX_FAMILIES: usize = COMPAT.len();

static FAMILIES: LazyLock<&[Family]> = LazyLock::new(|| {
    let families = match std::env::var("SOFTVIDEO_QUEUES").as_deref() {
        Ok("compat") => COMPAT,
        _ => VIDEO,
    };
    if encode::available() {
        families
    } else {
        &families[..families.len() - 1]
    }
});

pub(super) fn count() -> u32 {
    FAMILIES.len() as u32
}

pub(crate) fn supports(index: u32, op: Ops) -> bool {
    FAMILIES
        .get(index as usize)
        .is_some_and(|family| family.operations().contains(op))
}

pub(crate) unsafe extern "system" fn queues(
    _: vk::PhysicalDevice,
    len: *mut u32,
    out: *mut vk::QueueFamilyProperties,
) {
    if out.is_null() {
        unsafe { len.write(count()) };
        return;
    }
    let n = count().min(unsafe { *len });
    for (i, family) in FAMILIES.iter().take(n as usize).enumerate() {
        unsafe { out.add(i).write(family.properties()) };
    }
    unsafe { len.write(n) };
}

pub(crate) unsafe extern "system" fn queues2(
    _: vk::PhysicalDevice,
    len: *mut u32,
    out: *mut vk::QueueFamilyProperties2,
) {
    if out.is_null() {
        unsafe { len.write(count()) };
        return;
    }
    let n = count().min(unsafe { *len });
    for (i, family) in FAMILIES.iter().take(n as usize).enumerate() {
        let ops = family.operations();
        unsafe {
            let dst = out.add(i);
            (*dst).queue_family_properties = family.properties();
            fill(
                (*dst).p_next,
                vk::QueueFamilyVideoPropertiesKHR::default().video_codec_operations(ops),
            );
            fill(
                (*dst).p_next,
                vk::QueueFamilyQueryResultStatusPropertiesKHR::default()
                    .query_result_status_support(!ops.is_empty()),
            );
        }
    }
    unsafe { len.write(n) };
}
