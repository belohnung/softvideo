//! Preserve Vulkan's frame numbers and picture order in OpenH264's CAVLC stream

use super::{FAILED, INVALID};
use h264_reader::{
    nal::{
        NalHeader, WritableNal,
        sps::{PicOrderCntType, SeqParameterSet, TimingInfo},
    },
    rbsp::{BitRead, BitReader, BitWrite, BitWriter, ByteWriter, decode_nal},
};
use lye::{VkResult, vk};
use std::io::Write;

#[derive(Clone, Copy)]
pub(crate) enum Frame {
    Idr { id: u16 },
    Predicted { number: u32, order: i32 },
}

pub(super) struct Numbering {
    native_bits: u32,
    frame_bits: u32,
    order: PicOrderCntType,
}

impl Numbering {
    pub(super) fn configure(
        nal: &mut Vec<u8>,
        request: SeqParameterSet,
        timing: Option<TimingInfo>,
    ) -> VkResult<Self> {
        let data = decode_nal(&nal[4..]).map_err(|_| FAILED)?;
        let mut sps = SeqParameterSet::from_bits(BitReader::new(&data[..])).map_err(|_| FAILED)?;
        let native_bits = u32::from(sps.log2_max_frame_num());
        if sps.profile_idc != request.profile_idc
            || sps.pic_order_cnt != PicOrderCntType::TypeTwo
            || matches!(request.pic_order_cnt, PicOrderCntType::TypeOne { .. })
        {
            return Err(INVALID);
        }
        sps.log2_max_frame_num_minus4 = request.log2_max_frame_num_minus4;
        sps.pic_order_cnt = request.pic_order_cnt;
        if let Some(timing) = timing {
            sps.vui_parameters.get_or_insert_default().timing_info = Some(timing);
        }
        let header = NalHeader::new(nal[4]).map_err(|_| FAILED)?;
        nal.truncate(4);
        sps.write_with_header(header, nal).map_err(|_| FAILED)?;
        Ok(Self {
            native_bits,
            frame_bits: u32::from(sps.log2_max_frame_num()),
            order: sps.pic_order_cnt,
        })
    }

    pub(super) fn slice(&self, frame: Frame, nal: &[u8], mut dst: &mut [u8]) -> VkResult<usize> {
        let capacity = dst.len();
        let full = |_| vk::Result::ERROR_NOT_ENOUGH_SPACE_KHR;
        dst.write_all(&nal[..5]).map_err(full)?;
        let data = decode_nal(&nal[4..]).map_err(|_| FAILED)?;
        let mut r = BitReader::new(&data[..]);
        let mut w = BitWriter::new(ByteWriter::new(&mut dst));
        for field in ["first_mb_in_slice", "slice_type", "pic_parameter_set_id"] {
            w.write_ue(r.read_ue(field).map_err(|_| FAILED)?)
                .map_err(full)?;
        }
        r.skip(self.native_bits, "frame_num").map_err(|_| FAILED)?;
        let order = match frame {
            Frame::Idr { id } => {
                if nal[4] & 31 != 5 {
                    return Err(FAILED);
                }
                r.read_ue("idr_pic_id").map_err(|_| FAILED)?;
                w.write_var(self.frame_bits, 0u32).map_err(full)?;
                w.write_ue(id.into()).map_err(full)?;
                0
            }
            Frame::Predicted { number, order } => {
                if nal[4] & 31 != 1 || number >= 1 << self.frame_bits {
                    return Err(INVALID);
                }
                w.write_var(self.frame_bits, number).map_err(full)?;
                order as u32
            }
        };
        if let PicOrderCntType::TypeZero {
            log2_max_pic_order_cnt_lsb_minus4,
        } = self.order
        {
            let bits = 4 + u32::from(log2_max_pic_order_cnt_lsb_minus4);
            w.write_var(bits, order & ((1 << bits) - 1)).map_err(full)?;
        }
        // CAVLC has no alignment gap before slice_data; only regenerate rbsp_trailing_bits
        let last = data.iter().rposition(|&b| b != 0).ok_or(FAILED)?;
        let end = last * 8 + 7 - data[last].trailing_zeros() as usize;
        let mut remaining = end.checked_sub(r.bits_read() as usize).ok_or(FAILED)?;
        while remaining != 0 {
            let n = remaining.min(32) as u32;
            let value: u32 = r.read_var(n, "slice_data").map_err(|_| FAILED)?;
            w.write_var(n, value).map_err(full)?;
            remaining -= n as usize;
        }
        w.write_rbsp_trailing_bits().map_err(full)?;
        Ok(capacity - dst.len())
    }
}
