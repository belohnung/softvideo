//! Beside a driver that has codecs of its own

use super::{Client, TaggedStructure, khr, profile, vk};
use vk::VideoCodecOperationFlagsKHR as Ops;

#[test]
#[ignore = "requires the Softvideo layer over its VP9-only build and Mesa lavapipe"]
fn a_driver_without_h264_gets_only_that_damn_codec() -> lye::VkResult<()> {
    let c = Client::over_vp9_driver();
    let families: Vec<_> = c.families().iter().map(|(_, codecs)| *codecs).collect();
    let mut ours = Ops::DECODE_H264;
    if crate::encode::available() {
        ours |= Ops::ENCODE_H264;
    }
    assert_eq!(families, [Ops::NONE, Ops::DECODE_VP9, ours]);

    let extensions = unsafe {
        c.instance
            .enumerate_device_extension_properties(c.physical, None)?
    };
    for (name, _) in crate::layer::video_extensions() {
        let count = extensions
            .iter()
            .filter(|e| e.extension_name_as_c_str().unwrap() == name)
            .count();
        assert_eq!(count, 1, "{name:?}");
    }
    Ok(())
}

#[test]
#[ignore = "requires the Softvideo layer over its VP9-only build and Mesa lavapipe"]
fn no_damn_picture_is_for_the_driver_and_us_at_once() {
    use vk::VideoCodecOperationFlagBitsKHR as Op;
    let mut h264 =
        vk::VideoDecodeH264ProfileInfoKHR::default().std_profile_idc(vk::H264ProfileIdc::MAIN);
    let mut vp9 = vk::VideoDecodeVP9ProfileInfoKHR::default().std_profile(vk::VP9Profile::TYPE_0);
    let profiles = [
        profile(Op::DECODE_H264).push(&mut h264),
        profile(Op::DECODE_VP9).push(&mut vp9),
    ];
    let supported = |c: &Client, profiles: &[_]| {
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(profiles);
        let info = vk::PhysicalDeviceImageFormatInfo2::default()
            .format(vk::Format::G8_B8R8_2PLANE_420_UNORM)
            .ty(vk::ImageType::TYPE_2D)
            .usage(vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR)
            .push(&mut list);
        unsafe {
            c.instance.get_physical_device_image_format_properties2(
                c.physical,
                &info,
                &mut vk::ImageFormatProperties2::default(),
            )
        }
    };
    for c in [Client::new(), Client::over_vp9_driver()] {
        assert_eq!(supported(&c, &profiles[..1]), Ok(()));
        assert_eq!(supported(&c, &profiles[1..]), Ok(()));
        let same = c.family(Ops::DECODE_H264) == c.family(Ops::DECODE_VP9);
        let expected = if same {
            Ok(())
        } else {
            Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED)
        };
        assert_eq!(supported(&c, &profiles), expected);
    }
}

#[test]
#[ignore = "requires the Softvideo layer over its VP9-only build and Mesa lavapipe"]
fn sharing_one_damn_queue_with_the_app_never_deadlocks() -> lye::VkResult<()> {
    let c = Client::over_vp9_driver();
    let ours = c.family(Ops::DECODE_H264).unwrap();
    // The only queue of the only family without graphics, which ours runs on too
    let driver = c.family(Ops::DECODE_VP9).unwrap();
    assert_eq!(c.families()[driver as usize].0.queue_count, 1);
    unsafe {
        let queues = [driver, ours].map(|family| {
            vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&[1.])
        });
        let mut feature =
            vk::PhysicalDeviceTimelineSemaphoreFeatures::default().timeline_semaphore(true);
        let names = [khr::video_queue::NAME.as_ptr()];
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&names)
            .push(&mut feature);
        let dev = c.instance.create_device(c.physical, &info, None)?;
        let driver = dev.get_device_queue(driver, 0);
        let ours = dev.get_device_queue(ours, 0);
        assert_ne!(driver, ours);

        let mut ty =
            vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let start =
            dev.create_semaphore(&vk::SemaphoreCreateInfo::default().push(&mut ty), None)?;
        let decoded = dev.create_semaphore(&Default::default(), None)?;
        let done = dev.create_fence(&Default::default(), None)?;
        let stages = [vk::PipelineStageFlags::ALL_COMMANDS];

        // Ours waits for what the app submits to the same queue of the driver's only afterwards
        let (starts, decodes) = ([start], [decoded]);
        let mut points = vk::TimelineSemaphoreSubmitInfo::default().wait_semaphore_values(&[1]);
        let decode = vk::SubmitInfo::default()
            .wait_semaphores(&starts)
            .wait_dst_stage_mask(&stages)
            .signal_semaphores(&decodes)
            .push(&mut points);
        dev.queue_submit(ours, &[decode], vk::Fence::null())?;
        let mut points = vk::TimelineSemaphoreSubmitInfo::default().signal_semaphore_values(&[1]);
        let upload = vk::SubmitInfo::default()
            .signal_semaphores(&starts)
            .push(&mut points);
        dev.queue_submit(driver, &[upload], vk::Fence::null())?;
        let show = vk::SubmitInfo::default()
            .wait_semaphores(&decodes)
            .wait_dst_stage_mask(&stages);
        dev.queue_submit(driver, &[show], done)?;
        dev.wait_for_fences(&[done], true, u64::MAX)?;
        dev.reset_fences(&[done])?;

        // The other way around: the app's own work waits there for what ours only gets afterwards
        let mut points = vk::TimelineSemaphoreSubmitInfo::default().wait_semaphore_values(&[2]);
        let show = vk::SubmitInfo::default()
            .wait_semaphores(&starts)
            .wait_dst_stage_mask(&stages)
            .push(&mut points);
        dev.queue_submit(driver, &[show], done)?;
        let mut points = vk::TimelineSemaphoreSubmitInfo::default().signal_semaphore_values(&[2]);
        let decode = vk::SubmitInfo::default()
            .signal_semaphores(&starts)
            .push(&mut points);
        dev.queue_submit(ours, &[decode], vk::Fence::null())?;
        dev.wait_for_fences(&[done], true, u64::MAX)?;

        dev.device_wait_idle()?;
        dev.destroy_fence(done, None);
        dev.destroy_semaphore(decoded, None);
        dev.destroy_semaphore(start, None);
        dev.destroy_device(None);
    }
    Ok(())
}
