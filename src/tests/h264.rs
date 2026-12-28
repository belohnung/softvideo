use super::*;

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn each_damn_field_reaches_both_output_and_reference() -> lye::VkResult<()> {
    let c = Client::new();
    let mut codec = vk::VideoDecodeH264ProfileInfoKHR::default()
        .std_profile_idc(vk::H264ProfileIdc::MAIN)
        .picture_layout(vk::VideoDecodeH264PictureLayoutFlagBitsKHR::INTERLACED_INTERLEAVED_LINES);
    let profile = profile(vk::VideoCodecOperationFlagBitsKHR::DECODE_H264).push(&mut codec);
    let mut codec_caps = vk::VideoDecodeH264CapabilitiesKHR::default();
    let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
    let mut caps = vk::VideoCapabilitiesKHR::default()
        .push(&mut codec_caps)
        .push(&mut decode);
    let extent = vk::Extent2D {
        width: 32,
        height: 32,
    };
    let format = vk::Format::G8_B8R8_2PLANE_420_UNORM;
    unsafe {
        c.video
            .get_physical_device_video_capabilities(c.physical, &profile, &mut caps)?;
        let test = Decode::new(&c, &profile, &caps, format, extent, DecodePath::Transfer)?;
        let dev = &test.dev;
        let cmd = test.cmd;
        let sequence = [vk::H264SequenceParameterSet::default()
            .profile_idc(vk::H264ProfileIdc::MAIN)
            .level_idc(vk::H264LevelIdc::TYPE_2_1)
            .chroma_format_idc(vk::H264ChromaFormatIdc::TYPE_420)
            .pic_width_in_mbs_minus1(1)
            .flags(vk::H264SpsFlags::default().direct_8x8_inference_flag(1))
            .max_num_ref_frames(1)
            .pic_order_cnt_type(vk::H264PocType::TYPE_2)];
        let pictures = [vk::H264PictureParameterSet::default()];
        let sets = vk::VideoDecodeH264SessionParametersAddInfoKHR::default()
            .std_sp_ss(&sequence)
            .std_pp_ss(&pictures);
        let mut info = vk::VideoDecodeH264SessionParametersCreateInfoKHR::default()
            .max_std_sps_count(1)
            .max_std_pps_count(1)
            .parameters_add_info(&sets);
        let params = test.video.create_video_session_parameters(
            &vk::VideoSessionParametersCreateInfoKHR::default()
                .video_session(test.session)
                .push(&mut info),
            None,
        )?;
        let output = vk::VideoPictureResourceInfoKHR::default()
            .coded_extent(extent)
            .image_view_binding(test.view);
        let reference = output.base_array_layer(1);
        for (bottom, header, y, u, v) in [
            (0, [0x65, 0xb8, 0x52, 0x1a], 47, 105, 134),
            (1, [0x41, 0xb8, 0x68, 0x68], 81, 90, 240),
        ] {
            // Two I_PCM macroblocks; top IDR field followed by the complementary bottom field
            let mut packet = vec![0, 0, 1];
            packet.extend(header);
            for i in 0..2 {
                if i == 1 {
                    packet.extend([0x0d, 0]);
                }
                packet.extend([y; 256]);
                packet.extend([u; 64]);
                packet.extend([v; 64]);
            }
            packet.push(0x80);
            let standard = vk::DecodeH264PictureInfo::default().flags(
                vk::DecodeH264PictureInfoFlags::default()
                    .field_pic_flag(1)
                    .bottom_field_flag(bottom)
                    .is_reference(1)
                    .is_intra(1)
                    .idr_pic_flag(1 - bottom),
            );
            let mut picture = vk::VideoDecodeH264PictureInfoKHR::default()
                .std_picture_info(&standard)
                .slice_offsets(&[0]);
            let slot = vk::VideoReferenceSlotInfoKHR::default().picture_resource(&reference);
            let slots = [slot.slot_index(bottom as i32 - 1)];
            let begin = vk::VideoBeginCodingInfoKHR::default()
                .video_session(test.session)
                .video_session_parameters(params)
                .reference_slots(&slots);
            let field = vk::DecodeH264ReferenceInfo::default().flags(
                vk::DecodeH264ReferenceInfoFlags::default()
                    .top_field_flag(1 - bottom)
                    .bottom_field_flag(bottom),
            );
            let mut dpb = vk::VideoDecodeH264DpbSlotInfoKHR::default().std_reference_info(&field);
            let setup = slot.slot_index(0).push(&mut dpb);
            let frame = vk::VideoDecodeInfoKHR::default()
                .src_buffer(test.buffer)
                .src_buffer_offset(4)
                .src_buffer_range(packet.len() as u64)
                .dst_picture_resource(output)
                .setup_reference_slot(&setup)
                .push(&mut picture);
            dev.reset_command_pool(test.pool, vk::CommandPoolResetFlags::empty())?;
            dev.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
            dev.cmd_reset_query_pool(cmd, test.query, 0, 1);
            let layouts = [
                vk::ImageLayout::VIDEO_DECODE_DST_KHR,
                vk::ImageLayout::VIDEO_DECODE_DPB_KHR,
            ];
            let barriers = [0, 1].map(|n| {
                vk::ImageMemoryBarrier2::default()
                    .image(test.image)
                    .subresource_range(test.range.layer_count(1).base_array_layer(n))
                    .old_layout(if bottom == 0 {
                        vk::ImageLayout::UNDEFINED
                    } else {
                        layouts[n as usize]
                    })
                    .new_layout(layouts[n as usize])
                    .src_stage_mask(vk::PipelineStageFlags2::VIDEO_DECODE_KHR)
                    .src_access_mask(vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR)
                    .dst_stage_mask(vk::PipelineStageFlags2::VIDEO_DECODE_KHR)
                    .dst_access_mask(vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR)
            });
            dev.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&barriers),
            );
            test.video.cmd_begin_video_coding(cmd, &begin);
            if bottom == 0 {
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
            if bottom == 1 {
                let barriers = barriers.map(|b| {
                    b.old_layout(b.new_layout)
                        .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                        .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
                });
                dev.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&barriers),
                );
                let planes = [
                    (vk::ImageAspectFlags::PLANE_0, 32, 1024),
                    (vk::ImageAspectFlags::PLANE_1, 16, 3072),
                ]
                .map(|(aspect, side, offset)| {
                    vk::BufferImageCopy::default()
                        .buffer_offset(offset)
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(aspect)
                                .layer_count(2),
                        )
                        .image_extent(vk::Extent3D {
                            width: side,
                            height: side,
                            depth: 1,
                        })
                });
                dev.cmd_copy_image_to_buffer(
                    cmd,
                    test.image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    test.buffer,
                    &planes,
                );
            }
            assert_eq!(test.submit(&packet)?, vk::QueryResultStatusKHR::COMPLETE);
        }
        test.video.destroy_video_session_parameters(params, None);
        let pixels = std::slice::from_raw_parts(test.mapped.add(1024), 3072);
        let (luma, chroma) = pixels.split_at(2048);
        for [top, bottom] in luma.as_chunks::<32>().0.as_chunks::<2>().0 {
            assert_eq!(top, &[47; 32]);
            assert_eq!(bottom, &[81; 32]);
        }
        for [top, bottom] in chroma.as_chunks::<32>().0.as_chunks::<2>().0 {
            assert_eq!(top.as_chunks::<2>().0, &[[105, 134]; 16]);
            assert_eq!(bottom.as_chunks::<2>().0, &[[90, 240]; 16]);
        }
    }
    Ok(())
}
