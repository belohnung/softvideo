//! Feature queries and device creation share the same Vulkan 1.0 through 1.3 feature sets

use crate::abi::{fill, find};
use lye::vk;
use std::ffi::c_void;

pub unsafe extern "system" fn features(
    _: vk::PhysicalDevice,
    out: *mut vk::PhysicalDeviceFeatures,
) {
    unsafe { out.write(vk::PhysicalDeviceFeatures::default()) };
}

pub unsafe extern "system" fn features2(
    pd: vk::PhysicalDevice,
    out: *mut vk::PhysicalDeviceFeatures2,
) {
    unsafe {
        features(pd, &raw mut (*out).features);
        Chain::Report((*out).p_next).visit();
    }
}

pub(super) unsafe fn supported(info: &vk::DeviceCreateInfo) -> bool {
    let legacy = unsafe { info.p_enabled_features.as_ref() };
    let core = unsafe { find::<vk::PhysicalDeviceFeatures2>(info.p_next) };
    let none = vk::PhysicalDeviceFeatures::default();
    legacy.is_none_or(|f| f == &none)
        && core.is_none_or(|f| f.features == none)
        && unsafe { Chain::Validate(info.p_next).visit() }
}

enum Chain {
    Report(*mut c_void),
    Validate(*const c_void),
}

impl Chain {
    unsafe fn visit(self) -> bool {
        // Each repr(C) feature payload consists of consecutive VkBool32 fields;
        // use named bounds to exclude the header, links and trailing padding
        macro_rules! feature {
            ($ty:ident, $first:ident ..= $last:ident $(, $supported:ident)*) => {{
                let available = vk::$ty::default()$(.$supported(true))*;
                match self {
                    Chain::Report(next) => unsafe { fill(next, available) },
                    Chain::Validate(next) => {
                        if let Some(request) = unsafe { find::<vk::$ty>(next) } {
                            const START: usize = std::mem::offset_of!(vk::$ty, $first);
                            const END: usize = std::mem::offset_of!(vk::$ty, $last) + size_of::<vk::Bool32>();
                            let fields = |s: &vk::$ty| std::ptr::from_ref(s).cast::<u8>().wrapping_add(START).cast::<vk::Bool32>();
                            for i in 0..(END - START) / size_of::<vk::Bool32>() {
                                if unsafe { *fields(request).add(i) != vk::FALSE && *fields(&available).add(i) == vk::FALSE } {
                                    return false;
                                }
                            }
                        }
                    }
                }
            }};
        }
        feature!(
            PhysicalDeviceVariablePointersFeatures,
            variable_pointers_storage_buffer..=variable_pointers
        );
        feature!(
            PhysicalDeviceMultiviewFeatures,
            multiview..=multiview_tessellation_shader
        );
        feature!(
            PhysicalDevice16BitStorageFeatures,
            storage_buffer16_bit_access..=storage_input_output16
        );
        feature!(
            PhysicalDeviceSamplerYcbcrConversionFeatures,
            sampler_ycbcr_conversion..=sampler_ycbcr_conversion
        );
        feature!(
            PhysicalDeviceProtectedMemoryFeatures,
            protected_memory..=protected_memory
        );
        feature!(
            PhysicalDeviceShaderDrawParametersFeatures,
            shader_draw_parameters..=shader_draw_parameters
        );
        feature!(
            PhysicalDeviceShaderSubgroupExtendedTypesFeatures,
            shader_subgroup_extended_types..=shader_subgroup_extended_types
        );
        feature!(
            PhysicalDeviceShaderFloat16Int8Features,
            shader_float16..=shader_int8
        );
        feature!(
            PhysicalDeviceHostQueryResetFeatures,
            host_query_reset..=host_query_reset,
            host_query_reset
        );
        feature!(
            PhysicalDeviceDescriptorIndexingFeatures,
            shader_input_attachment_array_dynamic_indexing..=runtime_descriptor_array
        );
        feature!(
            PhysicalDeviceTimelineSemaphoreFeatures,
            timeline_semaphore..=timeline_semaphore,
            timeline_semaphore
        );
        feature!(
            PhysicalDevice8BitStorageFeatures,
            storage_buffer8_bit_access..=storage_push_constant8
        );
        feature!(
            PhysicalDeviceVulkanMemoryModelFeatures,
            vulkan_memory_model..=vulkan_memory_model_availability_visibility_chains
        );
        feature!(
            PhysicalDeviceShaderAtomicInt64Features,
            shader_buffer_int64_atomics..=shader_shared_int64_atomics
        );
        feature!(
            PhysicalDeviceScalarBlockLayoutFeatures,
            scalar_block_layout..=scalar_block_layout
        );
        feature!(
            PhysicalDeviceUniformBufferStandardLayoutFeatures,
            uniform_buffer_standard_layout..=uniform_buffer_standard_layout
        );
        feature!(
            PhysicalDeviceBufferDeviceAddressFeatures,
            buffer_device_address..=buffer_device_address_multi_device
        );
        feature!(
            PhysicalDeviceImagelessFramebufferFeatures,
            imageless_framebuffer..=imageless_framebuffer
        );
        feature!(
            PhysicalDeviceSeparateDepthStencilLayoutsFeatures,
            separate_depth_stencil_layouts..=separate_depth_stencil_layouts
        );
        feature!(
            PhysicalDeviceVulkan11Features,
            storage_buffer16_bit_access..=shader_draw_parameters
        );
        feature!(
            PhysicalDeviceVulkan12Features,
            sampler_mirror_clamp_to_edge..=subgroup_broadcast_dynamic_id,
            timeline_semaphore,
            host_query_reset
        );
        feature!(
            PhysicalDevicePrivateDataFeatures,
            private_data..=private_data,
            private_data
        );
        feature!(
            PhysicalDeviceInlineUniformBlockFeatures,
            inline_uniform_block..=descriptor_binding_inline_uniform_block_update_after_bind
        );
        feature!(
            PhysicalDeviceMaintenance4Features,
            maintenance4..=maintenance4,
            maintenance4
        );
        feature!(
            PhysicalDeviceTextureCompressionASTCHDRFeatures,
            texture_compression_astc_hdr..=texture_compression_astc_hdr
        );
        feature!(
            PhysicalDeviceShaderDemoteToHelperInvocationFeatures,
            shader_demote_to_helper_invocation..=shader_demote_to_helper_invocation
        );
        feature!(
            PhysicalDeviceSubgroupSizeControlFeatures,
            subgroup_size_control..=compute_full_subgroups
        );
        feature!(
            PhysicalDevicePipelineCreationCacheControlFeatures,
            pipeline_creation_cache_control..=pipeline_creation_cache_control
        );
        feature!(
            PhysicalDeviceVulkan13Features,
            robust_image_access..=maintenance4,
            private_data,
            synchronization2,
            maintenance4
        );
        feature!(
            PhysicalDeviceZeroInitializeWorkgroupMemoryFeatures,
            shader_zero_initialize_workgroup_memory..=shader_zero_initialize_workgroup_memory
        );
        feature!(
            PhysicalDeviceImageRobustnessFeatures,
            robust_image_access..=robust_image_access
        );
        feature!(
            PhysicalDeviceShaderTerminateInvocationFeatures,
            shader_terminate_invocation..=shader_terminate_invocation
        );
        feature!(
            PhysicalDeviceSynchronization2Features,
            synchronization2..=synchronization2,
            synchronization2
        );
        feature!(
            PhysicalDeviceShaderIntegerDotProductFeatures,
            shader_integer_dot_product..=shader_integer_dot_product
        );
        feature!(
            PhysicalDeviceDynamicRenderingFeatures,
            dynamic_rendering..=dynamic_rendering
        );
        feature!(
            PhysicalDeviceVideoMaintenance1FeaturesKHR,
            video_maintenance1..=video_maintenance1,
            video_maintenance1
        );
        feature!(
            PhysicalDeviceVideoDecodeVP9FeaturesKHR,
            video_decode_vp9..=video_decode_vp9,
            video_decode_vp9
        );
        true
    }
}
