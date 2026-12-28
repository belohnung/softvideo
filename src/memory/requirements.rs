use super::{Image, Object, Storage, vk};

pub unsafe extern "system" fn device_buffer_requirements(
    _: vk::Device,
    info: *const vk::DeviceBufferMemoryRequirements,
    out: *mut vk::MemoryRequirements2,
) {
    unsafe { Storage::new((*(*info).p_create_info).size).requirements2(out) };
}

pub unsafe extern "system" fn device_image_requirements(
    _: vk::Device,
    info: *const vk::DeviceImageMemoryRequirements,
    out: *mut vk::MemoryRequirements2,
) {
    match unsafe { Image::new(&*(*info).p_create_info) } {
        Ok(image) => unsafe { image.storage.requirements2(out) },
        Err(_) => unsafe { (*out).memory_requirements = vk::MemoryRequirements::default() },
    }
}

pub unsafe extern "system" fn sparse_requirements(
    _: vk::Device,
    _: vk::Image,
    count: *mut u32,
    _: *mut vk::SparseImageMemoryRequirements,
) {
    unsafe { count.write(0) };
}

pub unsafe extern "system" fn sparse_requirements2(
    _: vk::Device,
    _: *const vk::ImageSparseMemoryRequirementsInfo2,
    count: *mut u32,
    _: *mut vk::SparseImageMemoryRequirements2,
) {
    unsafe { count.write(0) };
}

pub unsafe extern "system" fn device_sparse_requirements(
    _: vk::Device,
    _: *const vk::DeviceImageMemoryRequirements,
    count: *mut u32,
    _: *mut vk::SparseImageMemoryRequirements2,
) {
    unsafe { count.write(0) };
}

// All allocations are fully backed; no lazy memory type
pub unsafe extern "system" fn commitment(_: vk::Device, memory: vk::DeviceMemory, out: *mut u64) {
    unsafe { out.write(memory.get().layout.size() as u64) };
}

pub unsafe extern "system" fn subresource_layout(
    _: vk::Device,
    image: vk::Image,
    subresource: *const vk::ImageSubresource,
    out: *mut vk::SubresourceLayout,
) {
    let image = unsafe { image.get() };
    let sub = unsafe { &*subresource };
    let luma = image.luma_len() as u64;
    let array_pitch = image.layer_size();
    let (base, size) = match sub.aspect_mask {
        vk::ImageAspectFlags::PLANE_0 => (0, luma),
        vk::ImageAspectFlags::PLANE_1 => (luma, array_pitch - luma),
        _ => (0, array_pitch),
    };
    unsafe {
        out.write(vk::SubresourceLayout {
            offset: u64::from(sub.array_layer) * array_pitch + base,
            size,
            row_pitch: image.pitch() as u64,
            array_pitch,
            depth_pitch: 0,
        })
    };
}
