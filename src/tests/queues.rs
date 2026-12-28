use super::{Client, TaggedStructure, profile, vk};
use lye::Handle;
use vk::{QueueFlags as Q, VideoCodecOperationFlagsKHR as Ops};

#[test]
fn only_the_damn_video_families_accept_their_advertised_profiles() {
    let c = Client::new();
    let pd = c.physical;
    let mut expected = if std::env::var_os("SOFTVIDEO_QUEUES").as_deref() == Some("compat".as_ref())
    {
        vec![
            (Q::GRAPHICS | Q::COMPUTE | Q::TRANSFER, Ops::NONE),
            (Q::COMPUTE | Q::TRANSFER, Ops::NONE),
        ]
    } else {
        vec![(Q::TRANSFER, Ops::NONE)]
    };
    expected.push((
        Q::VIDEO_DECODE_KHR | Q::TRANSFER,
        Ops::DECODE_H264 | Ops::DECODE_VP9,
    ));
    if crate::encode::available() {
        expected.push((Q::VIDEO_ENCODE_KHR | Q::TRANSFER, Ops::ENCODE_H264));
    }

    let queues = unsafe { c.instance.get_physical_device_queue_family_properties(pd) };
    assert_eq!(queues.len(), expected.len());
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
    for (index, (flags, ops)) in expected.into_iter().enumerate() {
        assert_eq!(queues[index].queue_flags, flags);
        assert_eq!(queues[index].queue_count, 1);
        assert_eq!(video[index].video_codec_operations, ops);
        assert_eq!(
            status[index].query_result_status_support == vk::TRUE,
            !ops.is_empty()
        );
        for p in &profiles {
            let profile = unsafe { crate::profile::Profile::read(p) }.unwrap();
            let caps = profile.caps();
            let info = vk::VideoSessionCreateInfoKHR::default()
                .queue_family_index(index as u32)
                .video_profile(p)
                .picture_format(profile.layout().format())
                .reference_picture_format(profile.layout().format())
                .max_coded_extent(vk::Extent2D {
                    width: 64,
                    height: 64,
                })
                .max_dpb_slots(2)
                .max_active_reference_pictures(1)
                .std_header_version(&caps.std_header_version);
            let mut session = vk::VideoSessionKHR::null();
            let device = vk::Device::null();
            let result =
                unsafe { crate::session::create(device, &info, std::ptr::null(), &mut session) };
            if ops.contains(Ops::from_raw(p.video_codec_operation.as_raw())) {
                assert_eq!(result, vk::Result::SUCCESS);
                unsafe { crate::abi::Object::destroy(session) };
            } else {
                assert_eq!(
                    result,
                    vk::Result::ERROR_VIDEO_PROFILE_FORMAT_NOT_SUPPORTED_KHR
                );
                assert!(session.is_null());
            }
        }
    }
}
