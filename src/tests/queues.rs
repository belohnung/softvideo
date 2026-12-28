use super::{Client, TaggedStructure, khr, profile, vk};
use vk::{QueueFlags as Q, VideoCodecOperationFlagsKHR as Ops};

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn the_damn_video_queue_keeps_real_compute_and_native_features() -> lye::VkResult<()> {
    let c = Client::new();
    let pd = c.physical;
    unsafe {
        let extensions = c.instance.enumerate_device_extension_properties(pd, None)?;
        for (name, version) in crate::layer::video_extensions() {
            let matches: Vec<_> = extensions
                .iter()
                .filter(|e| e.extension_name_as_c_str().unwrap() == name)
                .map(|e| e.spec_version)
                .collect();
            assert_eq!(matches, [version]);
        }
        let mut vp9 = vk::PhysicalDeviceVideoDecodeVP9FeaturesKHR::default();
        let mut maintenance = vk::PhysicalDeviceVideoMaintenance1FeaturesKHR::default();
        let mut features = vk::PhysicalDeviceFeatures2::default()
            .push(&mut maintenance)
            .push(&mut vp9);
        c.instance.get_physical_device_features2(pd, &mut features);
        assert_eq!(
            features.features.shader_storage_image_extended_formats,
            vk::TRUE
        );
        assert_eq!(vp9.video_decode_vp9, vk::TRUE);
        assert_eq!(maintenance.video_maintenance1, vk::TRUE);

        let queue = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(1)
            .queue_priorities(&[1.])];
        let names = [
            khr::video_queue::NAME,
            khr::video_decode_queue::NAME,
            khr::video_decode_h264::NAME,
        ]
        .map(|s| s.as_ptr());
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue)
            .enabled_extension_names(&names);
        let dev = c.instance.create_device(pd, &info, None)?;
        let has = |name| {
            c.instance
                .get_device_proc_addr(dev.handle(), name)
                .is_some()
        };
        assert!(has(c"vkCmdDispatch") && has(c"vkCmdDecodeVideoKHR"));
        assert!(!has(c"vkCmdEncodeVideoKHR"));
        assert_eq!(
            dev.get_device_queue(1, 0),
            dev.get_device_queue2(&vk::DeviceQueueInfo2::default().queue_family_index(1))
        );
        dev.destroy_device(None);
    }
    Ok(())
}

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn only_the_damn_video_family_accepts_its_advertised_profiles() -> lye::VkResult<()> {
    let c = Client::new();
    let pd = c.physical;
    let mut ops = Ops::DECODE_H264 | Ops::DECODE_VP9;
    let mut flags = Q::COMPUTE | Q::TRANSFER | Q::VIDEO_DECODE_KHR;
    if crate::encode::available() {
        ops |= Ops::ENCODE_H264;
        flags |= Q::VIDEO_ENCODE_KHR;
    }
    let queues = unsafe { c.instance.get_physical_device_queue_family_properties(pd) };
    assert_eq!(queues.len(), 2);
    assert!(
        queues[0]
            .queue_flags
            .contains(Q::GRAPHICS | Q::COMPUTE | Q::TRANSFER)
    );
    assert!(
        !queues[0]
            .queue_flags
            .intersects(Q::VIDEO_DECODE_KHR | Q::VIDEO_ENCODE_KHR)
    );
    assert_eq!(queues[1].queue_flags, flags);
    assert_eq!(
        unsafe {
            c.instance
                .get_physical_device_queue_family_properties2_len(pd)
        },
        queues.len()
    );
    let mut video = vec![vk::QueueFamilyVideoPropertiesKHR::default(); queues.len()];
    let mut status = vec![vk::QueueFamilyQueryResultStatusPropertiesKHR::default(); queues.len()];
    let mut props: Vec<_> = video
        .iter_mut()
        .zip(&mut status)
        .map(|(v, s)| vk::QueueFamilyProperties2::default().push(v).push(s))
        .collect();
    unsafe {
        c.instance
            .get_physical_device_queue_family_properties2(pd, &mut props)
    };
    for (queue, props) in queues.iter().zip(props) {
        assert_eq!(*queue, props.queue_family_properties);
    }
    let mut decode =
        vk::VideoDecodeH264ProfileInfoKHR::default().std_profile_idc(vk::H264ProfileIdc::MAIN);
    let mut vp9 = vk::VideoDecodeVP9ProfileInfoKHR::default().std_profile(vk::VP9Profile::TYPE_0);
    let mut encode =
        vk::VideoEncodeH264ProfileInfoKHR::default().std_profile_idc(vk::H264ProfileIdc::MAIN);
    use vk::VideoCodecOperationFlagBitsKHR as Op;
    let mut profiles = vec![
        profile(Op::DECODE_H264).push(&mut decode),
        profile(Op::DECODE_VP9).push(&mut vp9),
    ];
    if crate::encode::available() {
        profiles.push(profile(Op::ENCODE_H264).push(&mut encode));
    }
    let names = crate::layer::video_extensions()
        .map(|(name, _)| name.as_ptr())
        .collect::<Vec<_>>();
    let requested = [0, 1].map(|i| {
        vk::DeviceQueueCreateInfo::default()
            .queue_family_index(i)
            .queue_priorities(&[1.])
    });
    let mut vp9 = vk::PhysicalDeviceVideoDecodeVP9FeaturesKHR::default().video_decode_vp9(true);
    let info = vk::DeviceCreateInfo::default()
        .queue_create_infos(&requested)
        .enabled_extension_names(&names)
        .push(&mut vp9);
    let device = unsafe { c.instance.create_device(pd, &info, None)? };
    let sessions = khr::video_queue::Device::load(&c.instance, &device);
    let format = vk::Format::G8_B8R8_2PLANE_420_UNORM;
    for (index, ops) in [Ops::NONE, ops].into_iter().enumerate() {
        assert_eq!(queues[index].queue_count, 1);
        assert_eq!(video[index].video_codec_operations, ops);
        assert_eq!(
            status[index].query_result_status_support == vk::TRUE,
            !ops.is_empty()
        );
        for p in &profiles {
            let mut caps = vk::VideoCapabilitiesKHR::default();
            unsafe {
                c.video
                    .get_physical_device_video_capabilities(pd, p, &mut caps)?
            };
            let info = vk::VideoSessionCreateInfoKHR::default()
                .queue_family_index(index as u32)
                .video_profile(p)
                .picture_format(format)
                .reference_picture_format(format)
                .max_coded_extent(vk::Extent2D {
                    width: 64,
                    height: 64,
                })
                .max_dpb_slots(2)
                .max_active_reference_pictures(1)
                .std_header_version(&caps.std_header_version);
            let result = unsafe { sessions.create_video_session(&info, None) };
            if ops.contains(Ops::from_raw(p.video_codec_operation.as_raw())) {
                let session = result?;
                unsafe { sessions.destroy_video_session(session, None) };
            } else {
                assert_eq!(
                    result,
                    Err(vk::Result::ERROR_VIDEO_PROFILE_FORMAT_NOT_SUPPORTED_KHR)
                );
            }
        }
    }
    unsafe { device.destroy_device(None) };
    Ok(())
}
