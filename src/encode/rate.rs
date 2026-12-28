//! Rate control is session state; a fixed QP arrives with the picture instead

use super::{Codec, Frame, INVALID, check};
use lye::{VkResult, vk};
use openh264_sys2 as h;
use std::ptr;

// OpenH264's GOM_MIN_QP_MODE; lower QPs can exhaust the native single-slice buffer
pub(crate) const MIN_QP: i32 = 12;
pub(crate) const MAX_QP: i32 = 51;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Target {
    pub(super) fps: f32,
    pub(super) bitrate: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Rate<Q = ()> {
    Vbr(Target),
    Cbr(Target),
    FixedQp(Q),
}

impl Default for Rate {
    fn default() -> Self {
        Self::Vbr(Target {
            fps: 30.,
            bitrate: 1_000_000,
        })
    }
}

impl Rate {
    pub unsafe fn read(control: &vk::VideoEncodeRateControlInfoKHR) -> VkResult<Self> {
        use vk::VideoEncodeRateControlModeFlagBitsKHR as Mode;
        match (control.rate_control_mode, control.layer_count) {
            (Mode::DEFAULT, 0) => return Ok(Self::default()),
            (Mode::DISABLED, 0) => return Ok(Self::FixedQp(())),
            (Mode::VBR | Mode::CBR, 1) => (),
            _ => return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT),
        }
        let layer = unsafe { &*control.p_layers };
        let cbr = control.rate_control_mode == Mode::CBR;
        if (cbr && layer.average_bitrate != layer.max_bitrate)
            || layer.frame_rate_numerator == 0
            || layer.frame_rate_denominator == 0
        {
            return Err(INVALID);
        }
        let requested =
            f64::from(layer.frame_rate_numerator) / f64::from(layer.frame_rate_denominator);
        // OpenH264 accepts 1..=60 Hz; preserve the bits per picture outside that clock range
        let fps = requested.clamp(1., 60.);
        let bitrate = (layer.average_bitrate as f64 * fps / requested).round();
        if !(1.0..=f64::from(i32::MAX)).contains(&bitrate) {
            return Err(INVALID);
        }
        let target = Target {
            fps: fps as f32,
            bitrate: bitrate as i32,
        };
        Ok(if cbr {
            Self::Cbr(target)
        } else {
            Self::Vbr(target)
        })
    }
}

enum Change {
    Control(h::RC_MODES),
    Padding(bool),
    Fps(f32),
    Bitrate(i32),
    Qp(i32),
}

impl Rate<i32> {
    fn step(&mut self, frame: Frame, rate: Rate, qp: i32, min_qp: i32) -> VkResult<Vec<Change>> {
        let next = match rate {
            Rate::Vbr(t) => Self::Vbr(t),
            Rate::Cbr(t) => Self::Cbr(t),
            Rate::FixedQp(()) if (min_qp..=MAX_QP).contains(&qp) => Self::FixedQp(qp),
            Rate::FixedQp(()) => return Err(INVALID),
        };
        let mut changes = Vec::new();
        if next == *self {
            return Ok(changes);
        }
        if matches!(next, Self::Cbr(_)) != matches!(self, Self::Cbr(_)) {
            changes.push(Change::Padding(matches!(next, Self::Cbr(_))));
        }
        match next {
            Self::FixedQp(qp) => {
                if !matches!(self, Self::FixedQp(_)) {
                    changes.push(Change::Control(h::RC_OFF_MODE));
                }
                changes.push(Change::Qp(qp));
            }
            Self::Cbr(t) | Self::Vbr(t) => {
                if matches!(self, Self::FixedQp(_)) {
                    // OpenH264 initializes its bitrate model only on an intra picture
                    if !matches!(frame, Frame::Idr { .. }) {
                        return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
                    }
                    changes.push(Change::Control(h::RC_BITRATE_MODE));
                }
                if !matches!(*self, Self::Cbr(old) | Self::Vbr(old) if old.fps == t.fps) {
                    changes.push(Change::Fps(t.fps));
                }
                if !matches!(*self, Self::Cbr(old) | Self::Vbr(old) if old.bitrate == t.bitrate) {
                    changes.push(Change::Bitrate(t.bitrate));
                }
            }
        }
        *self = next;
        Ok(changes)
    }

    pub(super) fn configure(
        &mut self,
        codec: &Codec,
        extent: vk::Extent2D,
        frame: Frame,
        rate: Rate,
        qp: i32,
    ) -> VkResult<()> {
        let mut applied = *self;
        let raw = codec.raw;
        let api = codec.api();
        for change in applied.step(frame, rate, qp, super::min_qp())? {
            let set = |key, value| check(unsafe { api.SetOption.unwrap()(raw, key, value) });
            match change {
                Change::Control(mut mode) => {
                    set(h::ENCODER_OPTION_RC_MODE, ptr::from_mut(&mut mode).cast())?
                }
                Change::Padding(on) => set(
                    h::ENCODER_PADDING_PADDING,
                    ptr::from_mut(&mut i32::from(on)).cast(),
                )?,
                Change::Fps(mut fps) => {
                    set(h::ENCODER_OPTION_FRAME_RATE, ptr::from_mut(&mut fps).cast())?
                }
                Change::Bitrate(bitrate) => {
                    let mut target = h::SBitrateInfo {
                        iLayer: h::SPATIAL_LAYER_ALL,
                        iBitrate: bitrate,
                    };
                    set(h::ENCODER_OPTION_BITRATE, ptr::from_mut(&mut target).cast())?;
                }
                Change::Qp(qp) => {
                    let mut params = h::SEncParamExt::default();
                    let option = h::ENCODER_OPTION_SVC_ENCODE_PARAM_EXT;
                    check(unsafe {
                        api.GetOption.unwrap()(raw, option, ptr::from_mut(&mut params).cast())
                    })?;
                    // GetOption returns padded sizes; restore the visible rect to avoid an encoder reset
                    params.iPicWidth = extent.width as i32;
                    params.iPicHeight = extent.height as i32;
                    let layer = &mut params.sSpatialLayers[0];
                    layer.iVideoWidth = params.iPicWidth;
                    layer.iVideoHeight = params.iPicHeight;
                    layer.iDLayerQp = qp;
                    set(option, ptr::from_mut(&mut params).cast())?;
                }
            }
        }
        *self = applied;
        Ok(())
    }
}
