use super::*;
use crate::{profile::Layout, vp9::Decoder};

const EXTENT: vk::Extent2D = vk::Extent2D {
    width: 32,
    height: 24,
};

// Two lossless 32x24 red frames; ffmpeg -c:v libvpx-vp9 -lossless 1, IVF headers removed
pub(super) const KEY: &[u8] = &[
    0x82, 0x49, 0x83, 0x42, 0, 1, 0xf0, 1, 0x76, 0, 0x38, 0x24, 0x1c, 0x18, 0, 0, 0, 0x20, 0, 0,
    0x10, 0xdf, 0xff, 0xff, 0xc8, 0xd7, 0x80, 0, 2, 3, 0xff, 0xff, 0xff, 0x67, 0xe4, 0x0d, 0x5f,
    0xff, 0xff, 0xfe, 0xd9, 0x18, 0, 0,
];
const DELTA: &[u8] = &[
    0x86, 0, 0x40, 0x92, 0x9c, 0, 0x40, 0, 0, 2, 0, 0, 0x43, 0x40,
];

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn vp9_returns_the_whole_damn_nv12_picture_on_submit() -> lye::VkResult<()> {
    vp9_roundtrip(KEY, DELTA, vk::VP9Profile::TYPE_0)
}

#[test]
fn small_pictures_use_the_damn_system_decoder_when_available() -> lye::VkResult<()> {
    let mut decoder = Decoder::new(Layout::Nv12, EXTENT)?;
    if crate::vp9::supports_ten_bit() {
        assert!(matches!(decoder, Decoder::System(_)));
    }
    assert!(decoder.decode(KEY, 255)?.is_some());
    assert!(decoder.decode(DELTA, 1)?.is_some());
    Ok(())
}

#[test]
fn a_bad_packet_discards_the_damn_vp9_references() -> lye::VkResult<()> {
    let mut corrupt = KEY.to_vec();
    corrupt[1] ^= 0x80;
    let mut decoder = Decoder::new(Layout::Nv12, EXTENT)?;
    assert!(decoder.decode(KEY, 255)?.is_some());
    assert!(decoder.decode(&corrupt, 1).is_err());
    assert!(decoder.decode(DELTA, 1).is_err());
    assert!(decoder.decode(KEY, 255)?.is_some());
    assert!(decoder.decode(DELTA, 1)?.is_some());
    Ok(())
}

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn vp9_preserves_the_low_damn_bits_in_p010() -> lye::VkResult<()> {
    // Lossless libvpx-vp9 yuv420p10le; deliberately use values that cannot round-trip via 8 bits
    let key = [
        0x92, 0x49, 0x83, 0x42, 0x00, 0x00, 0xf8, 0x00, 0xbb, 0x00, 0x1c, 0x12, 0x0e, 0x0c, 0x00,
        0x00, 0x00, 0x10, 0x00, 0x00, 0x10, 0xdf, 0xff, 0xff, 0xf2, 0x66, 0xd6, 0x00, 0x00, 0x08,
        0x0f, 0xff, 0xff, 0xff, 0x69, 0x77, 0x06, 0xaf, 0xff, 0xff, 0xff, 0xb7, 0xe9, 0xec, 0x00,
        0x00,
    ];
    let delta = [
        0x96, 0, 0x40, 0x92, 0x9c, 0, 0x40, 0, 0, 2, 0, 0, 0x43, 0x40,
    ];
    let result = vp9_roundtrip(&key, &delta, vk::VP9Profile::TYPE_2);
    if !crate::vp9::supports_ten_bit() {
        assert_eq!(
            result,
            Err(vk::Result::ERROR_VIDEO_PROFILE_FORMAT_NOT_SUPPORTED_KHR)
        );
        return Ok(());
    }
    result
}

fn vp9_roundtrip(key: &[u8], delta: &[u8], id: vk::VP9Profile) -> lye::VkResult<()> {
    let c = Client::new();
    let mut vp9 = vk::VideoDecodeVP9ProfileInfoKHR::default().std_profile(id);
    use vk::VideoComponentBitDepthFlagsKHR as Depth;
    let (depth, bits, format, y_row, uv_row) = match id {
        vk::VP9Profile::TYPE_0 => (
            8,
            Depth::TYPE_8,
            vk::Format::G8_B8R8_2PLANE_420_UNORM,
            vec![81; 32],
            [90, 240].repeat(16),
        ),
        vk::VP9Profile::TYPE_2 => {
            let y = (323u16 << 6).to_le_bytes().repeat(32);
            let uv = [365u16, 957]
                .map(|v| (v << 6).to_le_bytes())
                .concat()
                .repeat(16);
            (
                10,
                Depth::TYPE_10,
                vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16,
                y,
                uv,
            )
        }
        _ => unreachable!(),
    };
    let stride = y_row.len() * 36 / 32;
    let profile = profile(vk::VideoCodecOperationFlagBitsKHR::DECODE_VP9)
        .luma_bit_depth(bits)
        .chroma_bit_depth(bits)
        .push(&mut vp9);
    let mut codec = vk::VideoDecodeVP9CapabilitiesKHR::default();
    let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
    let mut caps = vk::VideoCapabilitiesKHR::default()
        .push(&mut codec)
        .push(&mut decode);
    // SAFETY: resources outlive their submissions; the client owns the loader
    unsafe {
        c.video
            .get_physical_device_video_capabilities(c.physical, &profile, &mut caps)?;
        let expected_max = if crate::vp9::supports_ten_bit() {
            vk::Extent2D {
                width: 8192,
                height: 4352,
            }
        } else {
            vk::Extent2D {
                width: 4096,
                height: 4096,
            }
        };
        assert_eq!(caps.max_coded_extent, expected_max);
        let profiles = [profile];
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
        let formats = vk::PhysicalDeviceVideoFormatInfoKHR::default()
            .image_usage(
                vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR | vk::ImageUsageFlags::TRANSFER_SRC,
            )
            .push(&mut list);
        let mut output = [vk::VideoFormatPropertiesKHR::default()];
        assert_eq!(
            c.video
                .get_physical_device_video_format_properties_len(c.physical, &formats)?,
            1
        );
        c.video
            .get_physical_device_video_format_properties(c.physical, &formats, &mut output)?;
        assert_eq!(output[0].format, format);
        let test = Decode::new(&c, &profile, &caps, format, EXTENT, DecodePath::Transfer)?;
        let dev = &test.dev;
        let cmd = test.cmd;
        // Corrupt the keyframe signature; the query must report failure and reset must permit recovery
        let mut corrupt = key.to_vec();
        corrupt[1] ^= 0x80;
        use vk::QueryResultStatusKHR as Status;
        for (layer, packet, expected) in [
            (0, corrupt.as_slice(), Status::ERROR),
            (0, key, Status::COMPLETE),
            (1, delta, Status::COMPLETE),
        ] {
            let first = layer == 0;
            let resource = vk::VideoPictureResourceInfoKHR::default()
                .coded_extent(EXTENT)
                .image_view_binding(test.view);
            let output = resource.base_array_layer(layer);
            let slot = vk::VideoReferenceSlotInfoKHR::default()
                .slot_index(-1)
                .picture_resource(&output);
            let bound = [
                slot,
                vk::VideoReferenceSlotInfoKHR::default()
                    .slot_index(0)
                    .picture_resource(&resource),
            ];
            let begin = vk::VideoBeginCodingInfoKHR::default()
                .video_session(test.session)
                .reference_slots(&bound[..=layer as usize]);
            let setup = slot.slot_index(layer as i32);
            let color = vk::VP9ColorConfig::default()
                .bit_depth(depth)
                .subsampling_x(1)
                .subsampling_y(1);
            let filter = vk::VP9LoopFilter::default().loop_filter_ref_deltas([1, 0, -1, -1]);
            let standard = vk::DecodeVP9PictureInfo::default()
                .profile(id)
                .frame_type(if first {
                    vk::VP9FrameType::KEY
                } else {
                    vk::VP9FrameType::NON_KEY
                })
                .flags(
                    vk::DecodeVP9PictureInfoFlags::default()
                        .show_frame(1)
                        .frame_parallel_decoding_mode(1)
                        .refresh_frame_context(1),
                )
                .refresh_frame_flags(if first { 255 } else { 1 })
                .color_config(&color)
                .loop_filter(&filter);
            let offset = if first { 18 } else { 10 };
            let mut picture = vk::VideoDecodeVP9PictureInfoKHR::default()
                .std_picture_info(&standard)
                .reference_name_slot_indices(if first { [-1; 3] } else { [0; 3] })
                .compressed_header_offset(offset)
                .tiles_offset(offset + 2);
            let frame = vk::VideoDecodeInfoKHR::default()
                .src_buffer(test.buffer)
                .src_buffer_offset(4)
                .src_buffer_range(packet.len() as u64)
                .dst_picture_resource(output)
                .setup_reference_slot(&setup)
                .reference_slots(&bound[1..1 + layer as usize])
                .push(&mut picture);
            dev.reset_command_pool(test.pool, vk::CommandPoolResetFlags::empty())?;
            dev.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
            dev.cmd_reset_query_pool(cmd, test.query, 0, 1);
            let barrier = vk::ImageMemoryBarrier2::default()
                .image(test.image)
                .subresource_range(test.range.layer_count(1).base_array_layer(layer))
                .dst_stage_mask(vk::PipelineStageFlags2::VIDEO_DECODE_KHR)
                .dst_access_mask(vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR)
                .new_layout(vk::ImageLayout::VIDEO_DECODE_DPB_KHR);
            dev.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&[barrier]),
            );
            test.video.cmd_begin_video_coding(cmd, &begin);
            if first {
                test.video.cmd_control_video_coding(
                    cmd,
                    &vk::VideoCodingControlInfoKHR::default()
                        .flags(vk::VideoCodingControlFlagsKHR::RESET),
                );
            }
            dev.cmd_begin_query(cmd, test.query, 0, vk::QueryControlFlags::empty());
            test.decoder.cmd_decode_video(cmd, &frame);
            dev.cmd_end_query(cmd, test.query, 0);
            test.video
                .cmd_end_video_coding(cmd, &vk::VideoEndCodingInfoKHR::default());
            let barrier = barrier
                .old_layout(vk::ImageLayout::VIDEO_DECODE_DPB_KHR)
                .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .src_stage_mask(vk::PipelineStageFlags2::VIDEO_DECODE_KHR)
                .src_access_mask(vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR)
                .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_READ);
            dev.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&[barrier]),
            );
            let regions = [
                (vk::ImageAspectFlags::PLANE_0, 1, 128),
                (vk::ImageAspectFlags::PLANE_1, 2, 128 + stride as u64 * 24),
            ]
            .map(|(aspect, div, offset)| {
                vk::BufferImageCopy::default()
                    .buffer_offset(offset)
                    .buffer_row_length(36 / div)
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .base_array_layer(layer)
                            .layer_count(1)
                            .aspect_mask(aspect),
                    )
                    .image_extent(vk::Extent3D {
                        width: 32 / div,
                        height: 24 / div,
                        depth: 1,
                    })
            });
            dev.cmd_copy_image_to_buffer(
                cmd,
                test.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                test.buffer,
                &regions,
            );
            let reference = barrier
                .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .new_layout(vk::ImageLayout::VIDEO_DECODE_DPB_KHR)
                .src_stage_mask(vk::PipelineStageFlags2::COPY)
                .src_access_mask(vk::AccessFlags2::TRANSFER_READ)
                .dst_stage_mask(vk::PipelineStageFlags2::VIDEO_DECODE_KHR)
                .dst_access_mask(vk::AccessFlags2::VIDEO_DECODE_READ_KHR);
            dev.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&[reference]),
            );
            assert_eq!(test.submit(packet)?, expected);
            if expected == Status::ERROR {
                continue;
            }
            let pixels = std::slice::from_raw_parts(test.mapped.add(128), stride * 36);
            for (n, row) in pixels.chunks_exact(stride).enumerate() {
                let expected = if n < 24 { &y_row } else { &uv_row };
                let (samples, padding) = row.split_at(expected.len());
                assert_eq!(samples, expected);
                assert!(padding.iter().all(|&b| b == 0xcc));
            }
        }
    }
    Ok(())
}

#[test]
fn a_hidden_keyframe_refreshes_every_damn_slot_implicitly() -> lye::VkResult<()> {
    let mut hidden = KEY.to_vec();
    hidden[0] &= !0x02;
    for mut decoder in [
        Decoder::new(Layout::Nv12, EXTENT)?,
        Decoder::Bundled(sk_vpx_sys::Decoder::new().unwrap()),
    ] {
        for packet in [&hidden[..], &[0x8f]] {
            let Some(crate::memory::Planar::I420 { planes, .. }) = decoder.decode(packet, 0)?
            else {
                panic!("missing I420 picture");
            };
            assert_eq!(planes.map(|plane| plane[0]), [81, 90, 240]);
        }
    }
    Ok(())
}

#[test]
fn vp9_returns_the_damn_hidden_intra_picture_and_preserves_other_slots() -> lye::VkResult<()> {
    // Lossless blue frame; key header rewritten as intra-only refreshing slot 2
    let blue = [
        0x84, 0x89, 0x30, 0x68, 0x40, 0x80, 3, 224, 2, 236, 0, 112, 72, 56, 48, 0, 0, 0, 64, 0, 0,
        16, 223, 255, 255, 231, 57, 64, 0, 1, 1, 255, 255, 255, 237, 145, 128, 53, 127, 255, 255,
        198, 42, 0, 0,
    ];
    for mut decoder in [
        Decoder::new(Layout::Nv12, EXTENT)?,
        Decoder::Bundled(sk_vpx_sys::Decoder::new().unwrap()),
    ] {
        let red = [81, 90, 240];
        let expected = [41, 240, 110];
        for (packet, refresh, color) in [
            (KEY, 255, red),
            (&blue, 1 << 2, expected),
            (&[0x88], 0, red),
            (&[0x8a], 0, expected),
        ] {
            let Some(crate::memory::Planar::I420 { planes, .. }) =
                decoder.decode(packet, refresh)?
            else {
                panic!("missing I420 picture");
            };
            assert_eq!(planes.map(|plane| plane[0]), color);
        }
    }
    Ok(())
}
