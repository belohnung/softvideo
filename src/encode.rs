//! Single-reference, low-latency H.264 with caller-controlled keyframes

use crate::{
    h264::{self, INVALID},
    memory::Nv12,
};
use h264_reader::nal::sps::TimingInfo;
use lye::{VkResult, vk};
use openh264_sys2::{self as h, API};
use std::{ptr, slice};

#[cfg(not(feature = "openh264-source"))]
mod dynamic;
#[cfg(not(feature = "openh264-source"))]
use dynamic::{BACKEND, Backend};
mod numbering;
mod rate;
pub(crate) use numbering::Frame;
use numbering::Numbering;
use rate::Target;
pub(crate) use rate::{MAX_QP, MIN_QP, Rate};

#[cfg(test)]
mod tests;

const FAILED: vk::Result = vk::Result::ERROR_UNKNOWN;

fn check(status: i32) -> VkResult<()> {
    if status == 0 { Ok(()) } else { Err(FAILED) }
}

fn library() -> VkResult<&'static h::DynamicAPI> {
    #[cfg(feature = "openh264-source")]
    {
        static SOURCE: h::DynamicAPI = h::DynamicAPI::from_source();
        Ok(&SOURCE)
    }
    #[cfg(not(feature = "openh264-source"))]
    match &*BACKEND {
        Backend::System { api, .. } | Backend::Cisco(api) => Ok(api),
        Backend::Disabled | Backend::Unavailable => Err(crate::profile::UNSUPPORTED),
    }
}

pub(crate) fn min_qp() -> i32 {
    #[cfg(not(feature = "openh264-source"))]
    if let Backend::System { min_qp, .. } = &*BACKEND {
        return *min_qp;
    }
    MIN_QP
}

pub(crate) fn driver_info() -> &'static std::ffi::CStr {
    #[cfg(feature = "openh264-source")]
    {
        c"rust_h264 + OpenH264 (source) + libvpx"
    }
    #[cfg(not(feature = "openh264-source"))]
    match &*BACKEND {
        Backend::System { .. } => c"rust_h264 + OpenH264 (system) + libvpx",
        Backend::Cisco(_) => c"rust_h264 + OpenH264 (Cisco) + libvpx",
        Backend::Disabled | Backend::Unavailable => c"rust_h264 + libvpx",
    }
}

pub(crate) fn available() -> bool {
    library().is_ok()
}

struct Codec {
    raw: *mut h::ISVCEncoder,
    library: &'static h::DynamicAPI,
}

// Unique ownership; OpenH264 has no thread affinity
unsafe impl Send for Codec {}

impl Codec {
    fn api(&self) -> &h::ISVCEncoderVtbl {
        // WelsCreateSVCEncoder supplies the vtable; the library outlives every codec
        unsafe { &**self.raw }
    }
}
impl Drop for Codec {
    fn drop(&mut self) {
        unsafe { self.library.WelsDestroySVCEncoder(self.raw) }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Prefix {
    Omit,
    Generate,
}

pub(crate) struct Encoder {
    codec: Codec,
    numbering: Numbering,
    extent: vk::Extent2D,
    sps: Vec<u8>,
    pps: Vec<u8>,
    chroma: Vec<u8>,
    rate: Rate<i32>,
}

impl Encoder {
    /// SAFETY: the sequence's offset array and optional VUI are live for this call
    pub(crate) unsafe fn new(sps: &vk::H264SequenceParameterSet<'_>) -> VkResult<Self> {
        unsafe { Self::with_library(library()?, sps) }
    }

    unsafe fn with_library(
        library: &'static h::DynamicAPI,
        sps: &vk::H264SequenceParameterSet<'_>,
    ) -> VkResult<Self> {
        let requested = unsafe { h264::sequence(sps)? };
        let (width, height) = requested.pixel_dimensions().map_err(|_| INVALID)?;
        let profile = h::EProfileIdc::from(u8::from(requested.profile_idc));
        if !matches!(profile, h::PRO_BASELINE | h::PRO_MAIN | h::PRO_HIGH)
            || sps.flags.get_frame_mbs_only_flag() == 0
            || sps.chroma_format_idc != vk::H264ChromaFormatIdc::TYPE_420
            || h::ELevelIdc::from(requested.level_idc) > h::LEVEL_5_2
        {
            return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
        }
        // OpenH264 validates macroblock-aligned dimensions against level 5.2 MaxFS
        if width.min(height) < 16 || width.div_ceil(16) * height.div_ceil(16) > 36_864 {
            return Err(INVALID);
        }
        let (width, height) = (width as i32, height as i32);
        let mut raw = ptr::null_mut();
        unsafe { check(library.WelsCreateSVCEncoder(&mut raw))? };
        let codec = Codec { raw, library };
        let api = codec.api();
        let mut params = h::SEncParamExt::default();
        let mut level_filter = h::WELS_LOG_ERROR;
        unsafe {
            check(api.SetOption.unwrap()(
                raw,
                h::ENCODER_OPTION_TRACE_LEVEL,
                ptr::from_mut(&mut level_filter).cast(),
            ))?;
            check(api.GetDefaultParams.unwrap()(raw, &mut params))?;
        }
        params.iPicWidth = width;
        params.iPicHeight = height;
        params.fMaxFrameRate = 30.;
        // Bootstrap only; actual target arrives with the first picture
        params.iTargetBitrate = 64_000;
        params.iRCMode = h::RC_BITRATE_MODE;
        params.bEnableFrameSkip = false;
        // Specify both bounds; defaults cap QP too early for low rates without skips
        params.iMinQp = min_qp();
        params.iMaxQp = MAX_QP;
        // Fixed QP must cover every macroblock; switching adaptive quantization would reset references
        params.bEnableAdaptiveQuant = false;
        // Single slice; use the full unbalanced bitstream allocation for detailed low-QP pictures
        params.bUseLoadBalancing = false;
        params.bEnableSceneChangeDetect = false;
        // Reserve native prefix NAL storage; selection is per picture
        params.bPrefixNalAddingCtrl = true;
        params.iNumRefFrame = 1;
        params.uiIntraPeriod = 0;
        params.iMultipleThreadIdc = 1;
        params.eSpsPpsIdStrategy = h::CONSTANT_ID;
        params.iEntropyCodingModeFlag = 0;
        params.iSpatialLayerNum = 1;
        params.iTemporalLayerNum = 1;
        let layer = &mut params.sSpatialLayers[0];
        layer.iVideoWidth = width;
        layer.iVideoHeight = height;
        layer.fFrameRate = params.fMaxFrameRate;
        layer.iSpatialBitrate = params.iTargetBitrate;
        layer.uiProfileIdc = profile;
        layer.uiLevelIdc = requested.level_idc.into();
        layer.sSliceArgument.uiSliceMode = h::SM_SINGLE_SLICE;
        let mut timing = None;
        if sps.flags.get_vui_parameters_present_flag() != 0 {
            let vui = unsafe { sps.p_sequence_parameter_set_vui.as_ref() }.ok_or(INVALID)?;
            layer.bVideoSignalTypePresent = vui.flags.get_video_signal_type_present_flag() != 0;
            layer.uiVideoFormat = vui.video_format;
            layer.bFullRange = vui.flags.get_video_full_range_flag() != 0;
            layer.bColorDescriptionPresent = vui.flags.get_color_description_present_flag() != 0;
            layer.uiColorPrimaries = vui.colour_primaries;
            layer.uiTransferCharacteristics = vui.transfer_characteristics;
            layer.uiColorMatrix = vui.matrix_coefficients;
            if vui.flags.get_timing_info_present_flag() != 0 {
                if vui.num_units_in_tick == 0 || vui.time_scale == 0 {
                    return Err(INVALID);
                }
                timing = Some(TimingInfo {
                    num_units_in_tick: vui.num_units_in_tick,
                    time_scale: vui.time_scale,
                    fixed_frame_rate_flag: vui.flags.get_fixed_frame_rate_flag() != 0,
                });
            }
        }
        let mut info = h::SFrameBSInfo::default();
        unsafe {
            check(api.InitializeExt.unwrap()(raw, &params))?;
            check(api.EncodeParameterSets.unwrap()(raw, &mut info))?;
        }
        let mut sequence = None;
        let mut picture = None;
        unsafe {
            visit(&info, |kind, nal| {
                match kind {
                    7 => sequence = Some(nal.to_vec()),
                    8 => picture = Some(nal.to_vec()),
                    _ => {}
                }
                Ok(())
            })?
        };
        let mut sequence = sequence.ok_or(FAILED)?;
        let numbering = Numbering::configure(&mut sequence, requested, timing)?;
        Ok(Self {
            codec,
            numbering,
            extent: vk::Extent2D {
                width: width as _,
                height: height as _,
            },
            sps: sequence,
            pps: picture.ok_or(FAILED)?,
            chroma: vec![0; (width * height / 2) as usize],
            rate: Rate::Vbr(Target {
                fps: params.fMaxFrameRate,
                bitrate: params.iTargetBitrate,
            }),
        })
    }
    pub(crate) fn extent(&self) -> vk::Extent2D {
        self.extent
    }
    pub(crate) fn headers(&self) -> (&[u8], &[u8]) {
        (&self.sps, &self.pps)
    }

    pub(crate) fn encode(
        &mut self,
        nv12: Nv12,
        frame: Frame,
        rate: Rate,
        prefix: Prefix,
        constant_qp: i32,
        dst: &mut [u8],
    ) -> VkResult<usize> {
        let width = self.extent.width as usize;
        let height = self.extent.height as usize;
        let Nv12 { y, uv, stride } = nv12;
        if stride < width
            || stride > i32::MAX as usize
            || y.len() / stride < height
            || uv.len() / stride < height / 2
        {
            return Err(INVALID);
        }
        self.rate
            .configure(&self.codec, self.extent, frame, rate, constant_qp)?;
        let (u, v) = self.chroma.split_at_mut(width * height / 4);
        for ((pair, u), v) in uv
            .chunks_exact(stride)
            .flat_map(|row| row[..width].as_chunks::<2>().0)
            .zip(u.iter_mut())
            .zip(v.iter_mut())
        {
            *u = pair[0];
            *v = pair[1];
        }
        let src = h::SSourcePicture {
            iColorFormat: h::videoFormatI420,
            iPicWidth: width as _,
            iPicHeight: height as _,
            iStride: [stride as _, (width / 2) as _, (width / 2) as _, 0],
            pData: [
                y.as_ptr().cast_mut(),
                u.as_mut_ptr(),
                v.as_mut_ptr(),
                ptr::null_mut(),
            ],
            ..Default::default()
        };
        let raw = self.codec.raw;
        let api = self.codec.api();
        let mut info = h::SFrameBSInfo::default();
        // Synchronous encode; OpenH264 only reads the source planes
        unsafe {
            if matches!(frame, Frame::Idr { .. }) {
                check(api.ForceIntraFrame.unwrap()(raw, true))?;
            }
            check(api.EncodeFrame.unwrap()(raw, &src, &mut info))?;
        }
        let mut written = 0;
        unsafe {
            visit(&info, |kind, nal| {
                if matches!(kind, 1 | 5) {
                    written += self.numbering.slice(frame, nal, &mut dst[written..])?;
                } else if (kind == 14 && prefix == Prefix::Generate) || (kind == 12 && written != 0)
                {
                    let end = written + nal.len();
                    dst.get_mut(written..end)
                        .ok_or(vk::Result::ERROR_NOT_ENOUGH_SPACE_KHR)?
                        .copy_from_slice(nal);
                    written = end;
                }
                Ok(())
            })?
        };
        if written == 0 {
            Err(FAILED)
        } else {
            Ok(written)
        }
    }
}

// OpenH264 owns both arrays; visit before any further calls to the encoder
unsafe fn visit(
    info: &h::SFrameBSInfo,
    mut f: impl FnMut(u8, &[u8]) -> VkResult<()>,
) -> VkResult<()> {
    for layer in &info.sLayerInfo[..info.iLayerNum as usize] {
        let mut data = layer.pBsBuf;
        for i in 0..layer.iNalCount as usize {
            let len = unsafe { *layer.pNalLengthInByte.add(i) } as usize;
            let nal = unsafe { slice::from_raw_parts(data, len) };
            f(nal[4] & 31, nal)?;
            data = data.wrapping_add(len);
        }
    }
    Ok(())
}
