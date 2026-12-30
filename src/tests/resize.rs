use super::{Client, Decode, DecodePath, profile, vp9::KEY};
use lye::{TaggedStructure, vk};

const EXTENT: vk::Extent2D = vk::Extent2D {
    width: 32,
    height: 24,
};
const FORMAT: vk::Format = vk::Format::G8_B8R8_2PLANE_420_UNORM;

fn record_key(c: &Client) -> lye::VkResult<Decode<'_>> {
    let mut vp9 = vk::VideoDecodeVP9ProfileInfoKHR::default().std_profile(vk::VP9Profile::TYPE_0);
    let profile = profile(vk::VideoCodecOperationFlagBitsKHR::DECODE_VP9).push(&mut vp9);
    let mut codec = vk::VideoDecodeVP9CapabilitiesKHR::default();
    let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
    let mut caps = vk::VideoCapabilitiesKHR::default()
        .push(&mut codec)
        .push(&mut decode);
    unsafe {
        c.video
            .get_physical_device_video_capabilities(c.physical, &profile, &mut caps)?;
        let test = Decode::new(c, &profile, &caps, FORMAT, EXTENT, DecodePath::Compute)?;
        let dev = &test.dev;
        let cmd = test.cmd;
        let output = vk::VideoPictureResourceInfoKHR::default()
            .coded_extent(EXTENT)
            .image_view_binding(test.view);
        let slot = vk::VideoReferenceSlotInfoKHR::default()
            .slot_index(-1)
            .picture_resource(&output);

        let bound = [slot];
        let begin = vk::VideoBeginCodingInfoKHR::default()
            .video_session(test.session)
            .reference_slots(&bound);
        let setup = slot.slot_index(0);
        let color = vk::VP9ColorConfig::default()
            .bit_depth(8)
            .subsampling_x(1)
            .subsampling_y(1);
        let filter = vk::VP9LoopFilter::default().loop_filter_ref_deltas([1, 0, -1, -1]);
        let standard = vk::DecodeVP9PictureInfo::default()
            .profile(vk::VP9Profile::TYPE_0)
            .frame_type(vk::VP9FrameType::KEY)
            .flags(
                vk::DecodeVP9PictureInfoFlags::default()
                    .show_frame(1)
                    .frame_parallel_decoding_mode(1)
                    .refresh_frame_context(1),
            )
            .refresh_frame_flags(255)
            .color_config(&color)
            .loop_filter(&filter);

        let mut picture = vk::VideoDecodeVP9PictureInfoKHR::default()
            .std_picture_info(&standard)
            .reference_name_slot_indices([-1; 3])
            .compressed_header_offset(18)
            .tiles_offset(20);
        let frame = vk::VideoDecodeInfoKHR::default()
            .src_buffer(test.buffer)
            .src_buffer_offset(4)
            .src_buffer_range(KEY.len() as u64)
            .dst_picture_resource(output)
            .setup_reference_slot(&setup)
            .push(&mut picture);

        dev.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
        dev.cmd_reset_query_pool(cmd, test.query, 0, 1);
        let barrier = vk::ImageMemoryBarrier2::default()
            .image(test.image)
            .subresource_range(test.range.layer_count(1))
            .dst_stage_mask(vk::PipelineStageFlags2::VIDEO_DECODE_KHR)
            .dst_access_mask(vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR)
            .new_layout(vk::ImageLayout::VIDEO_DECODE_DPB_KHR);
        dev.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&[barrier]),
        );
        test.video.cmd_begin_video_coding(cmd, &begin);
        test.video.cmd_control_video_coding(
            cmd,
            &vk::VideoCodingControlInfoKHR::default().flags(vk::VideoCodingControlFlagsKHR::RESET),
        );
        dev.cmd_begin_query(cmd, test.query, 0, vk::QueryControlFlags::empty());
        test.decoder.cmd_decode_video(cmd, &frame);
        dev.cmd_end_query(cmd, test.query, 0);
        test.video
            .cmd_end_video_coding(cmd, &vk::VideoEndCodingInfoKHR::default());
        let barrier = barrier
            .old_layout(vk::ImageLayout::VIDEO_DECODE_DPB_KHR)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_stage_mask(vk::PipelineStageFlags2::VIDEO_DECODE_KHR)
            .src_access_mask(vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR)
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(vk::AccessFlags2::SHADER_READ);
        dev.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&[barrier]),
        );

        dev.cmd_copy_query_pool_results(
            cmd,
            test.query,
            0,
            1,
            test.buffer,
            128,
            4,
            vk::QueryResultFlags::WITH_STATUS_KHR | vk::QueryResultFlags::WAIT,
        );
        dev.end_command_buffer(cmd)?;
        Ok(test)
    }
}

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn legacy_decode_waits_for_both_damn_semaphores() -> lye::VkResult<()> {
    let c = Client::new();
    let test = record_key(&c)?;
    let dev = &test.dev;
    unsafe {
        let binary = dev.create_semaphore(&Default::default(), None)?;
        let mut ty =
            vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let timeline =
            dev.create_semaphore(&vk::SemaphoreCreateInfo::default().push(&mut ty), None)?;
        let semaphores = [binary, timeline];
        let commands = [test.cmd];
        let mut points = vk::TimelineSemaphoreSubmitInfo::default()
            .wait_semaphore_values(&[0, 7])
            .signal_semaphore_values(&[8]);
        let submits = [
            vk::SubmitInfo::default().signal_semaphores(&semaphores[..1]),
            vk::SubmitInfo::default()
                .wait_semaphores(&semaphores)
                .wait_dst_stage_mask(&[vk::PipelineStageFlags::ALL_COMMANDS; 2])
                .command_buffers(&commands)
                .signal_semaphores(&semaphores[1..])
                .push(&mut points),
        ];
        test.mapped.write_bytes(0xcc, 4096);
        dev.queue_submit(test.queue, &submits, test.fence)?;
        assert!(!dev.get_fence_status(test.fence)?);
        test.mapped
            .add(4)
            .copy_from_nonoverlapping(KEY.as_ptr(), KEY.len());
        dev.signal_semaphore(
            &vk::SemaphoreSignalInfo::default()
                .semaphore(timeline)
                .value(7),
        )?;
        dev.wait_for_fences(&[test.fence], true, u64::MAX)?;
        // Lavapipe signals the fence before the timeline, so the fence alone doesn't promise the 8
        dev.wait_semaphores(
            &vk::SemaphoreWaitInfo::default()
                .semaphores(&semaphores[1..])
                .values(&[8]),
            u64::MAX,
        )?;
        assert_eq!(
            test.mapped.add(128).cast::<i32>().read_unaligned(),
            vk::QueryResultStatusKHR::COMPLETE.as_raw()
        );
        dev.destroy_semaphore(timeline, None);
        dev.destroy_semaphore(binary, None);
    }
    Ok(())
}

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe and glslc"]
fn the_damn_decoder_feeds_real_compute() -> lye::VkResult<()> {
    use vk::{ImageAspectFlags as Aspect, ImageLayout as Layout, PipelineStageFlags2 as Stage};
    let shader = std::process::Command::new("glslc")
        .args(["src/tests/resize.comp", "-o", "-"])
        .output()
        .expect("run glslc");
    assert!(
        shader.status.success(),
        "{}",
        String::from_utf8_lossy(&shader.stderr)
    );
    let code: Vec<_> = shader
        .stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| u32::from_le_bytes(*bytes))
        .collect();
    let c = Client::new();
    let test = record_key(&c)?;
    // SAFETY: resources outlive the final fence; readback and packet ranges are disjoint
    unsafe {
        let dev = &test.dev;
        let cmds = dev.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(test.pool)
                .command_buffer_count(2),
        )?;
        let (compute, copy) = (cmds[0], cmds[1]);
        let small = dev.create_image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(FORMAT)
                .flags(vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE)
                .usage(vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC)
                .extent(vk::Extent3D {
                    width: 16,
                    height: 12,
                    depth: 1,
                })
                .samples(vk::SampleCountFlagBits::TYPE_1)
                .mip_levels(1)
                .array_layers(1),
            None,
        )?;
        let req = dev.get_image_memory_requirements(small);
        let memory = dev.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(req.memory_type_bits.trailing_zeros()),
            None,
        )?;
        dev.bind_image_memory(small, memory, 0)?;
        let range = test.range.layer_count(1);
        let mut images = Vec::new();
        for image in [test.image, small] {
            for (aspect, format) in [
                (Aspect::PLANE_0, vk::Format::R8_UNORM),
                (Aspect::PLANE_1, vk::Format::R8G8_UNORM),
            ] {
                let mut usage =
                    vk::ImageViewUsageCreateInfo::default().usage(vk::ImageUsageFlags::STORAGE);
                let view = dev.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(format)
                        .subresource_range(range.aspect_mask(aspect))
                        .push(&mut usage),
                    None,
                )?;
                images.push(
                    vk::DescriptorImageInfo::default()
                        .image_view(view)
                        .image_layout(Layout::GENERAL),
                );
            }
        }
        let storage = vk::DescriptorType::STORAGE_IMAGE;
        let bindings = [0, 1, 2, 3].map(|i| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(i)
                .descriptor_type(storage)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        });
        let set_layout = dev.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
            None,
        )?;
        let pool = dev.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&[vk::DescriptorPoolSize::default()
                    .ty(storage)
                    .descriptor_count(4)]),
            None,
        )?;
        let sets = dev.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(pool)
                .set_layouts(&[set_layout]),
        )?;
        dev.update_descriptor_sets(
            &[vk::WriteDescriptorSet::default()
                .dst_set(sets[0])
                .descriptor_type(storage)
                .image_info(&images)],
            &[],
        );
        let layout = dev.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout]),
            None,
        )?;
        let module =
            dev.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?;
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlagBits::COMPUTE)
            .module(module)
            .name(c"main");
        let pipeline = dev
            .create_compute_pipelines(
                vk::PipelineCache::null(),
                &[vk::ComputePipelineCreateInfo::default()
                    .layout(layout)
                    .stage(stage)],
                None,
            )
            .map_err(|(_, err)| err)?[0];
        dev.begin_command_buffer(compute, &vk::CommandBufferBeginInfo::default())?;
        let barrier = vk::ImageMemoryBarrier2::default()
            .image(small)
            .subresource_range(range)
            .new_layout(Layout::GENERAL)
            .dst_stage_mask(Stage::COMPUTE_SHADER)
            .dst_access_mask(vk::AccessFlags2::SHADER_WRITE);
        dev.cmd_pipeline_barrier2(
            compute,
            &vk::DependencyInfo::default().image_memory_barriers(&[barrier]),
        );
        dev.cmd_bind_pipeline(compute, vk::PipelineBindPoint::COMPUTE, pipeline);
        dev.cmd_bind_descriptor_sets(
            compute,
            vk::PipelineBindPoint::COMPUTE,
            layout,
            0,
            &sets,
            &[],
        );
        dev.cmd_dispatch(compute, 4, 3, 1);
        dev.end_command_buffer(compute)?;
        dev.begin_command_buffer(copy, &vk::CommandBufferBeginInfo::default())?;
        const OFFSET: usize = 512;
        const Y: usize = 16 * 12;
        let regions = [
            (Aspect::PLANE_0, 1, OFFSET),
            (Aspect::PLANE_1, 2, OFFSET + Y),
        ]
        .map(|(aspect, div, offset)| {
            vk::BufferImageCopy::default()
                .buffer_offset(offset as u64)
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(aspect)
                        .layer_count(1),
                )
                .image_extent(vk::Extent3D {
                    width: 16 / div,
                    height: 12 / div,
                    depth: 1,
                })
        });
        dev.cmd_copy_image_to_buffer(copy, small, Layout::GENERAL, test.buffer, &regions);
        let host = vk::MemoryBarrier2::default()
            .src_stage_mask(Stage::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(Stage::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ);
        dev.cmd_pipeline_barrier2(
            copy,
            &vk::DependencyInfo::default().memory_barriers(&[host]),
        );
        dev.end_command_buffer(copy)?;
        let mut ty =
            vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let timeline =
            dev.create_semaphore(&vk::SemaphoreCreateInfo::default().push(&mut ty), None)?;
        let points = [1, 2, 3].map(|value| {
            [vk::SemaphoreSubmitInfo::default()
                .semaphore(timeline)
                .value(value)
                .stage_mask(Stage::ALL_COMMANDS)]
        });
        let commands = [test.cmd, compute, copy]
            .map(|cmd| [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)]);
        let submits = [
            vk::SubmitInfo2::default()
                .command_buffer_infos(&commands[0])
                .wait_semaphore_infos(&points[0])
                .signal_semaphore_infos(&points[1]),
            vk::SubmitInfo2::default()
                .command_buffer_infos(&commands[1])
                .wait_semaphore_infos(&points[1])
                .signal_semaphore_infos(&points[2]),
            vk::SubmitInfo2::default()
                .command_buffer_infos(&commands[2])
                .wait_semaphore_infos(&points[2]),
        ];
        let graphics =
            dev.get_device_queue2(&vk::DeviceQueueInfo2::default().queue_family_index(0));
        assert_ne!(graphics, test.queue);
        test.mapped.write_bytes(0xcc, 4096);
        dev.queue_submit2(test.queue, &submits, test.fence)?;
        assert!(!dev.get_fence_status(test.fence)?);
        // Supply the packet only after submission; the graphics queue releases decode
        test.mapped
            .add(4)
            .copy_from_nonoverlapping(KEY.as_ptr(), KEY.len());
        dev.queue_submit2(
            graphics,
            &[vk::SubmitInfo2::default().signal_semaphore_infos(&points[0])],
            vk::Fence::null(),
        )?;
        dev.wait_for_fences(&[test.fence], true, u64::MAX)?;
        let output = std::slice::from_raw_parts(test.mapped.add(OFFSET), Y + Y / 2);
        dev.destroy_semaphore(timeline, None);
        dev.destroy_pipeline(pipeline, None);
        dev.destroy_shader_module(module, None);
        dev.destroy_pipeline_layout(layout, None);
        dev.destroy_descriptor_pool(pool, None);
        dev.destroy_descriptor_set_layout(set_layout, None);
        for info in images {
            dev.destroy_image_view(info.image_view, None);
        }
        dev.destroy_image(small, None);
        dev.free_memory(memory, None);
        let mut status = [vk::QueryResultStatusKHR::NOT_READY];
        dev.get_query_pool_results(
            test.query,
            0,
            &mut status,
            vk::QueryResultFlags::WITH_STATUS_KHR,
        )?;
        assert_eq!(status[0], vk::QueryResultStatusKHR::COMPLETE);
        assert_eq!(
            test.mapped.add(128).cast::<i32>().read_unaligned(),
            status[0].as_raw()
        );
        assert_eq!(&output[..Y], &[81; Y]);
        assert_eq!(&output[Y..], [90, 240].repeat(Y / 4));
    }
    Ok(())
}
