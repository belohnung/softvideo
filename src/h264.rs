//! Vulkan H.264 sequence parameters shared by both directions

use crate::{abi::array, profile::H264_MAX_SIDE};
use h264_reader::nal::sps::{
    ChromaFormat, ChromaInfo, FrameCropping, FrameMbsFlags, PicOrderCntType, SeqParamSetId,
    SeqParameterSet,
};
use lye::{VkResult, vk};

pub const INVALID: vk::Result = vk::Result::ERROR_INVALID_VIDEO_STD_PARAMETERS_KHR;

/// SAFETY: type 1 picture order requires a readable array of the declared length
pub unsafe fn sequence(s: &vk::H264SequenceParameterSet) -> VkResult<SeqParameterSet> {
    let flags = s.flags;
    let frames = flags.get_frame_mbs_only_flag() != 0;
    let profile = s.profile_idc;
    let chroma_format = match s.chroma_format_idc {
        vk::H264ChromaFormatIdc::TYPE_420 => ChromaFormat::YUV420,
        vk::H264ChromaFormatIdc::MONOCHROME if profile == vk::H264ProfileIdc::HIGH => {
            ChromaFormat::Monochrome
        }
        _ => return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT),
    };
    if !(profile == vk::H264ProfileIdc::HIGH
        || profile == vk::H264ProfileIdc::MAIN
        || (frames && profile == vk::H264ProfileIdc::BASELINE))
        || s.bit_depth_luma_minus8 != 0
        || s.bit_depth_chroma_minus8 != 0
        || flags.get_separate_colour_plane_flag() != 0
        || flags.get_qpprime_y_zero_transform_bypass_flag() != 0
        || flags.get_seq_scaling_matrix_present_flag() != 0
    {
        return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
    }
    if s.log2_max_frame_num_minus4 > 12
        || s.max_num_ref_frames > 16
        || s.pic_width_in_mbs_minus1 >= H264_MAX_SIDE / 16
        || s.pic_height_in_map_units_minus1 >= H264_MAX_SIDE / if frames { 16 } else { 32 }
    {
        return Err(INVALID);
    }
    let pic_order_cnt = match s.pic_order_cnt_type {
        vk::H264PocType::TYPE_0 if s.log2_max_pic_order_cnt_lsb_minus4 <= 12 => {
            PicOrderCntType::TypeZero {
                log2_max_pic_order_cnt_lsb_minus4: s.log2_max_pic_order_cnt_lsb_minus4,
            }
        }
        vk::H264PocType::TYPE_1 => {
            let count = s.num_ref_frames_in_pic_order_cnt_cycle;
            if count != 0 && s.p_offset_for_ref_frame.is_null() {
                return Err(INVALID);
            }
            let offsets = unsafe { array(s.p_offset_for_ref_frame, count.into()) };
            // Signed Exp-Golomb values must fit the writer's unsigned code number
            if s.offset_for_non_ref_pic == i32::MIN
                || s.offset_for_top_to_bottom_field == i32::MIN
                || offsets.contains(&i32::MIN)
            {
                return Err(INVALID);
            }
            PicOrderCntType::TypeOne {
                delta_pic_order_always_zero_flag: flags.get_delta_pic_order_always_zero_flag() != 0,
                offset_for_non_ref_pic: s.offset_for_non_ref_pic,
                offset_for_top_to_bottom_field: s.offset_for_top_to_bottom_field,
                offsets_for_ref_frame: offsets.to_vec(),
            }
        }
        vk::H264PocType::TYPE_2 => PicOrderCntType::TypeTwo,
        _ => return Err(INVALID),
    };
    // Vulkan numbers levels consecutively; the bitstream uses decimal level codes
    let levels = [
        10, 11, 12, 13, 20, 21, 22, 30, 31, 32, 40, 41, 42, 50, 51, 52, 60, 61, 62,
    ];
    let constraints = (flags.get_constraint_set0_flag() << 7)
        | (flags.get_constraint_set1_flag() << 6)
        | (flags.get_constraint_set2_flag() << 5)
        | (flags.get_constraint_set3_flag() << 4)
        | (flags.get_constraint_set4_flag() << 3)
        | (flags.get_constraint_set5_flag() << 2);
    let sequence = SeqParameterSet {
        profile_idc: (profile.as_raw() as u8).into(),
        constraint_flags: (constraints as u8).into(),
        level_idc: *levels.get(s.level_idc.as_raw() as usize).ok_or(INVALID)?,
        seq_parameter_set_id: SeqParamSetId::from_u32(s.seq_parameter_set_id.into())
            .map_err(|_| INVALID)?,
        chroma_info: ChromaInfo {
            chroma_format,
            ..Default::default()
        },
        log2_max_frame_num_minus4: s.log2_max_frame_num_minus4,
        pic_order_cnt,
        max_num_ref_frames: s.max_num_ref_frames.into(),
        gaps_in_frame_num_value_allowed_flag: flags.get_gaps_in_frame_num_value_allowed_flag() != 0,
        pic_width_in_mbs_minus1: s.pic_width_in_mbs_minus1,
        pic_height_in_map_units_minus1: s.pic_height_in_map_units_minus1,
        frame_mbs_flags: if frames {
            FrameMbsFlags::Frames
        } else {
            FrameMbsFlags::Fields {
                mb_adaptive_frame_field_flag: flags.get_mb_adaptive_frame_field_flag() != 0,
            }
        },
        direct_8x8_inference_flag: flags.get_direct_8x8_inference_flag() != 0,
        frame_cropping: (flags.get_frame_cropping_flag() != 0).then_some(FrameCropping {
            left_offset: s.frame_crop_left_offset,
            right_offset: s.frame_crop_right_offset,
            top_offset: s.frame_crop_top_offset,
            bottom_offset: s.frame_crop_bottom_offset,
        }),
        // Decoding needs no VUI; the encoder supplies signal and timing information
        vui_parameters: None,
    };
    let (width, height) = sequence.pixel_dimensions().map_err(|_| INVALID)?;
    if width == 0 || height == 0 {
        return Err(INVALID);
    }
    Ok(sequence)
}
