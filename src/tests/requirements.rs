use super::{Client, TaggedStructure, vk};

fn query(call: impl FnOnce(&mut vk::MemoryRequirements2)) -> vk::MemoryRequirements {
    let mut dedicated = vk::MemoryDedicatedRequirements::default()
        .prefers_dedicated_allocation(true)
        .requires_dedicated_allocation(true);
    let mut out = vk::MemoryRequirements2::default().push(&mut dedicated);
    call(&mut out);
    let requirements = out.memory_requirements;
    assert_eq!(dedicated.prefers_dedicated_allocation, vk::FALSE);
    assert_eq!(dedicated.requires_dedicated_allocation, vk::FALSE);
    requirements
}

#[test]
fn the_damn_heap_limit_applies_to_allocations_and_resources() -> lye::VkResult<()> {
    let c = Client::new();
    unsafe {
        let size = c
            .instance
            .get_physical_device_memory_properties(c.physical)
            .memory_heaps[0]
            .size;
        let queues = [vk::DeviceQueueCreateInfo::default().queue_priorities(&[1.])];
        let dev = c.instance.create_device(
            c.physical,
            &vk::DeviceCreateInfo::default().queue_create_infos(&queues),
            None,
        )?;
        let alloc = vk::MemoryAllocateInfo::default().allocation_size(size + 1);
        assert_eq!(
            dev.allocate_memory(&alloc, None),
            Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
        );
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(vk::BufferUsageFlags::TRANSFER_SRC);
        let buf = dev.create_buffer(&info, None)?;
        assert_eq!(dev.get_buffer_memory_requirements(buf).size, size);
        dev.destroy_buffer(buf, None);
        assert_eq!(
            dev.create_buffer(&info.size(size + 1), None),
            Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
        );
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::G8_B8R8_2PLANE_420_UNORM)
            .extent(vk::Extent3D {
                width: 8192,
                height: 8192,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(256)
            .samples(vk::SampleCountFlagBits::TYPE_1)
            .usage(vk::ImageUsageFlags::TRANSFER_DST);
        assert_eq!(
            dev.create_image(&info, None),
            Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
        );
        dev.destroy_device(None);
    }
    Ok(())
}

#[test]
fn the_damn_video_and_image_queries_agree_on_usage_and_flags() -> lye::VkResult<()> {
    use vk::{ImageCreateFlags as Flags, ImageUsageFlags as Usage};
    let c = Client::new();
    let mut codec =
        vk::VideoDecodeH264ProfileInfoKHR::default().std_profile_idc(vk::H264ProfileIdc::HIGH);
    let profiles =
        [super::profile(vk::VideoCodecOperationFlagBitsKHR::DECODE_H264).push(&mut codec)];
    let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
    let usage = Usage::VIDEO_DECODE_DST_KHR | Usage::TRANSFER_SRC;
    let request = vk::PhysicalDeviceVideoFormatInfoKHR::default()
        .image_usage(usage)
        .push(&mut list);
    let mut formats = [vk::VideoFormatPropertiesKHR::default()];
    unsafe {
        c.video
            .get_physical_device_video_format_properties(c.physical, &request, &mut formats)?
    };
    let fmt = formats[0];
    assert!(
        fmt.image_create_flags
            .contains(Flags::MUTABLE_FORMAT | Flags::EXTENDED_USAGE | Flags::ALIAS)
    );
    assert!(
        !fmt.image_create_flags
            .contains(Flags::VIDEO_PROFILE_INDEPENDENT_KHR)
    );
    assert!(fmt.image_usage_flags.contains(usage));
    let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
    let info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(fmt.format)
        .ty(fmt.image_type)
        .tiling(fmt.image_tiling)
        .usage(fmt.image_usage_flags)
        .flags(fmt.image_create_flags)
        .push(&mut list);
    let check = |info| {
        let mut out = vk::ImageFormatProperties2::default();
        let result = unsafe {
            c.instance
                .get_physical_device_image_format_properties2(c.physical, &info, &mut out)
        };
        if result.is_err() {
            assert_eq!(
                out.image_format_properties,
                vk::ImageFormatProperties::default()
            );
        }
        result.map(|_| out.image_format_properties)
    };
    assert!(check(info)?.max_array_layers >= 32);
    assert_eq!(
        check(info.flags(Flags::SPARSE_BINDING)),
        Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED)
    );
    let unsupported = usage | Usage::SAMPLED;
    assert_eq!(
        unsafe {
            c.video.get_physical_device_video_format_properties_len(
                c.physical,
                &request.image_usage(unsupported),
            )
        },
        Err(vk::Result::ERROR_IMAGE_USAGE_NOT_SUPPORTED_KHR)
    );
    assert_eq!(
        check(info.usage(unsupported)),
        Err(vk::Result::ERROR_IMAGE_USAGE_NOT_SUPPORTED_KHR)
    );
    Ok(())
}

#[test]
fn all_three_damn_memory_queries_agree() -> lye::VkResult<()> {
    let c = Client::new();
    unsafe {
        let queues = [vk::DeviceQueueCreateInfo::default().queue_priorities(&[1.])];
        let dev = c.instance.create_device(
            c.physical,
            &vk::DeviceCreateInfo::default().queue_create_infos(&queues),
            None,
        )?;
        let info = vk::BufferCreateInfo::default()
            .size(1023)
            .usage(vk::BufferUsageFlags::TRANSFER_SRC);
        let request = vk::DeviceBufferMemoryRequirements::default().create_info(&info);
        let predicted = query(|out| dev.get_device_buffer_memory_requirements(&request, out));
        let buffer = dev.create_buffer(&info, None)?;
        let actual = dev.get_buffer_memory_requirements(buffer);
        assert_eq!(
            (actual.size, actual.alignment, actual.memory_type_bits),
            (1023, 64, 1)
        );
        assert_eq!(actual, predicted);
        let request = vk::BufferMemoryRequirementsInfo2::default().buffer(buffer);
        assert_eq!(
            actual,
            query(|out| dev.get_buffer_memory_requirements2(&request, out))
        );
        dev.destroy_buffer(buffer, None);

        for (format, bytes) in [
            (vk::Format::G8_B8R8_2PLANE_420_UNORM, 1),
            (vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16, 2),
        ] {
            if bytes == 2 && !crate::vp9::supports_ten_bit() {
                continue;
            }
            let info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(vk::Extent3D {
                    width: 18,
                    height: 10,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(32)
                .samples(vk::SampleCountFlagBits::TYPE_1)
                .usage(vk::ImageUsageFlags::TRANSFER_DST);
            let request = vk::DeviceImageMemoryRequirements::default().create_info(&info);
            let predicted = query(|out| dev.get_device_image_memory_requirements(&request, out));
            assert_eq!(
                dev.get_device_image_sparse_memory_requirements_len(&request),
                0
            );
            let image = dev.create_image(&info, None)?;
            let actual = dev.get_image_memory_requirements(image);
            assert_eq!(actual.size, 18 * (10 + 5) * bytes * 32);
            assert_eq!((actual.alignment, actual.memory_type_bits), (64, 1));
            assert_eq!(actual, predicted);
            let request = vk::ImageMemoryRequirementsInfo2::default().image(image);
            assert_eq!(
                actual,
                query(|out| dev.get_image_memory_requirements2(&request, out))
            );
            assert!(dev.get_image_sparse_memory_requirements(image).is_empty());
            let sparse = vk::ImageSparseMemoryRequirementsInfo2::default().image(image);
            assert_eq!(dev.get_image_sparse_memory_requirements2_len(&sparse), 0);
            dev.destroy_image(image, None);
        }
        dev.destroy_device(None);
    }
    Ok(())
}
