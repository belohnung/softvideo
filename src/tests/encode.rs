use super::{Client, profile};
use lye::{TaggedStructure, khr, vk};

const FORMAT: vk::Format = vk::Format::G8_B8R8_2PLANE_420_UNORM;

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn the_damn_encode_extensions_formats_and_commands_agree() {
    use vk::{FormatFeatureFlags as F, ImageUsageFlags as I};
    let c = Client::new();
    let pd = c.physical;
    let extensions = unsafe { c.instance.enumerate_device_extension_properties(pd, None) }.unwrap();
    let supports = |name| {
        extensions
            .iter()
            .any(|e| e.extension_name_as_c_str().unwrap() == name)
    };
    let encode = supports(khr::video_encode_h264::NAME);
    assert_eq!(encode, crate::encode::available());
    assert_eq!(supports(khr::video_encode_queue::NAME), encode);
    assert!(supports(khr::video_decode_h264::NAME) && supports(khr::video_decode_vp9::NAME));
    let features = unsafe { c.instance.get_physical_device_format_properties(pd, FORMAT) }
        .optimal_tiling_features;
    let mut codec =
        vk::VideoDecodeH264ProfileInfoKHR::default().std_profile_idc(vk::H264ProfileIdc::MAIN);
    let profiles = [profile(vk::VideoCodecOperationFlagBitsKHR::DECODE_H264).push(&mut codec)];
    let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
    let info = vk::PhysicalDeviceVideoFormatInfoKHR::default()
        .image_usage(I::VIDEO_DECODE_DST_KHR)
        .push(&mut list);
    let mut formats = [vk::VideoFormatPropertiesKHR::default()];
    unsafe {
        c.video
            .get_physical_device_video_format_properties(pd, &info, &mut formats)
    }
    .unwrap();
    for (feature, usage) in [
        (F::VIDEO_ENCODE_INPUT_KHR, I::VIDEO_ENCODE_SRC_KHR),
        (F::VIDEO_ENCODE_DPB_KHR, I::VIDEO_ENCODE_DPB_KHR),
    ] {
        assert_eq!(features.contains(feature), encode);
        assert_eq!(formats[0].image_usage_flags.contains(usage), encode);
        let request = info.image_usage(usage);
        assert_eq!(
            unsafe {
                c.video
                    .get_physical_device_video_format_properties_len(pd, &request)
            },
            if encode {
                Ok(1)
            } else {
                Err(vk::Result::ERROR_IMAGE_USAGE_NOT_SUPPORTED_KHR)
            }
        );
    }
    let queues = [vk::DeviceQueueCreateInfo::default()
        .queue_family_index(
            c.family(vk::VideoCodecOperationFlagsKHR::DECODE_H264)
                .unwrap(),
        )
        .queue_priorities(&[1.])];
    let mut names = vec![khr::video_queue::NAME.as_ptr()];
    if encode {
        names.extend([
            khr::video_encode_queue::NAME.as_ptr(),
            khr::video_encode_h264::NAME.as_ptr(),
        ]);
    }
    let info = vk::DeviceCreateInfo::default()
        .queue_create_infos(&queues)
        .enabled_extension_names(&names);
    unsafe {
        let dev = c.instance.create_device(pd, &info, None).unwrap();
        for name in [
            c"vkCmdEncodeVideoKHR",
            c"vkGetEncodedVideoSessionParametersKHR",
        ] {
            assert_eq!(
                c.instance
                    .get_device_proc_addr(dev.handle(), name)
                    .is_some(),
                encode
            );
        }
        dev.destroy_device(None);
    }
}

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn the_damn_encoder_needs_a_working_backend_to_create_headers() {
    let c = Client::new();
    let family = c.family(vk::VideoCodecOperationFlagsKHR::ENCODE_H264);
    let names = [
        khr::video_queue::NAME,
        khr::video_encode_queue::NAME,
        khr::video_encode_h264::NAME,
    ]
    .map(|s| s.as_ptr());
    let queue = [vk::DeviceQueueCreateInfo::default()
        .queue_family_index(family.unwrap_or(0))
        .queue_priorities(&[1.])];
    let info = vk::DeviceCreateInfo::default()
        .queue_create_infos(&queue)
        .enabled_extension_names(&names);
    let result = unsafe { c.instance.create_device(c.physical, &info, None) };
    let Some(family) = family else {
        assert!(matches!(
            result,
            Err(vk::Result::ERROR_EXTENSION_NOT_PRESENT)
        ));
        return;
    };
    let device = result.unwrap();
    let video = khr::video_queue::Device::load(&c.instance, &device);
    let encode = khr::video_encode_queue::Device::load(&c.instance, &device);
    let mut codec =
        vk::VideoEncodeH264ProfileInfoKHR::default().std_profile_idc(vk::H264ProfileIdc::BASELINE);
    let profile = profile(vk::VideoCodecOperationFlagBitsKHR::ENCODE_H264).push(&mut codec);
    let mut caps = vk::VideoCapabilitiesKHR::default();
    unsafe {
        c.video
            .get_physical_device_video_capabilities(c.physical, &profile, &mut caps)
    }
    .unwrap();
    let physical = khr::video_encode_queue::Instance::load(&c.entry, &c.instance);
    let mut level = vk::VideoEncodeQualityLevelPropertiesKHR::default();
    unsafe {
        physical.get_physical_device_video_encode_quality_level_properties(
            c.physical,
            &vk::PhysicalDeviceVideoEncodeQualityLevelInfoKHR::default().video_profile(&profile),
            &mut level,
        )
    }
    .unwrap();
    assert_eq!(
        level.preferred_rate_control_mode,
        vk::VideoEncodeRateControlModeFlagBitsKHR::VBR
    );
    assert_eq!(level.preferred_rate_control_layer_count, 1);
    let info = vk::VideoSessionCreateInfoKHR::default()
        .queue_family_index(family)
        .video_profile(&profile)
        .picture_format(FORMAT)
        .reference_picture_format(FORMAT)
        .max_coded_extent(vk::Extent2D {
            width: 64,
            height: 64,
        })
        .max_dpb_slots(2)
        .max_active_reference_pictures(1)
        .std_header_version(&caps.std_header_version);
    let session = unsafe { video.create_video_session(&info, None) }.unwrap();
    let sps = [vk::H264SequenceParameterSet::default()
        .flags(vk::H264SpsFlags::default().frame_mbs_only_flag(1))
        .profile_idc(vk::H264ProfileIdc::BASELINE)
        .chroma_format_idc(vk::H264ChromaFormatIdc::TYPE_420)
        .max_num_ref_frames(1)
        .pic_order_cnt_type(vk::H264PocType::TYPE_2)
        .level_idc(vk::H264LevelIdc::TYPE_3_1)
        .pic_width_in_mbs_minus1(3)
        .pic_height_in_map_units_minus1(3)];
    let pps = [vk::H264PictureParameterSet::default()];
    let add = vk::VideoEncodeH264SessionParametersAddInfoKHR::default()
        .std_sp_ss(&sps)
        .std_pp_ss(&pps);
    let mut sets = vk::VideoEncodeH264SessionParametersCreateInfoKHR::default()
        .max_std_sps_count(1)
        .max_std_pps_count(1)
        .parameters_add_info(&add);
    let create = vk::VideoSessionParametersCreateInfoKHR::default()
        .video_session(session)
        .push(&mut sets);
    let parameters = unsafe { video.create_video_session_parameters(&create, None) }.unwrap();
    let mut both = vk::VideoEncodeH264SessionParametersGetInfoKHR::default()
        .write_std_sps(true)
        .write_std_pps(true);
    let get = vk::VideoEncodeSessionParametersGetInfoKHR::default()
        .video_session_parameters(parameters)
        .push(&mut both);
    unsafe {
        let len = encode
            .get_encoded_video_session_parameters_len(&get, None)
            .unwrap();
        let mut headers = vec![std::mem::MaybeUninit::new(0); len];
        encode
            .get_encoded_video_session_parameters(&get, None, &mut headers)
            .unwrap();
        let bytes: Vec<_> = headers.into_iter().map(|b| b.assume_init()).collect();
        assert_eq!(&bytes[..6], &[0, 0, 0, 1, 0x67, 66]);
        assert!(bytes.windows(5).any(|p| p == [0, 0, 0, 1, 0x68]));
        video.destroy_video_session_parameters(parameters, None);
        video.destroy_video_session(session, None);
        device.destroy_device(None);
    }
}
