//! vk_layer.h; advance the loader-owned link before calling the next layer

use super::{device_proc, instance_proc, physical_proc};
use lye::{VkResult, vk};
use std::ffi::c_void;

#[repr(C)]
struct Interface {
    kind: u32,
    next: *mut c_void,
    version: u32,
    instance: Option<vk::PFN_vkGetInstanceProcAddr>,
    device: Option<vk::PFN_vkGetDeviceProcAddr>,
    physical: Option<vk::PFN_vkGetInstanceProcAddr>,
}

#[unsafe(no_mangle)]
unsafe extern "system" fn vkNegotiateLoaderLayerInterfaceVersion(
    info: *mut Interface,
) -> vk::Result {
    let Some(info) = (unsafe { info.as_mut() }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    if info.kind != 1 || info.version < 2 {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }
    info.version = 2;
    info.instance = Some(instance_proc);
    info.device = Some(device_proc);
    info.physical = Some(physical_proc);
    vk::Result::SUCCESS
}

#[repr(C)]
pub(super) struct Link<F> {
    next: *mut Self,
    pub instance: vk::PFN_vkGetInstanceProcAddr,
    pub proc: F,
}

#[repr(C)]
struct CreateInfo<F> {
    ty: vk::StructureType,
    next: *const c_void,
    function: u32,
    link: *mut Link<F>,
}

pub(super) unsafe fn advance<F: Copy>(
    chain: *const c_void,
    ty: vk::StructureType,
) -> VkResult<(vk::PFN_vkGetInstanceProcAddr, F)> {
    let mut node = chain.cast::<vk::BaseInStructure>();
    while !node.is_null() {
        unsafe {
            if (*node).s_type == ty {
                let info = node.cast_mut().cast::<CreateInfo<F>>();
                if (*info).function == 0 {
                    // VK_LAYER_LINK_INFO
                    let link = (*info)
                        .link
                        .as_ref()
                        .ok_or(vk::Result::ERROR_INITIALIZATION_FAILED)?;
                    (*info).link = link.next;
                    return Ok((link.instance, link.proc));
                }
            }
            node = (*node).p_next;
        }
    }
    Err(vk::Result::ERROR_INITIALIZATION_FAILED)
}
