use super::{Client, vk};

fn run(
    format: Option<vk::Format>,
    record: impl FnOnce(&lye::Device, vk::CommandBuffer, vk::Buffer, Option<vk::Image>, &mut [u8]),
) -> lye::VkResult<()> {
    let c = Client::new();
    unsafe {
        let queues = [vk::DeviceQueueCreateInfo::default().queue_priorities(&[1.])];
        let dev = c.instance.create_device(
            c.physical,
            &vk::DeviceCreateInfo::default().queue_create_infos(&queues),
            None,
        )?;
        let queue = dev.get_device_queue(0, 0);
        let pool = dev.create_command_pool(&vk::CommandPoolCreateInfo::default(), None)?;
        let cmd = dev.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(pool)
                .command_buffer_count(1),
        )?[0];
        let buf = dev.create_buffer(
            &vk::BufferCreateInfo::default()
                .size(1023)
                .usage(vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST),
            None,
        )?;
        let mem = dev.allocate_memory(
            &vk::MemoryAllocateInfo::default().allocation_size(4096),
            None,
        )?;
        dev.bind_buffer_memory(buf, mem, 64)?;
        let image = if let Some(format) = format {
            let image = dev.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(format)
                    .extent(vk::Extent3D {
                        width: 8,
                        height: 8,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(4)
                    .samples(vk::SampleCountFlagBits::TYPE_1)
                    .usage(vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST),
                None,
            )?;
            dev.bind_image_memory(image, mem, 2048)?;
            Some(image)
        } else {
            None
        };
        let ptr = dev
            .map_memory(mem, 64, 1024, vk::MemoryMapFlags::empty())?
            .cast::<u8>();
        let initial: [u8; 1024] = std::array::from_fn(|i| (i % 251) as u8);
        let mut expected = initial;
        dev.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
        record(&dev, cmd, buf, image, &mut expected);
        dev.end_command_buffer(cmd)?;
        ptr.copy_from_nonoverlapping(initial.as_ptr(), initial.len());
        dev.queue_submit(
            queue,
            &[vk::SubmitInfo::default().command_buffers(&[cmd])],
            vk::Fence::default(),
        )?;
        dev.queue_wait_idle(queue)?;
        for (i, byte) in expected.iter().enumerate() {
            assert_eq!(ptr.add(i).read(), *byte, "byte {i}");
        }
        dev.unmap_memory(mem);
        dev.destroy_command_pool(pool, None);
        if let Some(image) = image {
            dev.destroy_image(image, None);
        }
        dev.destroy_buffer(buf, None);
        dev.free_memory(mem, None);
        dev.destroy_device(None);
    }
    Ok(())
}

unsafe fn barrier(dev: &lye::Device, cmd: vk::CommandBuffer) {
    unsafe {
        dev.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ)],
            &[],
            &[],
        )
    };
}

#[test]
fn copies_the_damn_recorded_bytes_and_leaves_partial_words_alone() -> lye::VkResult<()> {
    run(None, |dev, cmd, buf, _, expected| unsafe {
        let mut data = [9, 7, 5, 3];
        dev.cmd_update_buffer(cmd, buf, 4, &data);
        expected[4..8].copy_from_slice(&data);
        data.fill(0);
        let word = 0x12345678u32;
        dev.cmd_fill_buffer(cmd, buf, 1008, vk::WHOLE_SIZE, word);
        expected[1008..1020]
            .as_chunks_mut::<4>()
            .0
            .fill(word.to_ne_bytes());
        barrier(dev, cmd);
        dev.cmd_copy_buffer(
            cmd,
            buf,
            buf,
            &[
                vk::BufferCopy {
                    src_offset: 4,
                    dst_offset: 32,
                    size: 4,
                },
                vk::BufferCopy {
                    src_offset: 1012,
                    dst_offset: 36,
                    size: 4,
                },
            ],
        );
        expected.copy_within(4..8, 32);
        expected.copy_within(1012..1016, 36);
        barrier(dev, cmd);
        let mut regions = [vk::BufferCopy2::default()
            .src_offset(32)
            .dst_offset(64)
            .size(8)];
        dev.cmd_copy_buffer2(
            cmd,
            &vk::CopyBufferInfo2::default()
                .src_buffer(buf)
                .dst_buffer(buf)
                .regions(&regions),
        );
        regions[0].dst_offset = 128;
        dev.cmd_copy_buffer2(
            cmd,
            &vk::CopyBufferInfo2::default()
                .src_buffer(buf)
                .dst_buffer(buf)
                .regions(&regions),
        );
        expected.copy_within(32..40, 128);
        expected.copy_within(32..40, 64);
    })
}

#[test]
fn copies_both_damn_planes_with_padding_and_array_layers() -> lye::VkResult<()> {
    for (format, sample) in [
        (vk::Format::G8_B8R8_2PLANE_420_UNORM, 1),
        (vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16, 2),
    ] {
        if sample == 2 && !crate::vp9::supports_ten_bit() {
            continue;
        }
        run(Some(format), |dev, cmd, buf, image, expected| unsafe {
            let image = image.unwrap();
            let layout = vk::ImageLayout::GENERAL;
            dev.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[vk::ImageMemoryBarrier::default()
                    .image(image)
                    .new_layout(layout)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .subresource_range(
                        vk::ImageSubresourceRange::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .level_count(1)
                            .layer_count(4),
                    )],
            );
            let extent = vk::Extent3D {
                width: 2,
                height: 2,
                depth: 1,
            };
            let offset = vk::Offset3D { x: 1, y: 2, z: 0 };
            for (aspect, base, texel) in [
                (vk::ImageAspectFlags::PLANE_0, 16, sample),
                (vk::ImageAspectFlags::PLANE_1, 192, 2 * sample),
            ] {
                let src = vk::ImageSubresourceLayers::default()
                    .aspect_mask(aspect)
                    .layer_count(2);
                let dst = src.base_array_layer(2);
                let upload = vk::BufferImageCopy2::default()
                    .buffer_offset(base as u64)
                    .buffer_row_length(4)
                    .buffer_image_height(3)
                    .image_subresource(src)
                    .image_offset(offset)
                    .image_extent(extent);
                dev.cmd_copy_buffer_to_image2(
                    cmd,
                    &vk::CopyBufferToImageInfo2::default()
                        .src_buffer(buf)
                        .dst_image(image)
                        .dst_image_layout(layout)
                        .regions(&[upload]),
                );
                barrier(dev, cmd);
                if aspect == vk::ImageAspectFlags::PLANE_0 {
                    dev.cmd_copy_image(
                        cmd,
                        image,
                        layout,
                        image,
                        layout,
                        &[vk::ImageCopy::default()
                            .src_subresource(src)
                            .src_offset(offset)
                            .dst_subresource(dst)
                            .extent(extent)],
                    );
                } else {
                    let region = vk::ImageCopy2::default()
                        .src_subresource(src)
                        .src_offset(offset)
                        .dst_subresource(dst)
                        .extent(extent);
                    dev.cmd_copy_image2(
                        cmd,
                        &vk::CopyImageInfo2::default()
                            .src_image(image)
                            .src_image_layout(layout)
                            .dst_image(image)
                            .dst_image_layout(layout)
                            .regions(&[region]),
                    );
                }
                barrier(dev, cmd);
                let download = vk::BufferImageCopy2::default()
                    .buffer_offset((base + 512) as u64)
                    .buffer_row_length(5)
                    .buffer_image_height(4)
                    .image_subresource(dst)
                    .image_extent(extent);
                dev.cmd_copy_image_to_buffer2(
                    cmd,
                    &vk::CopyImageToBufferInfo2::default()
                        .src_image(image)
                        .src_image_layout(layout)
                        .dst_buffer(buf)
                        .regions(&[download]),
                );
                for layer in 0..2 {
                    for row in 0..2 {
                        let start = base + (layer * 3 + row) * 4 * texel;
                        expected.copy_within(
                            start..start + 2 * texel,
                            512 + base + (layer * 4 + row) * 5 * texel,
                        );
                    }
                }
            }
        })?;
    }
    Ok(())
}
