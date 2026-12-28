use super::{Client, TaggedStructure, vk};

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn the_damn_video_and_image_queries_agree_on_usage_and_flags() -> lye::VkResult<()> {
    use vk::{ImageCreateFlags as Flags, ImageUsageFlags as Usage};
    let c = Client::new();
    let mut codec =
        vk::VideoDecodeH264ProfileInfoKHR::default().std_profile_idc(vk::H264ProfileIdc::HIGH);
    let profiles =
        [super::profile(vk::VideoCodecOperationFlagBitsKHR::DECODE_H264).push(&mut codec)];
    let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
    let sampled = Usage::VIDEO_DECODE_DST_KHR | Usage::TRANSFER_SRC | Usage::SAMPLED;
    let usage = sampled | Usage::STORAGE;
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
    check(info.usage(sampled).flags(Flags::empty()))?;
    let storage_flags = Flags::MUTABLE_FORMAT | Flags::EXTENDED_USAGE;
    check(info.usage(usage).flags(storage_flags))?;
    for flags in [Flags::empty(), Flags::MUTABLE_FORMAT, Flags::EXTENDED_USAGE] {
        assert_eq!(
            check(info.usage(usage).flags(flags)),
            Err(vk::Result::ERROR_IMAGE_USAGE_NOT_SUPPORTED_KHR)
        );
    }
    let unsupported = usage | Usage::COLOR_ATTACHMENT;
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
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn all_three_damn_memory_queries_agree_on_video_resources() -> lye::VkResult<()> {
    let c = Client::new();
    unsafe {
        let dev = c.profile_independent_device()?;
        let info = vk::BufferCreateInfo::default()
            .size(1023)
            .flags(vk::BufferCreateFlags::VIDEO_PROFILE_INDEPENDENT_KHR)
            .usage(vk::BufferUsageFlags::VIDEO_DECODE_SRC_KHR);
        let request = vk::DeviceBufferMemoryRequirements::default().create_info(&info);
        let mut predicted = vk::MemoryRequirements2::default();
        dev.get_device_buffer_memory_requirements(&request, &mut predicted);
        let buffer = dev.create_buffer(&info, None)?;
        let actual = dev.get_buffer_memory_requirements(buffer);
        assert!(actual.size >= info.size && actual.alignment.is_power_of_two());
        assert_ne!(actual.memory_type_bits, 0);
        assert_eq!(actual, predicted.memory_requirements);
        let request = vk::BufferMemoryRequirementsInfo2::default().buffer(buffer);
        let mut queried = vk::MemoryRequirements2::default();
        dev.get_buffer_memory_requirements2(&request, &mut queried);
        assert_eq!(actual, queried.memory_requirements);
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
                .flags(vk::ImageCreateFlags::VIDEO_PROFILE_INDEPENDENT_KHR)
                .usage(
                    vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR | vk::ImageUsageFlags::TRANSFER_DST,
                );
            let request = vk::DeviceImageMemoryRequirements::default().create_info(&info);
            let mut predicted = vk::MemoryRequirements2::default();
            dev.get_device_image_memory_requirements(&request, &mut predicted);
            assert_eq!(
                dev.get_device_image_sparse_memory_requirements_len(&request),
                0
            );
            let image = dev.create_image(&info, None)?;
            let actual = dev.get_image_memory_requirements(image);
            assert!(actual.size >= 18 * (10 + 5) * bytes * 32);
            assert!(actual.alignment.is_power_of_two());
            assert_ne!(actual.memory_type_bits, 0);
            assert_eq!(actual, predicted.memory_requirements);
            let request = vk::ImageMemoryRequirementsInfo2::default().image(image);
            let mut queried = vk::MemoryRequirements2::default();
            dev.get_image_memory_requirements2(&request, &mut queried);
            assert_eq!(actual, queried.memory_requirements);
            assert!(dev.get_image_sparse_memory_requirements(image).is_empty());
            let sparse = vk::ImageSparseMemoryRequirementsInfo2::default().image(image);
            assert_eq!(dev.get_image_sparse_memory_requirements2_len(&sparse), 0);
            dev.destroy_image(image, None);
        }
        dev.destroy_device(None);
    }
    Ok(())
}
