//! The same profile checks serve discovery, format queries and session creation

use crate::abi::{array, extension, fill, find};
use lye::{VkResult, video, vk};

pub const MAX_SIDE: u32 = 8192;
pub const H264_MAX_SIDE: u32 = 4096;

pub fn image_flags() -> vk::ImageCreateFlags {
    vk::ImageCreateFlags::MUTABLE_FORMAT
        | vk::ImageCreateFlags::EXTENDED_USAGE
        | vk::ImageCreateFlags::ALIAS
}

pub fn supports_flags(flags: vk::ImageCreateFlags) -> bool {
    (image_flags() | vk::ImageCreateFlags::VIDEO_PROFILE_INDEPENDENT_KHR).contains(flags)
}
pub const UNSUPPORTED: vk::Result = vk::Result::ERROR_VIDEO_PROFILE_CODEC_NOT_SUPPORTED_KHR;
const BAD_FORMAT: vk::Result = vk::Result::ERROR_VIDEO_PROFILE_FORMAT_NOT_SUPPORTED_KHR;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layout {
    Nv12,
    P010,
}

impl Layout {
    pub fn from_format(format: vk::Format) -> Option<Self> {
        match format {
            vk::Format::G8_B8R8_2PLANE_420_UNORM => Some(Self::Nv12),
            vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16
                if crate::vp9::supports_ten_bit() =>
            {
                Some(Self::P010)
            }
            _ => None,
        }
    }

    pub fn format(self) -> vk::Format {
        match self {
            Self::Nv12 => vk::Format::G8_B8R8_2PLANE_420_UNORM,
            Self::P010 => vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16,
        }
    }

    pub fn bytes_per_sample(self) -> usize {
        match self {
            Self::Nv12 => 1,
            Self::P010 => 2,
        }
    }

    pub fn usage(self) -> vk::ImageUsageFlags {
        use vk::ImageUsageFlags as F;
        let common = F::TRANSFER_SRC
            | F::TRANSFER_DST
            | F::SAMPLED
            | F::VIDEO_DECODE_DST_KHR
            | F::VIDEO_DECODE_DPB_KHR;
        match self {
            Self::Nv12 if crate::encode::available() => {
                common | F::STORAGE | F::VIDEO_ENCODE_SRC_KHR | F::VIDEO_ENCODE_DPB_KHR
            }
            Self::Nv12 => common | F::STORAGE,
            Self::P010 => common,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    H264Encode(vk::H264ProfileIdc),
    H264Decode,
    Vp9Decode(Layout),
}

impl Profile {
    pub unsafe fn read(p: &vk::VideoProfileInfoKHR) -> VkResult<Self> {
        use vk::{
            H264ProfileIdc as H264, VideoChromaSubsamplingFlagsKHR as Chroma,
            VideoCodecOperationFlagBitsKHR as Op, VideoComponentBitDepthFlagsKHR as Bits,
            VideoDecodeH264PictureLayoutFlagBitsKHR as Scan,
        };
        let yuv420 =
            p.chroma_subsampling == Chroma::TYPE_420 && p.luma_bit_depth == p.chroma_bit_depth;
        // Vulkan ignores chromaBitDepth for monochrome streams
        let mono = p.chroma_subsampling == Chroma::MONOCHROME;
        match p.video_codec_operation {
            Op::DECODE_H264 => {
                let info = unsafe { find::<vk::VideoDecodeH264ProfileInfoKHR>(p.p_next) }
                    .ok_or(UNSUPPORTED)?;
                let id = info.std_profile_idc;
                if !matches!(id, H264::BASELINE | H264::MAIN | H264::HIGH) {
                    return Err(UNSUPPORTED);
                }
                if p.luma_bit_depth != Bits::TYPE_8 || !(yuv420 || mono && id == H264::HIGH) {
                    return Err(BAD_FORMAT);
                }
                match info.picture_layout {
                    Scan::PROGRESSIVE => (),
                    Scan::INTERLACED_INTERLEAVED_LINES if id != H264::BASELINE => (),
                    _ => return Err(vk::Result::ERROR_VIDEO_PICTURE_LAYOUT_NOT_SUPPORTED_KHR),
                }
                Ok(Self::H264Decode)
            }
            Op::ENCODE_H264 if crate::encode::available() => {
                if !yuv420 || p.luma_bit_depth != Bits::TYPE_8 {
                    return Err(BAD_FORMAT);
                }
                let info = unsafe { find::<vk::VideoEncodeH264ProfileInfoKHR>(p.p_next) }
                    .ok_or(UNSUPPORTED)?;
                match info.std_profile_idc {
                    id @ (H264::BASELINE | H264::MAIN | H264::HIGH) => Ok(Self::H264Encode(id)),
                    _ => Err(UNSUPPORTED),
                }
            }
            Op::DECODE_VP9 => {
                if !yuv420 {
                    return Err(BAD_FORMAT);
                }
                let info = unsafe { find::<vk::VideoDecodeVP9ProfileInfoKHR>(p.p_next) }
                    .ok_or(UNSUPPORTED)?;
                match (info.std_profile, p.luma_bit_depth) {
                    (vk::VP9Profile::TYPE_0, Bits::TYPE_8) => Ok(Self::Vp9Decode(Layout::Nv12)),
                    (vk::VP9Profile::TYPE_2, Bits::TYPE_10) if crate::vp9::supports_ten_bit() => {
                        Ok(Self::Vp9Decode(Layout::P010))
                    }
                    (vk::VP9Profile::TYPE_0 | vk::VP9Profile::TYPE_2, _) => Err(BAD_FORMAT),
                    _ => Err(UNSUPPORTED),
                }
            }
            _ => Err(vk::Result::ERROR_VIDEO_PROFILE_OPERATION_NOT_SUPPORTED_KHR),
        }
    }

    pub fn operation(self) -> vk::VideoCodecOperationFlagsKHR {
        use vk::VideoCodecOperationFlagsKHR as Op;
        match self {
            Self::H264Encode(_) => Op::ENCODE_H264,
            Self::H264Decode => Op::DECODE_H264,
            Self::Vp9Decode(_) => Op::DECODE_VP9,
        }
    }

    pub fn layout(self) -> Layout {
        match self {
            Self::Vp9Decode(layout) => layout,
            _ => Layout::Nv12,
        }
    }

    // All profiles sharing a picture must agree on its storage
    pub unsafe fn picture_layout(next: *const std::ffi::c_void) -> VkResult<Option<Layout>> {
        let mut layout = None;
        if let Some(list) = unsafe { find::<vk::VideoProfileListInfoKHR>(next) } {
            for p in unsafe { array(list.p_profiles, list.profile_count) } {
                let candidate = unsafe { Self::read(p)? }.layout();
                if layout.is_some_and(|previous| previous != candidate) {
                    return Err(BAD_FORMAT);
                }
                layout = Some(candidate);
            }
        }
        Ok(layout)
    }

    pub fn caps(self) -> vk::VideoCapabilitiesKHR<'static> {
        use video::{
            codec_h264std_decode as dec, codec_h264std_encode as enc, codec_vp9std_decode as vp9,
        };
        let (std, slots, refs, min, max) = match self {
            Self::H264Encode(_) => (
                (enc::NAME, enc::SPEC_VERSION),
                2,
                1,
                16,
                square(H264_MAX_SIDE),
            ),
            Self::H264Decode => (
                (dec::NAME, dec::SPEC_VERSION),
                17,
                16,
                32,
                square(H264_MAX_SIDE),
            ),
            Self::Vp9Decode(_) => (
                (vp9::NAME, vp9::SPEC_VERSION),
                9,
                3,
                2,
                if crate::vp9::supports_ten_bit() {
                    vk::Extent2D {
                        width: MAX_SIDE,
                        height: 4352,
                    }
                } else {
                    square(crate::vp9::BUNDLED_MAX)
                },
            ),
        };
        vk::VideoCapabilitiesKHR::default()
            .flags(vk::VideoCapabilityFlagsKHR::SEPARATE_REFERENCE_IMAGES)
            .min_bitstream_buffer_offset_alignment(1)
            .min_bitstream_buffer_size_alignment(1)
            .picture_access_granularity(square(2))
            .min_coded_extent(square(min))
            .max_coded_extent(max)
            .max_dpb_slots(slots)
            .max_active_reference_pictures(refs)
            .std_header_version(extension(std))
    }
}

fn square(side: u32) -> vk::Extent2D {
    vk::Extent2D {
        width: side,
        height: side,
    }
}

pub unsafe extern "system" fn capabilities(
    _: vk::PhysicalDevice,
    info: *const vk::VideoProfileInfoKHR,
    out: *mut vk::VideoCapabilitiesKHR,
) -> vk::Result {
    let profile = match unsafe { Profile::read(&*info) } {
        Ok(p) => p,
        Err(e) => return e,
    };
    unsafe {
        let p_next = (*out).p_next;
        out.write(vk::VideoCapabilitiesKHR {
            p_next,
            ..profile.caps()
        });
        match profile {
            Profile::H264Encode(_) => {
                use vk::VideoEncodeFeedbackFlagsKHR as F;
                fill(
                    p_next,
                    vk::VideoEncodeCapabilitiesKHR::default()
                        .rate_control_modes(
                            vk::VideoEncodeRateControlModeFlagsKHR::DISABLED
                                | vk::VideoEncodeRateControlModeFlagsKHR::VBR
                                | vk::VideoEncodeRateControlModeFlagsKHR::CBR,
                        )
                        .max_rate_control_layers(1)
                        .max_bitrate(100_000_000)
                        .max_quality_levels(1)
                        .encode_input_picture_granularity(square(2))
                        .supported_encode_feedback_flags(
                            F::BITSTREAM_BUFFER_OFFSET | F::BITSTREAM_BYTES_WRITTEN,
                        ),
                );
                fill(
                    p_next,
                    vk::VideoEncodeH264CapabilitiesKHR::default()
                        .flags(vk::VideoEncodeH264CapabilityFlagsKHR::GENERATE_PREFIX_NALU)
                        .max_level_idc(vk::H264LevelIdc::TYPE_5_2)
                        .max_slice_count(1)
                        .max_p_picture_l0_reference_count(1)
                        .max_temporal_layer_count(1)
                        .std_syntax_flags(
                            vk::VideoEncodeH264StdFlagsKHR::ENTROPY_CODING_MODE_FLAG_UNSET,
                        )
                        .min_qp(crate::encode::min_qp())
                        .max_qp(crate::encode::MAX_QP),
                );
            }
            Profile::H264Decode | Profile::Vp9Decode(_) => {
                fill(
                    p_next,
                    vk::VideoDecodeCapabilitiesKHR::default().flags(
                        vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_COINCIDE
                            | vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT,
                    ),
                );
                if profile == Profile::H264Decode {
                    fill(
                        p_next,
                        vk::VideoDecodeH264CapabilitiesKHR::default()
                            .max_level_idc(vk::H264LevelIdc::TYPE_5_2),
                    );
                } else {
                    fill(
                        p_next,
                        vk::VideoDecodeVP9CapabilitiesKHR::default().max_level(
                            if crate::vp9::supports_ten_bit() {
                                vk::VP9Level::TYPE_6_1
                            } else {
                                vk::VP9Level::TYPE_5_2
                            },
                        ),
                    );
                }
            }
        }
    }
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn quality(
    _: vk::PhysicalDevice,
    info: *const vk::PhysicalDeviceVideoEncodeQualityLevelInfoKHR,
    out: *mut vk::VideoEncodeQualityLevelPropertiesKHR,
) -> vk::Result {
    let info = unsafe { &*info };
    if info.quality_level != 0
        || !matches!(
            unsafe { Profile::read(&*info.p_video_profile) },
            Ok(Profile::H264Encode(_))
        )
    {
        return UNSUPPORTED;
    }
    unsafe {
        let qp = 26.max(crate::encode::min_qp());
        (*out).preferred_rate_control_mode = vk::VideoEncodeRateControlModeFlagBitsKHR::VBR;
        (*out).preferred_rate_control_layer_count = 1;
        fill(
            (*out).p_next,
            vk::VideoEncodeH264QualityLevelPropertiesKHR::default()
                .preferred_constant_qp(
                    vk::VideoEncodeH264QpKHR::default()
                        .qp_i(qp)
                        .qp_p(qp)
                        .qp_b(qp),
                )
                .preferred_gop_frame_count(60)
                .preferred_idr_period(60)
                .preferred_temporal_layer_count(1)
                .preferred_max_l0_reference_count(1),
        );
    }
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn formats(
    _: vk::PhysicalDevice,
    info: *const vk::PhysicalDeviceVideoFormatInfoKHR,
    count: *mut u32,
    out: *mut vk::VideoFormatPropertiesKHR,
) -> vk::Result {
    let info = unsafe { &*info };
    let layout = match unsafe { Profile::picture_layout(info.p_next) } {
        Ok(Some(layout)) => layout,
        Ok(None) => Layout::Nv12,
        Err(error) => return error,
    };
    let usage = layout.usage();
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
                .image_create_flags(image_flags())
                .image_type(vk::ImageType::TYPE_2D)
                .image_tiling(vk::ImageTiling::OPTIMAL)
                .image_usage_flags(usage),
            );
        }
        count.write(1);
    }
    vk::Result::SUCCESS
}
