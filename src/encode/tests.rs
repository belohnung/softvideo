use super::*;
use openh264::{decoder::Decoder, formats::YUVSource};

// Exercise the installed encoder when available; the test decoder also supplies an offline fixture
fn test_library() -> &'static h::DynamicAPI {
    static FIXTURE: h::DynamicAPI = h::DynamicAPI::from_source();
    library().unwrap_or(&FIXTURE)
}

#[test]
fn changing_rate_keeps_the_damn_reference() {
    fn send<T: Send>() {}
    send::<Encoder>();
    let vui = vk::H264SequenceParameterSetVui::default()
        .flags(
            vk::H264SpsVuiFlags::default()
                .video_signal_type_present_flag(1)
                .color_description_present_flag(1)
                .timing_info_present_flag(1)
                .fixed_frame_rate_flag(1),
        )
        .num_units_in_tick(1001)
        .time_scale(120000)
        .video_format(5)
        .colour_primaries(1)
        .transfer_characteristics(1)
        .matrix_coefficients(1);
    let sps = vk::H264SequenceParameterSet::default()
        .flags(
            vk::H264SpsFlags::default()
                .frame_mbs_only_flag(1)
                .frame_cropping_flag(1)
                .vui_parameters_present_flag(1),
        )
        .profile_idc(vk::H264ProfileIdc::BASELINE)
        .chroma_format_idc(vk::H264ChromaFormatIdc::TYPE_420)
        .max_num_ref_frames(1)
        .sequence_parameter_set_vui(&vui)
        .log2_max_frame_num_minus4(12)
        .pic_order_cnt_type(vk::H264PocType::TYPE_0)
        .log2_max_pic_order_cnt_lsb_minus4(4)
        .level_idc(vk::H264LevelIdc::TYPE_3_1)
        .pic_width_in_mbs_minus1(40)
        .pic_height_in_map_units_minus1(22)
        .frame_crop_right_offset(7)
        .frame_crop_bottom_offset(5);
    let mut encoder = unsafe { Encoder::with_library(test_library(), &sps) }.unwrap();
    let extent = encoder.extent();
    assert_eq!((extent.width, extent.height), (642, 358));
    let (sequence, picture) = encoder.headers();
    assert_eq!(&sequence[..8], &[0, 0, 0, 1, 103, 66, 192, 31]);
    let rbsp = h264_reader::rbsp::decode_nal(&sequence[4..]).unwrap();
    let parsed = h264_reader::nal::sps::SeqParameterSet::from_bits(
        h264_reader::rbsp::BitReader::new(&rbsp[..]),
    )
    .unwrap();
    assert_eq!(parsed.log2_max_frame_num(), 16);
    assert_eq!(
        parsed.pic_order_cnt,
        h264_reader::nal::sps::PicOrderCntType::TypeZero {
            log2_max_pic_order_cnt_lsb_minus4: 4
        }
    );
    let timing = parsed
        .vui_parameters
        .unwrap()
        .timing_info
        .expect("requested timing");
    assert_eq!(
        (timing.num_units_in_tick, timing.time_scale),
        (1001, 120000)
    );
    assert!(timing.fixed_frame_rate_flag);
    assert_eq!(picture[4] & 31, 8);
    let mut stream = [sequence, picture].concat();
    let mut decoder = Decoder::new().unwrap();
    let mut dst = vec![0; 65536];
    let mut src = vec![128; 672 * 552];
    let (y, uv) = src.split_at_mut(672 * 368);
    for pair in uv.as_chunks_mut::<2>().0 {
        pair.copy_from_slice(&[80, 160]);
    }
    let input = Nv12 { y, uv, stride: 672 };
    let predicted = Frame::Predicted {
        number: 1,
        order: 2,
    };
    for (frame, bitrate) in [
        (Frame::Idr { id: 0 }, 450000),
        (predicted, 200000),
        (Frame::Idr { id: 1 }, 400000),
    ] {
        let idr = matches!(frame, Frame::Idr { .. });
        let rate = Rate::Vbr(Target {
            bitrate,
            fps: 60000. / 1001.,
        });
        let len = encoder
            .encode(input, frame, rate, Prefix::Omit, 0, &mut dst)
            .unwrap();
        assert_eq!(&dst[..4], &[0, 0, 0, 1]);
        assert_eq!(dst[4] & 31, if idr { 5 } else { 1 });
        assert_eq!(openh264::nal_units(&dst[..len]).count(), 1);
        stream.extend_from_slice(&dst[..len]);
        let decoded = decoder.decode(&stream).unwrap().unwrap();
        assert_eq!(decoded.dimensions(), (642, 358));
        assert!(decoded.u()[0] < 100 && decoded.v()[0] > 140);
        stream.clear();
    }
    assert!(
        encoder
            .encode(
                Nv12 {
                    stride: 641,
                    ..input
                },
                predicted,
                Rate::default(),
                Prefix::Omit,
                0,
                &mut dst
            )
            .is_err()
    );
    assert_eq!(
        encoder.encode(input, predicted, Rate::default(), Prefix::Omit, 0, &mut []),
        Err(vk::Result::ERROR_NOT_ENOUGH_SPACE_KHR)
    );
}

#[test]
fn a_fast_clock_gets_the_same_damn_bits_per_picture() {
    let target = |n, d| {
        let layers = [vk::VideoEncodeRateControlLayerInfoKHR::default()
            .average_bitrate(9_000_000)
            .max_bitrate(12_000_000)
            .frame_rate_numerator(n)
            .frame_rate_denominator(d)];
        let control = vk::VideoEncodeRateControlInfoKHR::default()
            .rate_control_mode(vk::VideoEncodeRateControlModeFlagBitsKHR::VBR)
            .layers(&layers);
        unsafe { Rate::read(&control) }
    };
    assert_eq!(
        target(180, 1),
        Ok(Rate::Vbr(Target {
            fps: 60.,
            bitrate: 3_000_000,
        }))
    );
    assert_eq!(
        target(24_000, 1001),
        Ok(Rate::Vbr(Target {
            fps: 24_000. / 1001.,
            bitrate: 9_000_000,
        }))
    );
    assert_eq!(target(24, 0), Err(INVALID));
    assert_eq!(target(0, 1), Err(INVALID));
}

#[test]
fn main_and_high_decode_with_damn_cbr_padding() {
    use openh264::decoder::{DecodeOptions, Flush};
    let layers = [vk::VideoEncodeRateControlLayerInfoKHR::default()
        .average_bitrate(1_000_000)
        .max_bitrate(1_000_000)
        .frame_rate_numerator(30)
        .frame_rate_denominator(1)];
    let control = vk::VideoEncodeRateControlInfoKHR::default()
        .rate_control_mode(vk::VideoEncodeRateControlModeFlagBitsKHR::CBR)
        .layers(&layers);
    let rate = unsafe { Rate::read(&control) }.unwrap();
    for profile in [vk::H264ProfileIdc::MAIN, vk::H264ProfileIdc::HIGH] {
        let sps = vk::H264SequenceParameterSet::default()
            .flags(vk::H264SpsFlags::default().frame_mbs_only_flag(1))
            .profile_idc(profile)
            .chroma_format_idc(vk::H264ChromaFormatIdc::TYPE_420)
            .max_num_ref_frames(1)
            .log2_max_frame_num_minus4(4)
            .pic_order_cnt_type(vk::H264PocType::TYPE_0)
            .log2_max_pic_order_cnt_lsb_minus4(4)
            .level_idc(vk::H264LevelIdc::TYPE_3_1)
            .pic_width_in_mbs_minus1(19)
            .pic_height_in_map_units_minus1(14);
        let mut encoder = unsafe { Encoder::with_library(test_library(), &sps) }.unwrap();
        let (sequence, picture) = encoder.headers();
        assert_eq!(sequence[5], profile.as_raw() as u8);
        let mut stream = [sequence, picture].concat();
        let mut decoder = Decoder::new().unwrap();
        let mut dst = vec![0; 65536];
        let input = Nv12 {
            y: &[96; 320 * 240],
            uv: &[128; 320 * 120],
            stride: 320,
        };
        let mut pictures = 0;
        let mut bits = 0;
        for number in 0..31 {
            let frame = if number == 0 {
                Frame::Idr { id: 7 }
            } else {
                Frame::Predicted {
                    number,
                    order: 2 * number as i32,
                }
            };
            let target = if number == 30 { Rate::default() } else { rate };
            let len = encoder
                .encode(input, frame, target, Prefix::Omit, 0, &mut dst)
                .unwrap();
            if number == 30 {
                assert_eq!(openh264::nal_units(&dst[..len]).count(), 1);
            } else {
                bits += len * 8;
            }
            stream.extend_from_slice(&dst[..len]);
            let options = DecodeOptions::default().flush_after_decode(Flush::NoFlush);
            if let Some(decoded) = decoder.decode_with_options(&stream, options).unwrap() {
                assert_eq!(decoded.dimensions(), (320, 240));
                assert!(decoded.y()[0].abs_diff(96) < 5);
                pictures += 1;
            }
            stream.clear();
        }
        assert_eq!(pictures + decoder.flush_remaining().unwrap().len(), 31);
        assert!((950_000..=1_050_000).contains(&bits), "{bits}");
    }
}

#[test]
fn level_52_limits_the_whole_damn_frame_as_well_as_each_side() {
    let sps = vk::H264SequenceParameterSet::default()
        .flags(vk::H264SpsFlags::default().frame_mbs_only_flag(1))
        .profile_idc(vk::H264ProfileIdc::HIGH)
        .chroma_format_idc(vk::H264ChromaFormatIdc::TYPE_420)
        .max_num_ref_frames(1)
        .pic_order_cnt_type(vk::H264PocType::TYPE_2)
        .level_idc(vk::H264LevelIdc::TYPE_5_2);
    for (width, height) in [(4096, 2304), (2304, 4096), (3072, 3072)] {
        let params = sps
            .pic_width_in_mbs_minus1(width / 16 - 1)
            .pic_height_in_map_units_minus1(height / 16 - 1);
        let too_tall = params.pic_height_in_map_units_minus1(height / 16);
        assert!(matches!(
            unsafe { Encoder::with_library(test_library(), &too_tall) },
            Err(INVALID)
        ));
        let mut encoder = unsafe { Encoder::with_library(test_library(), &params) }.unwrap();
        let input = vec![128; (width * height * 3 / 2) as usize];
        let (y, uv) = input.split_at((width * height) as usize);
        let mut dst = vec![0; 1024 * 1024];
        let len = encoder
            .encode(
                Nv12 {
                    y,
                    uv,
                    stride: width as usize,
                },
                Frame::Idr { id: 0 },
                Rate::default(),
                Prefix::Omit,
                0,
                &mut dst,
            )
            .unwrap();
        assert_eq!(&dst[..5], &[0, 0, 0, 1, 0x65]);
        let (sequence, picture) = encoder.headers();
        let mut decoder = Decoder::new().unwrap();
        let stream = [sequence, picture, &dst[..len]].concat();
        let frame = decoder.decode(&stream).unwrap().unwrap();
        assert_eq!(frame.dimensions(), (width as usize, height as usize));
        assert_eq!(frame.y()[0], 128);
    }
}

#[test]
fn changing_the_damn_qp_preserves_the_reference_and_crop() {
    use h264_reader::{
        Context,
        nal::{NalHeader, pps::PicParameterSet, slice::SliceHeader, sps::SeqParameterSet},
        rbsp::{BitReader, decode_nal},
    };
    let control = vk::VideoEncodeRateControlInfoKHR::default()
        .rate_control_mode(vk::VideoEncodeRateControlModeFlagBitsKHR::DISABLED);
    let disabled = unsafe { Rate::read(&control) }.unwrap();
    let sps = vk::H264SequenceParameterSet::default()
        .flags(
            vk::H264SpsFlags::default()
                .frame_mbs_only_flag(1)
                .frame_cropping_flag(1),
        )
        .profile_idc(vk::H264ProfileIdc::BASELINE)
        .chroma_format_idc(vk::H264ChromaFormatIdc::TYPE_420)
        .max_num_ref_frames(1)
        .pic_order_cnt_type(vk::H264PocType::TYPE_0)
        .level_idc(vk::H264LevelIdc::TYPE_3_1)
        .pic_width_in_mbs_minus1(7)
        .pic_height_in_map_units_minus1(7)
        .frame_crop_right_offset(1)
        .frame_crop_bottom_offset(3);
    let mut encoder = unsafe { Encoder::with_library(test_library(), &sps) }.unwrap();
    let (sequence, picture) = encoder.headers();
    let mut context = Context::new();
    let data = decode_nal(&sequence[4..]).unwrap();
    context.put_seq_param_set(SeqParameterSet::from_bits(BitReader::new(&data[..])).unwrap());
    let data = decode_nal(&picture[4..]).unwrap();
    context.put_pic_param_set(
        PicParameterSet::from_bits(&context, BitReader::new(&data[..])).unwrap(),
    );
    let mut stream = [sequence, picture].concat();
    let mut decoder = Decoder::new().unwrap();
    let mut dst = vec![0; 65536];
    let mut src = vec![0u8; 128 * 192];
    // High-detail input at the lower QP bound; the compressed slice can exceed the raw frame size
    let mut noise = 1u32;
    for value in &mut src {
        noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
        *value = (noise >> 24) as u8;
    }
    let (y, uv) = src.split_at(128 * 128);
    let input = Nv12 { y, uv, stride: 128 };
    let (min, middle) = match unsafe { test_library().WelsGetCodecVersion() }.uMinor {
        6 => (36, 42),
        7 => (12, 26),
        other => panic!("unexpected OpenH264 2.{other}"),
    };
    assert_eq!(min_qp(), min);
    for qp in [min - 1, 52] {
        assert_eq!(
            encoder.encode(
                input,
                Frame::Idr { id: 0 },
                disabled,
                Prefix::Omit,
                qp,
                &mut dst
            ),
            Err(INVALID)
        );
    }
    for (number, rate, qp) in [
        (0, disabled, min),
        (1, disabled, 51),
        (2, Rate::default(), 0),
        (0, Rate::default(), 0),
        (1, disabled, middle),
        (2, disabled, min),
    ] {
        let frame = if number == 0 {
            Frame::Idr { id: 0 }
        } else {
            Frame::Predicted {
                number,
                order: 2 * number as i32,
            }
        };
        let result = encoder.encode(input, frame, rate, Prefix::Omit, qp, &mut dst);
        if number == 2 && rate == Rate::default() {
            assert_eq!(result, Err(vk::Result::ERROR_FEATURE_NOT_PRESENT));
            continue;
        }
        let len = result.unwrap();
        let payload = decode_nal(&dst[4..len]).unwrap();
        let (header, _, pps) = SliceHeader::from_bits(
            &context,
            &mut BitReader::new(&payload[..]),
            NalHeader::new(dst[4]).unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(header.frame_num, number as u16);
        assert_eq!(header.idr_pic_id.is_some(), number == 0);
        if rate == disabled {
            assert_eq!(26 + pps.pic_init_qp_minus26 + header.slice_qp_delta, qp);
        }
        stream.extend_from_slice(&dst[..len]);
        let decoded = decoder.decode(&stream).unwrap().unwrap();
        assert_eq!(decoded.dimensions(), (126, 122));
        stream.clear();
    }
}

#[test]
fn a_high_contrast_picture_fits_the_damn_single_slice() {
    // OpenH264 2.6 reserves space for emulation prevention within a raw-frame budget
    let sps = vk::H264SequenceParameterSet::default()
        .flags(vk::H264SpsFlags::default().frame_mbs_only_flag(1))
        .profile_idc(vk::H264ProfileIdc::BASELINE)
        .chroma_format_idc(vk::H264ChromaFormatIdc::TYPE_420)
        .max_num_ref_frames(1)
        .pic_order_cnt_type(vk::H264PocType::TYPE_2)
        .level_idc(vk::H264LevelIdc::TYPE_3_1)
        .pic_width_in_mbs_minus1(39)
        .pic_height_in_map_units_minus1(21);
    let mut encoder = unsafe { Encoder::with_library(test_library(), &sps) }.unwrap();
    let mut raw = vec![0; 640 * 352 * 3 / 2];
    let mut noise = 1u32;
    for value in &mut raw {
        noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
        *value = if noise >> 31 == 1 { 255 } else { 0 };
    }
    let (y, uv) = raw.split_at(640 * 352);
    let mut dst = vec![0; raw.len() * 2];
    for (id, rate) in [(0, Rate::FixedQp(())), (1, Rate::default())] {
        let len = encoder
            .encode(
                Nv12 { y, uv, stride: 640 },
                Frame::Idr { id },
                rate,
                Prefix::Omit,
                36,
                &mut dst,
            )
            .unwrap();
        assert_eq!(&dst[..5], &[0, 0, 0, 1, 0x65]);
        assert_eq!(openh264::nal_units(&dst[..len]).count(), 1);
    }
}

#[test]
fn prefix_goes_before_the_damn_slice_only_when_requested() {
    let input = Nv12 {
        y: &[70; 4096],
        uv: &[128; 2048],
        stride: 64,
    };
    for id in [
        vk::H264ProfileIdc::BASELINE,
        vk::H264ProfileIdc::MAIN,
        vk::H264ProfileIdc::HIGH,
    ] {
        let sps = vk::H264SequenceParameterSet::default()
            .flags(vk::H264SpsFlags::default().frame_mbs_only_flag(1))
            .profile_idc(id)
            .chroma_format_idc(vk::H264ChromaFormatIdc::TYPE_420)
            .max_num_ref_frames(1)
            .pic_order_cnt_type(vk::H264PocType::TYPE_2)
            .level_idc(vk::H264LevelIdc::TYPE_3_1)
            .pic_width_in_mbs_minus1(3)
            .pic_height_in_map_units_minus1(3);
        let mut encoder = unsafe { Encoder::with_library(test_library(), &sps) }.unwrap();
        let (sps, pps) = encoder.headers();
        let mut stream = [sps, pps].concat();
        let mut decoder = Decoder::new().unwrap();
        let mut output = [0; 4096];
        for (frame, prefix, expected) in [
            (Frame::Idr { id: 0 }, Prefix::Generate, &[14, 5][..]),
            (
                Frame::Predicted {
                    number: 1,
                    order: 2,
                },
                Prefix::Omit,
                &[1],
            ),
            (
                Frame::Predicted {
                    number: 2,
                    order: 4,
                },
                Prefix::Generate,
                &[14, 1],
            ),
        ] {
            let len = encoder
                .encode(input, frame, Rate::default(), prefix, 0, &mut output)
                .unwrap();
            let kinds: Vec<_> = output[..len]
                .windows(4)
                .filter(|bytes| bytes[..3] == [0, 0, 1])
                .map(|bytes| bytes[3] & 31)
                .collect();
            assert_eq!(kinds, expected);
            stream.extend_from_slice(&output[..len]);
            assert_eq!(
                decoder.decode(&stream).unwrap().unwrap().dimensions(),
                (64, 64)
            );
            stream.clear();
        }
        assert_eq!(
            encoder.encode(
                input,
                Frame::Idr { id: 1 },
                Rate::default(),
                Prefix::Generate,
                0,
                &mut output[..6]
            ),
            Err(vk::Result::ERROR_NOT_ENOUGH_SPACE_KHR)
        );
    }
}
