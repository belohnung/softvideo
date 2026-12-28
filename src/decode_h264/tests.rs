use super::*;

#[test]
fn decodes_idr_and_p_without_a_damn_frame_of_delay() {
    fn require_send<T: Send>() {}
    require_send::<Decoder>();
    // x264 ultrafast, two solid red 32x24 frames
    let idr = [
        0, 0, 1, 0x65, 0x88, 0x84, 0x3a, 0x11, 0x8a, 0, 2, 0x18, 0xf1, 0xc0, 0, 0x40, 0xf6, 0x38,
        0, 8, 0x79, 0x49, 0xd7, 0x5e, 0, 0,
    ];
    let predicted = [0, 0, 0, 1, 0x41, 0x9a, 0x20, 0x26, 0x8b];
    let s = vk::H264SequenceParameterSet {
        flags: vk::H264SpsFlags::default()
            .constraint_set0_flag(1)
            .constraint_set1_flag(1)
            .frame_mbs_only_flag(1)
            .direct_8x8_inference_flag(1)
            .frame_cropping_flag(1),
        profile_idc: vk::H264ProfileIdc::BASELINE,
        level_idc: vk::H264LevelIdc::TYPE_1_0,
        chroma_format_idc: vk::H264ChromaFormatIdc::TYPE_420,
        pic_order_cnt_type: vk::H264PocType::TYPE_2,
        max_num_ref_frames: 1,
        pic_width_in_mbs_minus1: 1,
        pic_height_in_map_units_minus1: 1,
        frame_crop_bottom_offset: 4,
        ..Default::default()
    };
    let p = vk::H264PictureParameterSet {
        flags: vk::H264PpsFlags::default().deblocking_filter_control_present_flag(1),
        pic_init_qp_minus26: -3,
        ..Default::default()
    };
    let mut params = Parameters::default();
    unsafe { params.add(&[s], &[p]).unwrap() };
    let mut decoder = Decoder::default();
    assert!(decoder.decode(&params, 0, 1, &idr).is_err());
    for slices in [&idr[..], &predicted[..]] {
        let frame = decoder.decode(&params, 0, 0, slices).unwrap();
        assert_eq!((frame.width, frame.height), (32, 24));
        assert_eq!((frame.y[0], frame.u[0], frame.v[0]), (81, 90, 240));
    }
}

#[test]
fn picture_order_offsets_survive_damn_start_code_escaping() {
    let offsets = [1 << 23, -5];
    let sps = vk::H264SequenceParameterSet::default()
        .profile_idc(vk::H264ProfileIdc::BASELINE)
        .chroma_format_idc(vk::H264ChromaFormatIdc::TYPE_420)
        .flags(vk::H264SpsFlags::default().frame_mbs_only_flag(1))
        .pic_order_cnt_type(vk::H264PocType::TYPE_1)
        .offset_for_ref_frame(&offsets);
    let mut params = Parameters::default();
    unsafe { params.add(&[sps], &[]).unwrap() };
    let nal = &params.sps[&0][4..];
    assert!(nal.windows(3).any(|w| w == [0, 0, 3]));
    let data = h264_reader::rbsp::decode_nal(nal).unwrap();
    let parsed = h264_reader::nal::sps::SeqParameterSet::from_bits(
        h264_reader::rbsp::BitReader::new(&data[..]),
    )
    .unwrap();
    let h264_reader::nal::sps::PicOrderCntType::TypeOne {
        offsets_for_ref_frame,
        ..
    } = parsed.pic_order_cnt
    else {
        panic!("expected POC type 1")
    };
    assert_eq!(offsets_for_ref_frame, offsets);
}

// FFmpeg libx264; 64x64 gray/yuv420p; Y=40+25*N+10*(row%2), U=90, V=180
// aud=1:bframes=2:b-adapt=0:scenecut=0:slices=2:ref=1[:tff=1]; filter_units=pass_types=1|5|9
#[test]
fn damn_cabac_b_pictures_arrive_in_decode_order_with_both_slices() {
    for (stream, high, fields, mono) in [
        (&include_bytes!("main.h264")[..], false, false, false),
        (include_bytes!("high.h264"), true, false, false),
        (include_bytes!("main_fields.h264"), false, true, false),
        (include_bytes!("interlaced.h264"), true, true, false),
        (include_bytes!("mono.h264"), true, false, true),
        (include_bytes!("mono_fields.h264"), true, true, true),
    ] {
        let s = vk::H264SequenceParameterSet {
            flags: vk::H264SpsFlags::default()
                .frame_mbs_only_flag((!fields).into())
                .mb_adaptive_frame_field_flag(fields.into())
                .direct_8x8_inference_flag(1),
            profile_idc: if high {
                vk::H264ProfileIdc::HIGH
            } else {
                vk::H264ProfileIdc::MAIN
            },
            chroma_format_idc: if mono {
                vk::H264ChromaFormatIdc::MONOCHROME
            } else {
                vk::H264ChromaFormatIdc::TYPE_420
            },
            log2_max_pic_order_cnt_lsb_minus4: 2,
            max_num_ref_frames: 4,
            pic_width_in_mbs_minus1: 3,
            pic_height_in_map_units_minus1: if fields { 1 } else { 3 },
            ..Default::default()
        };
        let p = vk::H264PictureParameterSet {
            flags: vk::H264PpsFlags::default()
                .entropy_coding_mode_flag(1)
                .bottom_field_pic_order_in_frame_present_flag(fields.into())
                .weighted_pred_flag((!fields).into())
                .transform_8x8_mode_flag(high.into())
                .deblocking_filter_control_present_flag(1),
            weighted_bipred_idc: vk::H264WeightedBipredIdc::IMPLICIT,
            pic_init_qp_minus26: -3,
            chroma_qp_index_offset: -2,
            second_chroma_qp_index_offset: -2,
            ..Default::default()
        };
        let mut params = Parameters::default();
        unsafe { params.add(&[s], &[p]).unwrap() };
        let mut decoder = Decoder::default();
        let starts: Vec<_> = stream
            .windows(5)
            .enumerate()
            .filter_map(|(i, w)| (w == [0, 0, 0, 1, 9]).then_some(i))
            .chain([stream.len()])
            .collect();
        assert_eq!(starts.len(), 5);
        for (pair, index) in starts.windows(2).zip([0usize, 3, 1, 2]) {
            let frame = decoder
                .decode(&params, 0, 0, &stream[pair[0]..pair[1]])
                .unwrap();
            assert_eq!((frame.width, frame.height), (64, 64));
            assert_eq!(frame.pic_order_cnt, index as i32 * 2);
            // FFmpeg decoded samples in display order
            let expected = if fields {
                [(40, 50), (65, 75), (90, 100), (115, 125)]
            } else if high {
                [(39, 49), (64, 74), (89, 99), (114, 124)]
            } else {
                [(41, 52), (67, 76), (93, 101), (119, 126)]
            };
            for i in [0, 32 * 64] {
                assert_eq!(
                    (frame.y[i], frame.y[i + 64]),
                    expected[index],
                    "high={high} fields={fields} mono={mono} index={index} row={}",
                    i / 64
                );
                assert_eq!(
                    (frame.u[i / 4], frame.v[i / 4]),
                    if mono { (128, 128) } else { (90, 180) }
                );
            }
        }
    }
}

#[test]
fn separate_damn_fields_flush_at_half_height() {
    let s = vk::H264SequenceParameterSet::default()
        .profile_idc(vk::H264ProfileIdc::MAIN)
        .chroma_format_idc(vk::H264ChromaFormatIdc::TYPE_420)
        .flags(vk::H264SpsFlags::default().direct_8x8_inference_flag(1))
        .max_num_ref_frames(1)
        .pic_order_cnt_type(vk::H264PocType::TYPE_2);
    let mut params = Parameters::default();
    unsafe { params.add(&[s], &[Default::default()]).unwrap() };
    let mut decoder = Decoder::default();
    // One I_PCM macroblock per field; IDR top then non-IDR bottom
    for (header, y) in [
        ([0x65, 0xb8, 0x52, 0x1a], 47),
        ([0x41, 0xb8, 0x68, 0x68], 81),
    ] {
        let mut data = vec![0, 0, 1];
        data.extend(header);
        data.extend([y; 256]);
        data.extend([128; 128]);
        data.push(0x80);
        let frame = decoder.decode(&params, 0, 0, &data).unwrap();
        assert_eq!((frame.width, frame.height), (16, 16));
        assert_eq!(frame.y, [y; 256]);
    }
}

#[test]
fn reject_oversized_damn_interlaced_maps_and_custom_scaling() {
    let mut s = vk::H264SequenceParameterSet::default()
        .profile_idc(vk::H264ProfileIdc::HIGH)
        .pic_width_in_mbs_minus1(255)
        .pic_height_in_map_units_minus1(127);
    assert_eq!(
        unsafe { sequence(&s) }.unwrap().pixel_dimensions().unwrap(),
        (4096, 4096)
    );
    s.pic_height_in_map_units_minus1 += 1;
    assert_eq!(unsafe { sequence(&s) }.unwrap_err(), INVALID);
    let p = vk::H264PictureParameterSet::default()
        .flags(vk::H264PpsFlags::default().pic_scaling_matrix_present_flag(1));
    assert_eq!(
        picture(&p).unwrap_err(),
        vk::Result::ERROR_FEATURE_NOT_PRESENT
    );
}
