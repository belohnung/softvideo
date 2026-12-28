//! Vulkan session objects and the owned subset of each picture needed at submit time

use crate::abi::{Allocator, Object, array, fill, find};
use crate::{
    decode_h264,
    encode::{Encoder, Frame, Prefix, Rate},
    memory::{Bitstream, Picture, Planar, Rows},
    profile::{Profile, UNSUPPORTED},
    vp9,
};
use lye::{Handle, VkResult, vk};
use std::{ffi::c_void, sync::Mutex};

use crate::h264::INVALID;

pub struct Session {
    profile: Profile,
    max: vk::Extent2D,
    engine: Mutex<Engine>,
}

enum Engine {
    Encode(Rate),
    H264(Box<decode_h264::Decoder>),
    Vp9(vp9::Decoder),
}

impl Engine {
    fn new(profile: Profile, max: vk::Extent2D) -> VkResult<Self> {
        Ok(match profile {
            Profile::H264Encode(_) => Self::Encode(Rate::default()),
            Profile::H264Decode => Self::H264(Box::default()),
            Profile::Vp9Decode(layout) => Self::Vp9(vp9::Decoder::new(layout, max)?),
        })
    }
}

impl Object for vk::VideoSessionKHR {
    type Data = Session;
}

pub unsafe extern "system" fn create(
    _: vk::Device,
    info: *const vk::VideoSessionCreateInfoKHR,
    _: Allocator,
    out: *mut vk::VideoSessionKHR,
) -> vk::Result {
    let i = unsafe { &*info };
    let profile = match unsafe { Profile::read(&*i.p_video_profile) } {
        Ok(profile) => profile,
        Err(e) => return e,
    };
    let caps = profile.caps();
    let max = i.max_coded_extent;
    if !crate::device::supports(i.queue_family_index, profile.operation())
        || i.picture_format != profile.layout().format()
        || (i.max_dpb_slots > 0 && i.reference_picture_format != profile.layout().format())
        || i.max_dpb_slots > caps.max_dpb_slots
        || i.max_active_reference_pictures > caps.max_active_reference_pictures
        || max.width < caps.min_coded_extent.width
        || max.height < caps.min_coded_extent.height
        || max.width > caps.max_coded_extent.width
        || max.height > caps.max_coded_extent.height
    {
        return vk::Result::ERROR_VIDEO_PROFILE_FORMAT_NOT_SUPPORTED_KHR;
    }
    let version = unsafe { &*i.p_std_header_version };
    if version.spec_version > caps.std_header_version.spec_version
        || version.extension_name_as_c_str() != caps.std_header_version.extension_name_as_c_str()
    {
        return vk::Result::ERROR_VIDEO_STD_VERSION_NOT_SUPPORTED_KHR;
    }
    let engine = match Engine::new(profile, max) {
        Ok(e) => e,
        Err(e) => return e,
    };
    let session = Session {
        profile,
        max,
        engine: Mutex::new(engine),
    };
    unsafe { out.write(vk::VideoSessionKHR::allocate(session)) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy(
    device: vk::Device,
    session: vk::VideoSessionKHR,
    _: Allocator,
) {
    unsafe { session.destroy_child(device) };
}

// Codecs allocate their own working memory
pub unsafe extern "system" fn requirements(
    _: vk::Device,
    _: vk::VideoSessionKHR,
    count: *mut u32,
    _: *mut vk::VideoSessionMemoryRequirementsKHR,
) -> vk::Result {
    unsafe { count.write(0) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn bind(
    _: vk::Device,
    _: vk::VideoSessionKHR,
    count: u32,
    _: *const vk::BindVideoSessionMemoryInfoKHR,
) -> vk::Result {
    if count == 0 {
        vk::Result::SUCCESS
    } else {
        vk::Result::ERROR_VALIDATION_FAILED_EXT
    }
}

pub enum Parameters {
    Encode(Mutex<Encoder>),
    Decode(Mutex<decode_h264::Parameters>),
}

impl Object for vk::VideoSessionParametersKHR {
    type Data = Parameters;
}

unsafe fn add(
    target: &mut decode_h264::Parameters,
    info: &vk::VideoDecodeH264SessionParametersAddInfoKHR,
) -> VkResult<()> {
    unsafe {
        target.add(
            array(info.p_std_sp_ss, info.std_sps_count),
            array(info.p_std_pp_ss, info.std_pps_count),
        )
    }
}

impl Parameters {
    unsafe fn new(i: &vk::VideoSessionParametersCreateInfoKHR) -> VkResult<Self> {
        let session = unsafe { i.video_session.get() };
        let template = i.video_session_parameters_template;
        match session.profile {
            Profile::H264Encode(id) => {
                let info =
                    unsafe { find::<vk::VideoEncodeH264SessionParametersCreateInfoKHR>(i.p_next) }
                        .ok_or(INVALID)?;
                let sets = unsafe { info.p_parameters_add_info.as_ref() }.ok_or(INVALID)?;
                if sets.std_sps_count != 1 || sets.std_pps_count != 1 || !template.is_null() {
                    return Err(UNSUPPORTED);
                }
                let sps = unsafe { &*sets.p_std_sp_ss };
                let pps = unsafe { &*sets.p_std_pp_ss };
                if sps.profile_idc != id
                    || sps.seq_parameter_set_id != 0
                    || pps.seq_parameter_set_id != 0
                    || pps.pic_parameter_set_id != 0
                {
                    return Err(UNSUPPORTED);
                }
                let encoder = unsafe { Encoder::new(sps)? };
                if encoder.extent().width > session.max.width
                    || encoder.extent().height > session.max.height
                {
                    return Err(INVALID);
                }
                Ok(Self::Encode(Mutex::new(encoder)))
            }
            Profile::H264Decode => {
                let info =
                    unsafe { find::<vk::VideoDecodeH264SessionParametersCreateInfoKHR>(i.p_next) }
                        .ok_or(INVALID)?;
                let mut sets = if template.is_null() {
                    decode_h264::Parameters::default()
                } else {
                    let Self::Decode(t) = (unsafe { template.get() }) else {
                        return Err(INVALID);
                    };
                    t.lock().unwrap().clone()
                };
                if let Some(initial) = unsafe { info.p_parameters_add_info.as_ref() } {
                    unsafe { add(&mut sets, initial)? };
                }
                Ok(Self::Decode(Mutex::new(sets)))
            }
            Profile::Vp9Decode(_) => Err(UNSUPPORTED), // inline picture parameters
        }
    }
}

pub unsafe extern "system" fn create_parameters(
    _: vk::Device,
    info: *const vk::VideoSessionParametersCreateInfoKHR,
    _: Allocator,
    out: *mut vk::VideoSessionParametersKHR,
) -> vk::Result {
    let params = match unsafe { Parameters::new(&*info) } {
        Ok(p) => p,
        Err(e) => return e,
    };
    unsafe { out.write(vk::VideoSessionParametersKHR::allocate(params)) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn update_parameters(
    _: vk::Device,
    params: vk::VideoSessionParametersKHR,
    info: *const vk::VideoSessionParametersUpdateInfoKHR,
) -> vk::Result {
    let Parameters::Decode(sets) = (unsafe { params.get() }) else {
        return UNSUPPORTED;
    };
    let Some(update) =
        (unsafe { find::<vk::VideoDecodeH264SessionParametersAddInfoKHR>((*info).p_next) })
    else {
        return INVALID;
    };
    match unsafe { add(&mut sets.lock().unwrap(), update) } {
        Ok(()) => vk::Result::SUCCESS,
        Err(e) => e,
    }
}

pub unsafe extern "system" fn destroy_parameters(
    device: vk::Device,
    params: vk::VideoSessionParametersKHR,
    _: Allocator,
) {
    unsafe { params.destroy_child(device) };
}

pub unsafe extern "system" fn encoded_parameters(
    _: vk::Device,
    info: *const vk::VideoEncodeSessionParametersGetInfoKHR,
    feedback: *mut vk::VideoEncodeSessionParametersFeedbackInfoKHR,
    size: *mut usize,
    out: *mut c_void,
) -> vk::Result {
    let i = unsafe { &*info };
    let Parameters::Encode(encoder) = (unsafe { i.video_session_parameters.get() }) else {
        return UNSUPPORTED;
    };
    let Some(get) = (unsafe { find::<vk::VideoEncodeH264SessionParametersGetInfoKHR>(i.p_next) })
    else {
        return INVALID;
    };
    let encoder = encoder.lock().unwrap();
    let (sps, pps) = encoder.headers();
    let mut written = 0;
    for (enabled, id, bytes) in [
        (get.write_std_sps, get.std_sps_id, sps),
        (get.write_std_pps, get.std_pps_id, pps),
    ] {
        if enabled == vk::FALSE {
            continue;
        }
        if id != 0 {
            return INVALID;
        }
        if !out.is_null() {
            if written + bytes.len() > unsafe { *size } {
                unsafe { size.write(written) };
                return vk::Result::INCOMPLETE;
            }
            unsafe {
                out.cast::<u8>()
                    .add(written)
                    .copy_from_nonoverlapping(bytes.as_ptr(), bytes.len())
            };
        }
        written += bytes.len();
    }
    unsafe {
        size.write(written);
        if let Some(fb) = feedback.as_mut() {
            fb.has_overrides = vk::TRUE;
            fill(
                fb.p_next,
                vk::VideoEncodeH264SessionParametersFeedbackInfoKHR::default()
                    .has_std_sps_overrides(get.write_std_sps != 0)
                    .has_std_pps_overrides(get.write_std_pps != 0),
            );
        }
    }
    vk::Result::SUCCESS
}

#[derive(Clone, Copy)]
pub struct Scope {
    pub session: vk::VideoSessionKHR,
    pub params: vk::VideoSessionParametersKHR,
}

pub struct Targets {
    output: Picture,
    distinct_reference: Option<Picture>,
}

impl Targets {
    unsafe fn write(&self, frame: Planar, rows: Rows) -> VkResult<()> {
        unsafe { self.output.write(frame, rows)? };
        if let Some(reference) = self.distinct_reference {
            unsafe { reference.write(frame, rows)? };
        }
        Ok(())
    }
}

pub enum Operation {
    Reset,
    RateControl(Rate),
    Encode {
        src: Picture,
        dst: Bitstream,
        frame: Frame,
        prefix: Prefix,
        constant_qp: i32,
    },
    DecodeH264 {
        src: Bitstream,
        dst: Targets,
        rows: Rows,
        sps: u8,
        pps: u8,
    },
    DecodeVp9 {
        refresh: u8,
        src: Bitstream,
        dst: Targets,
    },
}

impl Operation {
    pub unsafe fn encode(i: &vk::VideoEncodeInfoKHR) -> VkResult<Self> {
        let info = unsafe { find::<vk::VideoEncodeH264PictureInfoKHR>(i.p_next) }.ok_or(INVALID)?;
        let slices = unsafe { array(info.p_nalu_slice_entries, info.nalu_slice_entry_count) };
        let [slice] = slices else {
            return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
        };
        let picture = unsafe { &*info.p_std_picture_info };
        let frame = if picture.flags.get_idr_pic_flag() != 0 {
            Frame::Idr {
                id: picture.idr_pic_id,
            }
        } else {
            Frame::Predicted {
                number: picture.frame_num,
                order: picture.pic_order_cnt,
            }
        };
        let src = Picture::from_info(&i.src_picture_resource)?;
        let dst = Bitstream {
            buffer: i.dst_buffer,
            offset: i.dst_buffer_offset,
            size: i.dst_buffer_range,
        };
        Ok(Self::Encode {
            src,
            dst,
            frame,
            prefix: if info.generate_prefix_nalu == vk::TRUE {
                Prefix::Generate
            } else {
                Prefix::Omit
            },
            constant_qp: slice.constant_qp,
        })
    }

    pub unsafe fn decode(i: &vk::VideoDecodeInfoKHR) -> VkResult<Self> {
        let output = Picture::from_info(&i.dst_picture_resource)?;
        let distinct_reference = unsafe { i.p_setup_reference_slot.as_ref() }
            .and_then(|slot| unsafe { slot.p_picture_resource.as_ref() })
            .map(Picture::from_info)
            .transpose()?
            .filter(|reference| *reference != output);
        let dst = Targets {
            output,
            distinct_reference,
        };
        let mut src = Bitstream {
            buffer: i.src_buffer,
            offset: i.src_buffer_offset,
            size: i.src_buffer_range,
        };
        if let Some(info) = unsafe { find::<vk::VideoDecodeH264PictureInfoKHR>(i.p_next) } {
            let picture = unsafe { &*info.p_std_picture_info };
            let offsets = unsafe { array(info.p_slice_offsets, info.slice_count) };
            let start = u64::from(*offsets.first().ok_or(INVALID)?);
            src.offset = src.offset.checked_add(start).ok_or(INVALID)?;
            src.size = src.size.checked_sub(start).ok_or(INVALID)?;
            Ok(Self::DecodeH264 {
                src,
                dst,
                rows: if picture.flags.get_field_pic_flag() == 0 {
                    Rows::Frame
                } else if picture.flags.get_bottom_field_flag() == 0 {
                    Rows::TopField
                } else {
                    Rows::BottomField
                },
                sps: picture.seq_parameter_set_id,
                pps: picture.pic_parameter_set_id,
            })
        } else if let Some(info) = unsafe { find::<vk::VideoDecodeVP9PictureInfoKHR>(i.p_next) } {
            let start = u64::from(info.uncompressed_header_offset);
            src.offset = src.offset.checked_add(start).ok_or(INVALID)?;
            src.size = src.size.checked_sub(start).ok_or(INVALID)?;
            let picture = unsafe { info.p_std_picture_info.as_ref() }.ok_or(INVALID)?;
            Ok(Self::DecodeVp9 {
                src,
                dst,
                refresh: picture.refresh_frame_flags,
            })
        } else {
            Err(UNSUPPORTED)
        }
    }

    // SAFETY: recorded resources remain live and synchronized through submission
    pub unsafe fn execute(&self, scope: Scope) -> VkResult<usize> {
        let session = unsafe { scope.session.get() };
        let mut engine = session.engine.lock().unwrap();
        match (self, &mut *engine) {
            (Self::Reset, engine) => *engine = Engine::new(session.profile, session.max)?,
            (Self::RateControl(value), Engine::Encode(rate)) => *rate = *value,
            (
                Self::Encode {
                    src,
                    dst,
                    frame,
                    prefix,
                    constant_qp,
                },
                Engine::Encode(rate),
            ) => {
                let Parameters::Encode(params) = (unsafe { scope.params.get() }) else {
                    return Err(INVALID);
                };
                let mut encoder = params.lock().unwrap();
                let input = unsafe { src.input(encoder.extent())? };
                return encoder.encode(input, *frame, *rate, *prefix, *constant_qp, unsafe {
                    &mut *dst.bytes()?
                });
            }
            (
                Self::DecodeH264 {
                    src,
                    dst,
                    sps,
                    pps,
                    rows,
                },
                Engine::H264(decoder),
            ) => {
                let Parameters::Decode(sets) = (unsafe { scope.params.get() }) else {
                    return Err(INVALID);
                };
                let frame =
                    decoder.decode(&sets.lock().unwrap(), *sps, *pps, unsafe { &*src.bytes()? })?;
                let width = frame.width as usize;
                let chroma = frame.chroma_width() as usize;
                let planar = Planar::I420 {
                    width,
                    height: frame.height as usize,
                    planes: [&frame.y, &frame.u, &frame.v],
                    strides: [width, chroma, chroma],
                };
                unsafe { dst.write(planar, *rows)? };
            }
            (Self::DecodeVp9 { src, dst, refresh }, Engine::Vp9(decoder)) => {
                if let Some(frame) = decoder.decode(unsafe { &*src.bytes()? }, *refresh)? {
                    unsafe { dst.write(frame, Rows::Frame)? };
                }
            }
            _ => return Err(UNSUPPORTED),
        }
        Ok(0)
    }
}
