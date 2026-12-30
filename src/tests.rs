//! Exercise the release layer through the Vulkan loader on Mesa lavapipe

use lye::{Entry, TaggedStructure, khr, vk};
use std::ffi::CStr;
use vk::VideoCodecOperationFlagsKHR as Ops;

const LAYER: &CStr = c"VK_LAYER_SOFTVIDEO_video";

struct Client {
    entry: Entry,
    instance: lye::Instance,
    physical: vk::PhysicalDevice,
    video: khr::video_queue::Instance,
}

impl Client {
    fn new() -> Self {
        Self::with_api(vk::API_VERSION_1_3)
    }

    /// Over a driver that decodes VP9 itself, played by this layer built with nothing else
    fn over_vp9_driver() -> Self {
        Self::with_layers(
            vk::API_VERSION_1_3,
            &[LAYER, c"VK_LAYER_SOFTVIDEO_vp9_driver"],
        )
    }

    fn with_api(api: u32) -> Self {
        Self::with_layers(api, &[LAYER])
    }

    fn with_layers(api: u32, layers: &[&CStr]) -> Self {
        let entry = unsafe { Entry::load() }.unwrap();
        let app = vk::ApplicationInfo::default().api_version(api);
        let names: Vec<_> = layers.iter().map(|l| l.as_ptr()).collect();
        let info = vk::InstanceCreateInfo::default()
            .application_info(&app)
            .enabled_layer_names(&names);
        let instance = unsafe { entry.create_instance(&info, None) }.unwrap();
        let devices = unsafe { instance.enumerate_physical_devices() }.unwrap();
        let &[physical] = devices.as_slice() else {
            panic!("select only Mesa lavapipe with VK_DRIVER_FILES");
        };
        let mut driver = vk::PhysicalDeviceDriverProperties::default();
        let mut props = vk::PhysicalDeviceProperties2::default().push(&mut driver);
        unsafe { instance.get_physical_device_properties2(physical, &mut props) };
        assert_eq!(props.properties.device_type, vk::PhysicalDeviceType::CPU);
        assert_eq!(driver.driver_id, vk::DriverId::MESA_LLVMPIPE);
        let video = khr::video_queue::Instance::load(&entry, &instance);
        Self {
            entry,
            instance,
            physical,
            video,
        }
    }

    fn families(&self) -> Vec<(vk::QueueFamilyProperties, Ops)> {
        let len = unsafe {
            self.instance
                .get_physical_device_queue_family_properties2_len(self.physical)
        };
        let mut video = vec![vk::QueueFamilyVideoPropertiesKHR::default(); len];
        let mut families: Vec<_> = video
            .iter_mut()
            .map(|v| vk::QueueFamilyProperties2::default().push(v))
            .collect();
        unsafe {
            self.instance
                .get_physical_device_queue_family_properties2(self.physical, &mut families)
        };
        let families: Vec<_> = families.iter().map(|f| f.queue_family_properties).collect();
        let codecs = video.iter().map(|v| v.video_codec_operations);
        families.into_iter().zip(codecs).collect()
    }

    /// Codecs of one device can be spread over several families
    fn family(&self, codec: Ops) -> Option<u32> {
        let families = self.families();
        let index = families.iter().position(|(_, ops)| ops.contains(codec))?;
        Some(index as u32)
    }

    fn memory_type(&self, bits: u32) -> u32 {
        use vk::MemoryPropertyFlags as F;
        let memory = unsafe {
            self.instance
                .get_physical_device_memory_properties(self.physical)
        };
        (0..memory.memory_type_count)
            .find(|&index| {
                bits & (1 << index) != 0
                    && memory.memory_types[index as usize]
                        .property_flags
                        .contains(F::HOST_VISIBLE | F::HOST_COHERENT)
            })
            .expect("coherent host memory")
    }

    fn profile_independent_device(&self) -> lye::VkResult<lye::Device> {
        let queues = [vk::DeviceQueueCreateInfo::default().queue_priorities(&[1.])];
        let names = [
            khr::video_queue::NAME,
            khr::video_decode_queue::NAME,
            khr::video_maintenance1::NAME,
        ]
        .map(|name| name.as_ptr());
        let mut video =
            vk::PhysicalDeviceVideoMaintenance1FeaturesKHR::default().video_maintenance1(true);
        let mut maintenance = vk::PhysicalDeviceMaintenance4Features::default().maintenance4(true);
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&names)
            .push(&mut video)
            .push(&mut maintenance);
        unsafe { self.instance.create_device(self.physical, &info, None) }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe { self.instance.destroy_instance(None) };
    }
}

fn profile<'a>(op: vk::VideoCodecOperationFlagBitsKHR) -> vk::VideoProfileInfoKHR<'a> {
    vk::VideoProfileInfoKHR::default()
        .video_codec_operation(op)
        .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
        .luma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
        .chroma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
}

#[test]
#[ignore = "requires the Softvideo layer over Mesa lavapipe"]
fn loader_finds_the_damn_video_profiles() {
    use vk::VideoCodecOperationFlagBitsKHR as Op;
    let c = Client::new();
    use vk::{H264ProfileIdc as Id, VideoDecodeH264PictureLayoutFlagBitsKHR as Scan};
    let max_h264 = vk::Extent2D {
        width: 4096,
        height: 4096,
    };
    for id in [Id::BASELINE, Id::MAIN, Id::HIGH] {
        let mut codec = vk::VideoEncodeH264ProfileInfoKHR::default().std_profile_idc(id);
        let mut encode = vk::VideoEncodeCapabilitiesKHR::default();
        let mut h264 = vk::VideoEncodeH264CapabilitiesKHR::default();
        let mut caps = vk::VideoCapabilitiesKHR::default()
            .push(&mut encode)
            .push(&mut h264);
        let result = unsafe {
            c.video.get_physical_device_video_capabilities(
                c.physical,
                &profile(Op::ENCODE_H264).push(&mut codec),
                &mut caps,
            )
        };
        if !crate::encode::available() {
            assert_eq!(
                result,
                Err(vk::Result::ERROR_VIDEO_PROFILE_OPERATION_NOT_SUPPORTED_KHR)
            );
            continue;
        }
        result.unwrap();
        assert_eq!(
            caps.std_header_version.extension_name_as_c_str().unwrap(),
            lye::video::codec_h264std_encode::NAME
        );
        assert_eq!(caps.max_coded_extent, max_h264);
        assert_eq!(encode.max_quality_levels, 1);
        assert!(encode.rate_control_modes.contains(
            vk::VideoEncodeRateControlModeFlagsKHR::DISABLED
                | vk::VideoEncodeRateControlModeFlagsKHR::CBR
                | vk::VideoEncodeRateControlModeFlagsKHR::VBR
        ));
        assert_eq!((h264.min_qp, h264.max_qp), (crate::encode::min_qp(), 51));
        assert_eq!(h264.max_slice_count, 1);
        assert_eq!(
            h264.flags,
            vk::VideoEncodeH264CapabilityFlagsKHR::GENERATE_PREFIX_NALU
        );
        assert_eq!(h264.max_p_picture_l0_reference_count, 1);
        assert_eq!(h264.max_level_idc, vk::H264LevelIdc::TYPE_5_2);
    }
    let decode = |id, layout, sampling, depth| {
        let mut codec = vk::VideoDecodeH264ProfileInfoKHR::default()
            .std_profile_idc(id)
            .picture_layout(layout);
        let mut properties = vk::VideoDecodeCapabilitiesKHR::default();
        let mut caps = vk::VideoCapabilitiesKHR::default().push(&mut properties);
        let profile = profile(Op::DECODE_H264)
            .chroma_subsampling(sampling)
            .chroma_bit_depth(depth)
            .push(&mut codec);
        unsafe {
            c.video
                .get_physical_device_video_capabilities(c.physical, &profile, &mut caps)
        }?;
        assert_eq!(caps.max_coded_extent, max_h264);
        assert!(
            properties
                .flags
                .contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT)
        );
        Ok::<(), vk::Result>(())
    };
    use vk::{VideoChromaSubsamplingFlagsKHR as Chroma, VideoComponentBitDepthFlagsKHR as Bits};
    decode(
        Id::BASELINE,
        Scan::PROGRESSIVE,
        Chroma::TYPE_420,
        Bits::TYPE_8,
    )
    .unwrap();
    for layout in [Scan::PROGRESSIVE, Scan::INTERLACED_INTERLEAVED_LINES] {
        for id in [Id::MAIN, Id::HIGH] {
            decode(id, layout, Chroma::TYPE_420, Bits::TYPE_8).unwrap();
        }
        // Both forms occur in clients; monochrome lacks a chroma plane in the bitstream
        for depth in [Bits::empty(), Bits::TYPE_8] {
            decode(Id::HIGH, layout, Chroma::MONOCHROME, depth).unwrap();
        }
    }
    assert_eq!(
        decode(
            Id::BASELINE,
            Scan::INTERLACED_INTERLEAVED_LINES,
            Chroma::TYPE_420,
            Bits::TYPE_8
        ),
        Err(vk::Result::ERROR_VIDEO_PICTURE_LAYOUT_NOT_SUPPORTED_KHR)
    );
    assert_eq!(
        decode(
            Id::MAIN,
            Scan::PROGRESSIVE,
            Chroma::MONOCHROME,
            Bits::empty()
        ),
        Err(vk::Result::ERROR_VIDEO_PROFILE_FORMAT_NOT_SUPPORTED_KHR)
    );
    assert_eq!(
        decode(
            Id::HIGH_444_PREDICTIVE,
            Scan::PROGRESSIVE,
            Chroma::TYPE_420,
            Bits::TYPE_8
        ),
        Err(vk::Result::ERROR_VIDEO_PROFILE_CODEC_NOT_SUPPORTED_KHR)
    );
    let mut vp9 = vk::VideoDecodeVP9ProfileInfoKHR::default().std_profile(vk::VP9Profile::TYPE_2);
    let mut caps = vk::VideoCapabilitiesKHR::default();
    let wrong_depth = profile(Op::DECODE_VP9).push(&mut vp9);
    let result = unsafe {
        c.video
            .get_physical_device_video_capabilities(c.physical, &wrong_depth, &mut caps)
    };
    assert_eq!(
        result,
        Err(vk::Result::ERROR_VIDEO_PROFILE_FORMAT_NOT_SUPPORTED_KHR)
    );
}

mod core;
mod driver;
mod encode;
mod h264;
mod queues;
mod requirements;
mod resize;
mod transfer;
mod vp9;

enum DecodePath {
    Transfer,
    Compute,
}

// One compressed input and two image layers; successive pictures or separate output and DPB
struct Decode<'a> {
    _client: &'a Client,
    dev: lye::Device,
    video: khr::video_queue::Device,
    decoder: khr::video_decode_queue::Device,
    session: vk::VideoSessionKHR,
    queue: vk::Queue,
    memory: vk::DeviceMemory,
    mapped: *mut u8,
    buffer: vk::Buffer,
    image: vk::Image,
    view: vk::ImageView,
    range: vk::ImageSubresourceRange,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    query: vk::QueryPool,
    fence: vk::Fence,
}

impl<'a> Decode<'a> {
    unsafe fn new(
        c: &'a Client,
        profile: &vk::VideoProfileInfoKHR,
        caps: &vk::VideoCapabilitiesKHR,
        format: vk::Format,
        extent: vk::Extent2D,
        path: DecodePath,
    ) -> lye::VkResult<Self> {
        unsafe {
            let queues = c
                .instance
                .get_physical_device_queue_family_properties(c.physical);
            let codec = Ops::from_raw(profile.video_codec_operation.as_raw());
            let family = c.family(codec).unwrap();
            let mut required = vk::QueueFlags::VIDEO_DECODE_KHR | vk::QueueFlags::TRANSFER;
            if matches!(path, DecodePath::Compute) {
                required |= vk::QueueFlags::COMPUTE;
            }
            assert!(queues[family as usize].queue_flags.contains(required));
            // Every family's, so that ours has to share the driver's queue where it has no other
            let queue_info: Vec<_> = (0..queues.len() as u32)
                .map(|family| {
                    vk::DeviceQueueCreateInfo::default()
                        .queue_family_index(family)
                        .queue_priorities(&[1.])
                })
                .collect();
            let names = [
                khr::video_queue::NAME,
                khr::video_decode_queue::NAME,
                khr::video_decode_vp9::NAME,
                khr::video_decode_h264::NAME,
            ]
            .map(|s| s.as_ptr());
            let mut feature =
                vk::PhysicalDeviceVideoDecodeVP9FeaturesKHR::default().video_decode_vp9(true);
            let mut sync =
                vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true);
            let info = vk::DeviceCreateInfo::default()
                .queue_create_infos(&queue_info)
                .enabled_extension_names(&names)
                .push(&mut feature)
                .push(&mut sync);
            let mut timeline =
                vk::PhysicalDeviceTimelineSemaphoreFeatures::default().timeline_semaphore(true);
            let shader =
                vk::PhysicalDeviceFeatures::default().shader_storage_image_extended_formats(true);
            let info = match path {
                DecodePath::Compute => info.enabled_features(&shader).push(&mut timeline),
                DecodePath::Transfer => info,
            };
            let dev = c.instance.create_device(c.physical, &info, None)?;
            let queue = dev.get_device_queue(family, 0);
            let video = khr::video_queue::Device::load(&c.instance, &dev);
            let decoder = khr::video_decode_queue::Device::load(&c.instance, &dev);
            let create = vk::VideoSessionCreateInfoKHR::default()
                .queue_family_index(family)
                .video_profile(profile)
                .picture_format(format)
                .reference_picture_format(format)
                .max_coded_extent(extent)
                .max_dpb_slots(9)
                .max_active_reference_pictures(3)
                .std_header_version(&caps.std_header_version);
            let session = video.create_video_session(&create, None)?;
            assert_eq!(video.get_video_session_memory_requirements_len(session)?, 0);
            let profiles = [*profile];
            let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
            let buffer_info = vk::BufferCreateInfo::default()
                .size(4096)
                .usage(
                    vk::BufferUsageFlags::VIDEO_DECODE_SRC_KHR | vk::BufferUsageFlags::TRANSFER_DST,
                )
                .push(&mut list);
            let buffer = dev.create_buffer(&buffer_info, None)?;
            let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
            let image_info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(vk::Extent3D {
                    width: extent.width,
                    height: extent.height,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(2)
                .samples(vk::SampleCountFlagBits::TYPE_1)
                .usage(
                    vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR
                        | vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR
                        | vk::ImageUsageFlags::TRANSFER_SRC,
                )
                .push(&mut list);
            let image_info = match path {
                DecodePath::Compute => image_info
                    .flags(
                        vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE,
                    )
                    .usage(image_info.usage | vk::ImageUsageFlags::STORAGE),
                DecodePath::Transfer => image_info,
            };
            let image = dev.create_image(&image_info, None)?;
            let bitstream = dev.get_buffer_memory_requirements(buffer);
            let pixels = dev.get_image_memory_requirements(image);
            let buffer_offset = bitstream.alignment;
            let image_offset = (buffer_offset + bitstream.size).next_multiple_of(pixels.alignment);
            let memory_type = c.memory_type(bitstream.memory_type_bits & pixels.memory_type_bits);
            let memory = dev.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .memory_type_index(memory_type)
                    .allocation_size(image_offset + pixels.size),
                None,
            )?;
            dev.bind_buffer_memory(buffer, memory, buffer_offset)?;
            dev.bind_image_memory(image, memory, image_offset)?;
            let mapped = dev
                .map_memory(
                    memory,
                    buffer_offset,
                    buffer_info.size,
                    vk::MemoryMapFlags::empty(),
                )?
                .cast::<u8>();
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(2);
            let mut usage = vk::ImageViewUsageCreateInfo::default().usage(
                vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR
                    | vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR,
            );
            let view = dev.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .push(&mut usage)
                    .image(image)
                    .format(format)
                    .view_type(vk::ImageViewType::TYPE_2D_ARRAY)
                    .subresource_range(range),
                None,
            )?;
            let pool = dev.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(family),
                None,
            )?;
            let cmd = dev.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .command_buffer_count(1),
            )?[0];
            let mut query_info = vk::QueryPoolCreateInfo::default()
                .query_type(vk::QueryType::RESULT_STATUS_ONLY_KHR)
                .query_count(1);
            query_info.p_next = std::ptr::from_ref(profile).cast();
            let query = dev.create_query_pool(&query_info, None)?;
            let fence = dev.create_fence(&vk::FenceCreateInfo::default(), None)?;
            Ok(Self {
                _client: c,
                dev,
                video,
                decoder,
                session,
                queue,
                memory,
                mapped,
                buffer,
                image,
                view,
                range,
                pool,
                cmd,
                query,
                fence,
            })
        }
    }

    unsafe fn submit(&self, packet: &[u8]) -> lye::VkResult<vk::QueryResultStatusKHR> {
        let dev = &self.dev;
        assert!(packet.len() <= 4096 - 4);
        unsafe {
            dev.end_command_buffer(self.cmd)?;
            // Deliberately write after recording; padding must survive readback
            self.mapped.write_bytes(0xcc, 4096);
            self.mapped
                .add(4)
                .copy_from_nonoverlapping(packet.as_ptr(), packet.len());
            dev.reset_fences(&[self.fence])?;
            dev.queue_submit(
                self.queue,
                &[vk::SubmitInfo::default().command_buffers(&[self.cmd])],
                self.fence,
            )?;
            dev.wait_for_fences(&[self.fence], true, u64::MAX)?;
            let mut status = [vk::QueryResultStatusKHR::NOT_READY];
            dev.get_query_pool_results(
                self.query,
                0,
                &mut status,
                vk::QueryResultFlags::WITH_STATUS_KHR,
            )?;
            Ok(status[0])
        }
    }
}

impl Drop for Decode<'_> {
    fn drop(&mut self) {
        let dev = &self.dev;
        unsafe {
            dev.destroy_fence(self.fence, None);
            dev.destroy_query_pool(self.query, None);
            dev.destroy_command_pool(self.pool, None);
            dev.destroy_image_view(self.view, None);
            dev.destroy_image(self.image, None);
            dev.destroy_buffer(self.buffer, None);
            dev.unmap_memory(self.memory);
            dev.free_memory(self.memory, None);
            self.video.destroy_video_session(self.session, None);
            dev.destroy_device(None);
        }
    }
}
