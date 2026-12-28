use super::{Client, TaggedStructure, vk};
use lye::{VkResult, ext, khr};

#[test]
fn global_commands_and_video_discovery_use_the_right_damn_scope() {
    let c = Client::new();
    let instance = c.instance.handle();
    let global = vk::Instance::null();
    let found = |i, name: &std::ffi::CStr| unsafe {
        crate::vk_icdGetInstanceProcAddr(i, name.as_ptr()).is_some()
    };
    for name in [
        c"vkCreateInstance",
        c"vkEnumerateInstanceVersion",
        c"vkEnumerateInstanceLayerProperties",
        c"vkEnumerateInstanceExtensionProperties",
    ] {
        assert!(found(global, name));
        assert!(!found(instance, name));
    }
    for name in [
        c"vkCreateDevice",
        c"vkGetPhysicalDeviceVideoCapabilitiesKHR",
        c"vkCmdDecodeVideoKHR",
    ] {
        assert!(!found(global, name));
        assert!(found(instance, name));
    }
    assert!(found(instance, c"vkGetInstanceProcAddr"));
    assert!(found(global, c"vkGetInstanceProcAddr"));
    assert_eq!(
        found(instance, c"vkCmdEncodeVideoKHR"),
        crate::encode::available()
    );
    let physical = |name: &std::ffi::CStr| unsafe {
        crate::vk_icdGetPhysicalDeviceProcAddr(instance, name.as_ptr()).is_some()
    };
    assert!(physical(c"vkGetPhysicalDeviceVideoCapabilitiesKHR"));
    assert!(!physical(c"vkCmdDecodeVideoKHR"));
}

#[test]
fn properties_overwrite_the_whole_damn_output_chain() {
    let c = Client::new();
    let mut multiview =
        vk::PhysicalDeviceMultiviewProperties::default().max_multiview_view_count(u32::MAX);
    let mut protection =
        vk::PhysicalDeviceProtectedMemoryProperties::default().protected_no_fault(true);
    let mut subgroup = vk::PhysicalDeviceSubgroupProperties::default().subgroup_size(u32::MAX);
    let mut memory = vk::PhysicalDeviceMaintenance3Properties::default();
    let mut buffer = vk::PhysicalDeviceMaintenance4Properties::default();
    let mut alignment = vk::PhysicalDeviceTexelBufferAlignmentProperties::default();
    let mut props = vk::PhysicalDeviceProperties2::default()
        .push(&mut alignment)
        .push(&mut memory)
        .push(&mut multiview)
        .push(&mut protection)
        .push(&mut subgroup)
        .push(&mut buffer);
    unsafe {
        c.instance
            .get_physical_device_properties2(c.physical, &mut props)
    };
    let mut v11 = vk::PhysicalDeviceVulkan11Properties::default();
    let mut v13 = vk::PhysicalDeviceVulkan13Properties::default();
    let mut props = vk::PhysicalDeviceProperties2::default()
        .push(&mut v11)
        .push(&mut v13);
    unsafe {
        c.instance
            .get_physical_device_properties2(c.physical, &mut props)
    };
    let limits = props.properties.limits;
    assert_eq!(
        multiview.max_multiview_view_count,
        v11.max_multiview_view_count
    );
    assert_eq!(protection.protected_no_fault, v11.protected_no_fault);
    assert_eq!(subgroup.subgroup_size, v11.subgroup_size);
    assert!(limits.min_texel_buffer_offset_alignment.is_power_of_two());
    assert!(limits.min_storage_buffer_offset_alignment.is_power_of_two());
    assert!(limits.min_uniform_buffer_offset_alignment.is_power_of_two());
    assert_eq!(
        alignment.uniform_texel_buffer_offset_alignment_bytes,
        v13.uniform_texel_buffer_offset_alignment_bytes
    );
    assert_eq!(
        alignment.storage_texel_buffer_offset_alignment_bytes,
        v13.storage_texel_buffer_offset_alignment_bytes
    );
    assert_eq!(
        alignment
            .uniform_texel_buffer_offset_alignment_bytes
            .max(alignment.storage_texel_buffer_offset_alignment_bytes),
        limits.min_texel_buffer_offset_alignment
    );
    let heaps = unsafe { c.instance.get_physical_device_memory_properties(c.physical) };
    assert_eq!(
        memory.max_memory_allocation_size,
        heaps.memory_heaps[0].size
    );
    assert_eq!(
        memory.max_memory_allocation_size,
        v11.max_memory_allocation_size
    );
    assert_eq!(buffer.max_buffer_size, v13.max_buffer_size);
    assert_eq!(buffer.max_buffer_size, memory.max_memory_allocation_size);
}

#[test]
fn device_creation_rejects_the_damn_unsupported_features() {
    let c = Client::new();
    let queues = [vk::DeviceQueueCreateInfo::default().queue_priorities(&[1.])];
    let info = vk::DeviceCreateInfo::default().queue_create_infos(&queues);
    let mut v13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true);
    let mut v12 = vk::PhysicalDeviceVulkan12Features::default().buffer_device_address(true);
    let mut chain = vk::PhysicalDeviceFeatures2::default()
        .push(&mut v12)
        .push(&mut v13);
    unsafe {
        c.instance
            .get_physical_device_features2(c.physical, &mut chain)
    };
    assert_eq!(
        (
            v12.host_query_reset,
            v12.timeline_semaphore,
            v12.buffer_device_address
        ),
        (1, 1, 0)
    );
    assert_eq!(
        (
            v13.private_data,
            v13.synchronization2,
            v13.maintenance4,
            v13.dynamic_rendering
        ),
        (1, 1, 1, 0)
    );
    let mut v13 = vk::PhysicalDeviceVulkan13Features::default()
        .dynamic_rendering(true)
        .private_data(true);
    let mut address =
        vk::PhysicalDeviceBufferDeviceAddressFeatures::default().buffer_device_address(true);
    let legacy = vk::PhysicalDeviceFeatures::default().geometry_shader(true);
    let mut features = vk::PhysicalDeviceFeatures2::default().features(legacy);
    for request in [
        info.push(&mut v13),
        info.push(&mut address),
        info.enabled_features(&legacy),
        info.push(&mut features),
    ] {
        assert!(matches!(
            unsafe { c.instance.create_device(c.physical, &request, None) },
            Err(vk::Result::ERROR_FEATURE_NOT_PRESENT)
        ));
    }
}

#[test]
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
fn a_host_signal_resumes_the_damn_secondary_at_its_wait() -> VkResult<()> {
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
        assert_eq!(queues[family].timestamp_valid_bits, 64);
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family as u32)
            .queue_priorities(&[1.])];
        let mut sync = vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true);
        let mut host = vk::PhysicalDeviceHostQueryResetFeatures::default().host_query_reset(true);
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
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
        let gate = dev.create_event(&Default::default(), None)?;
        let done = dev.create_fence(&Default::default(), None)?;
        dev.reset_query_pool(queries, 0, 2);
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
        dev.cmd_wait_events(
            secondary,
            &[gate],
            vk::PipelineStageFlags::HOST,
            vk::PipelineStageFlags::ALL_COMMANDS,
            &[],
            &[],
            &[],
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
        assert!(!dev.get_fence_status(done)?);
        let mut values = [[u64::MAX; 2]; 2];
        let flags = Flags::TYPE_64 | Flags::WITH_AVAILABILITY;
        assert_eq!(
            dev.get_query_pool_results(queries, 0, &mut values, flags),
            Err(vk::Result::NOT_READY)
        );
        assert_eq!(values[0][1], 1);
        assert_eq!(values[1], [u64::MAX, 0]);
        let first = values[0];
        dev.set_event(gate)?;
        dev.get_query_pool_results(queries, 0, &mut values, flags | Flags::WAIT)?;
        assert_eq!(values[0], first);
        assert_eq!(values[1][1], 1);
        assert!(values[1][0] >= first[0]);
        dev.wait_for_fences(&[done], true, u64::MAX)?;
        dev.trim_command_pool(pool, vk::CommandPoolTrimFlags::empty());
        dev.destroy_fence(done, None);
        dev.destroy_event(gate, None);
        dev.destroy_query_pool(queries, None);
        dev.destroy_command_pool(pool, None);
        dev.destroy_device(None);
    }
    Ok(())
}
