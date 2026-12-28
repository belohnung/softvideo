//! Restore Vulkan H.264 parameter sets; submit one picture in decode order

use crate::h264::{INVALID, sequence};
use h264_reader::{
    nal::{NalHeader, WritableNal},
    rbsp::{BitRead, BitReader, BitWrite, BitWriter, ByteWriter},
};
use lye::{VkResult, vk};
use rust_h264::{
    decoder,
    nal::{NalUnit, NalUnitType, parse_annex_b},
};
use std::collections::HashMap;

#[derive(Default, Clone)]
pub(crate) struct Parameters {
    sps: HashMap<u8, Vec<u8>>,
    pps: HashMap<(u8, u8), Vec<u8>>,
}

impl Parameters {
    /// SAFETY: for POC type 1, each offset array is readable for the declared count
    pub(crate) unsafe fn add(
        &mut self,
        sps: &[vk::H264SequenceParameterSet<'_>],
        pps: &[vk::H264PictureParameterSet<'_>],
    ) -> VkResult<()> {
        let mut updates = Self::default();
        for s in sps {
            let sequence = unsafe { sequence(s)? };
            let mut nal = vec![0, 0, 0, 1];
            sequence
                .write_with_header(NalHeader::new(0x67).map_err(|_| INVALID)?, &mut nal)
                .map_err(|_| INVALID)?;
            updates.sps.insert(s.seq_parameter_set_id, nal);
        }
        for p in pps {
            updates.pps.insert(
                (p.seq_parameter_set_id, p.pic_parameter_set_id),
                picture(p)?,
            );
        }
        self.sps.extend(updates.sps);
        self.pps.extend(updates.pps);
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Decoder {
    inner: decoder::Decoder,
}

impl Decoder {
    pub(crate) fn decode(
        &mut self,
        params: &Parameters,
        sps_id: u8,
        pps_id: u8,
        slices: &[u8],
    ) -> VkResult<decoder::Frame> {
        let error = vk::Result::ERROR_UNKNOWN;
        let sps = params.sps.get(&sps_id).ok_or(error)?;
        let pps = params.pps.get(&(sps_id, pps_id)).ok_or(error)?;
        let nals = parse_annex_b(slices);
        let mut previous = None;
        for nal in &nals {
            match nal.nal_unit_type {
                NalUnitType::Slice | NalUnitType::SliceIdr => (),
                NalUnitType::AccessUnitDelimiter
                | NalUnitType::Sei
                | NalUnitType::FillerData
                | NalUnitType::EndOfSequence
                | NalUnitType::EndOfStream => continue,
                // Never let in-band SPS/PPS override validated Vulkan parameters
                _ => return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT),
            }
            let mut bits = BitReader::new(&nal.rbsp[..]);
            let first = bits.read_ue("first_mb_in_slice").map_err(|_| INVALID)?;
            if previous.map_or(first != 0, |prev| first <= prev) {
                return Err(INVALID);
            }
            previous = Some(first);
            let kind = bits.read_ue("slice_type").map_err(|_| INVALID)?;
            if !matches!(kind, 0..=2 | 5..=7) {
                return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
            }
            if bits.read_ue("pic_parameter_set_id").map_err(|_| INVALID)? != u32::from(pps_id) {
                return Err(INVALID);
            }
        }
        if previous.is_none() {
            return Err(INVALID);
        }
        let picture = NalUnit {
            nal_ref_idc: 3,
            nal_unit_type: NalUnitType::Pps,
            rbsp: pps.as_slice().into(),
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for nal in parse_annex_b(sps).iter().chain([&picture]).chain(&nals) {
                if self.inner.decode_nal(nal).map_err(|_| error)?.is_some() {
                    return Err(INVALID);
                }
            }
            // Flush after all slices; retains DPB and returns separate fields at half height
            self.inner.flush().ok_or(error)
        }))
        .unwrap_or(Err(error));
        if result.is_err() {
            self.inner = decoder::Decoder::new();
        }
        result
    }
}

fn picture(p: &vk::H264PictureParameterSet<'_>) -> VkResult<Vec<u8>> {
    let f = p.flags;
    if f.get_pic_scaling_matrix_present_flag() != 0 || f.get_redundant_pic_cnt_present_flag() != 0 {
        return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
    }
    let weighted = p.weighted_bipred_idc.as_raw();
    if !(0..=2).contains(&weighted)
        || p.seq_parameter_set_id > 31
        || p.num_ref_idx_l0_default_active_minus1 > 31
        || p.num_ref_idx_l1_default_active_minus1 > 31
        || !(-26..=25).contains(&p.pic_init_qp_minus26)
        || !(-26..=25).contains(&p.pic_init_qs_minus26)
        || !(-12..=12).contains(&p.chroma_qp_index_offset)
        || !(-12..=12).contains(&p.second_chroma_qp_index_offset)
    {
        return Err(INVALID);
    }
    // Raw RBSP goes straight to NalUnit; no Annex B escaping needed
    let mut nal = Vec::new();
    let mut bits = BitWriter::new(ByteWriter::new(&mut nal));
    // h264-reader provides a full writer only for sequence parameters
    let mut write = || -> std::io::Result<()> {
        bits.write_ue(p.pic_parameter_set_id.into())?;
        bits.write_ue(p.seq_parameter_set_id.into())?;
        bits.write_bit(f.get_entropy_coding_mode_flag() != 0)?;
        bits.write_bit(f.get_bottom_field_pic_order_in_frame_present_flag() != 0)?;
        bits.write_ue(0)?; // one slice group
        bits.write_ue(p.num_ref_idx_l0_default_active_minus1.into())?;
        bits.write_ue(p.num_ref_idx_l1_default_active_minus1.into())?;
        bits.write_bit(f.get_weighted_pred_flag() != 0)?;
        bits.write::<2, _>(weighted as u8)?;
        bits.write_se(p.pic_init_qp_minus26.into())?;
        bits.write_se(p.pic_init_qs_minus26.into())?;
        bits.write_se(p.chroma_qp_index_offset.into())?;
        bits.write_bit(f.get_deblocking_filter_control_present_flag() != 0)?;
        bits.write_bit(f.get_constrained_intra_pred_flag() != 0)?;
        bits.write_bit(false)?; // no redundant pictures
        if f.get_transform_8x8_mode_flag() != 0
            || p.second_chroma_qp_index_offset != p.chroma_qp_index_offset
        {
            bits.write_bit(f.get_transform_8x8_mode_flag() != 0)?;
            bits.write_bit(false)?; // no scaling matrix
            bits.write_se(p.second_chroma_qp_index_offset.into())?;
        }
        bits.write_rbsp_trailing_bits()
    };
    write().map_err(|_| INVALID)?;
    Ok(nal)
}

#[cfg(test)]
mod tests;
