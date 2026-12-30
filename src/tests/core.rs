use super::{Client, TaggedStructure, vk};
use lye::{VkResult, ext, khr};

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn older_damn_instances_keep_the_native_lavapipe_queues() -> VkResult<()> {
    let c = Client::with_api(vk::API_VERSION_1_2);
    unsafe {
        let extensions = c
            .instance
            .enumerate_device_extension_properties(c.physical, None)?;
        assert!(
            !extensions
                .iter()
                .any(|e| e.extension_name_as_c_str().unwrap() == khr::video_queue::NAME)
        );
        let queues = c
            .instance
            .get_physical_device_queue_family_properties(c.physical);
        assert_eq!(queues.len(), 1);
        let priorities = vec![1.; queues[0].queue_count as usize];
        let queues = [vk::DeviceQueueCreateInfo::default().queue_priorities(&priorities)];
        let dev = c.instance.create_device(
            c.physical,
            &vk::DeviceCreateInfo::default().queue_create_infos(&queues),
            None,
        )?;
        let handles: std::collections::HashSet<_> = (0..priorities.len() as u32)
            .map(|index| dev.get_device_queue(0, index))
            .collect();
        assert_eq!(handles.len(), priorities.len());
        dev.destroy_device(None);
    }
    Ok(())
}

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn extension_commands_and_private_data_belong_to_the_damn_device() -> VkResult<()> {
    let c = Client::new();
    let queues = [vk::DeviceQueueCreateInfo::default().queue_priorities(&[1.])];
    let names = [
        ext::private_data::NAME,
        khr::synchronization2::NAME,
        khr::timeline_semaphore::NAME,
    ]
    .map(|n| n.as_ptr());
    for extensions in [&[][..], &names[..]] {
        let mut features = vk::PhysicalDeviceVulkan13Features::default().private_data(true);
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(extensions)
            .push(&mut features);
        unsafe {
            let dev = c.instance.create_device(c.physical, &info, None)?;
            let found = |name| {
                c.instance
                    .get_device_proc_addr(dev.handle(), name)
                    .is_some()
            };
            assert!(found(c"vkQueueSubmit2") && found(c"vkGetPrivateData"));
            assert!(!found(c"vkCmdDecodeVideoKHR"));
            for name in [
                c"vkQueueSubmit2KHR",
                c"vkGetPrivateDataEXT",
                c"vkSignalSemaphoreKHR",
            ] {
                assert_eq!(found(name), !extensions.is_empty(), "{name:?}");
            }
            let slot = dev.create_private_data_slot(&Default::default(), None)?;
            let a = dev.create_fence(&Default::default(), None)?;
            let b = dev.create_fence(&Default::default(), None)?;
            assert_eq!(dev.get_private_data(a, slot), 0);
            dev.set_private_data(a, slot, u64::MAX)?;
            assert_eq!(dev.get_private_data(a, slot), u64::MAX);
            assert_eq!(dev.get_private_data(b, slot), 0);
            dev.destroy_private_data_slot(slot, None);
            let next = dev.create_private_data_slot(&Default::default(), None)?;
            assert_eq!(dev.get_private_data(a, next), 0);
            dev.destroy_fence(a, None);
            dev.destroy_fence(b, None);
            dev.destroy_private_data_slot(next, None);
            dev.destroy_device(None);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn native_damn_timestamp_queries_work_alongside_video() -> VkResult<()> {
    use vk::QueryResultFlags as Flags;
    let c = Client::new();
    unsafe {
        let queues = c
            .instance
            .get_physical_device_queue_family_properties(c.physical);
        let family = queues
            .iter()
            .position(|q| q.queue_flags.contains(vk::QueueFlags::VIDEO_DECODE_KHR))
            .unwrap();
        assert_ne!(queues[family].timestamp_valid_bits, 0);
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family as u32)
            .queue_priorities(&[1.])];
        let mut sync = vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true);
        let mut host = vk::PhysicalDeviceHostQueryResetFeatures::default().host_query_reset(true);
        let names = [
            khr::video_queue::NAME.as_ptr(),
            khr::video_decode_queue::NAME.as_ptr(),
        ];
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&names)
            .push(&mut sync)
            .push(&mut host);
        let dev = c.instance.create_device(c.physical, &info, None)?;
        let queue = dev.get_device_queue(family as u32, 0);
        let pool = dev.create_command_pool(
            &vk::CommandPoolCreateInfo::default().queue_family_index(family as u32),
            None,
        )?;
        let alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(pool)
            .command_buffer_count(1);
        let primary = dev.allocate_command_buffers(&alloc)?[0];
        let secondary =
            dev.allocate_command_buffers(&alloc.level(vk::CommandBufferLevel::SECONDARY))?[0];
        let queries = dev.create_query_pool(
            &vk::QueryPoolCreateInfo::default()
                .query_type(vk::QueryType::TIMESTAMP)
                .query_count(2),
            None,
        )?;
        let done = dev.create_fence(&Default::default(), None)?;
        dev.reset_query_pool(queries, 0, 2);
        let mut values = [[u64::MAX; 2]; 2];
        let flags = Flags::TYPE_64 | Flags::WITH_AVAILABILITY;
        assert_eq!(
            dev.get_query_pool_results(queries, 0, &mut values, flags),
            Err(vk::Result::NOT_READY)
        );
        assert_eq!(values, [[u64::MAX, 0]; 2]);
        dev.begin_command_buffer(
            secondary,
            &vk::CommandBufferBeginInfo::default().inheritance_info(&Default::default()),
        )?;
        dev.cmd_write_timestamp(
            secondary,
            vk::PipelineStageFlagBits::TOP_OF_PIPE,
            queries,
            0,
        );
        dev.cmd_write_timestamp2(
            secondary,
            vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
            queries,
            1,
        );
        dev.end_command_buffer(secondary)?;
        dev.begin_command_buffer(primary, &Default::default())?;
        dev.cmd_execute_commands(primary, &[secondary]);
        dev.end_command_buffer(primary)?;
        dev.queue_submit(
            queue,
            &[vk::SubmitInfo::default().command_buffers(&[primary])],
            done,
        )?;
        dev.get_query_pool_results(queries, 0, &mut values, flags | Flags::WAIT)?;
        assert_eq!(values[0][1], 1);
        assert_eq!(values[1][1], 1);
        assert!(values[1][0] >= values[0][0]);
        dev.wait_for_fences(&[done], true, u64::MAX)?;
        dev.trim_command_pool(pool, vk::CommandPoolTrimFlags::empty());
        dev.destroy_fence(done, None);
        dev.destroy_query_pool(queries, None);
        dev.destroy_command_pool(pool, None);
        dev.destroy_device(None);
    }
    Ok(())
}
