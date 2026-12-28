use super::{Command, Direction, Event, Transfer, array, record, vk};

unsafe fn transfer(cmd: vk::CommandBuffer, op: Transfer) {
    unsafe { record(cmd, Event::Outside(Command::Copy(op))) };
}

pub unsafe extern "system" fn upload(
    cmd: vk::CommandBuffer,
    buffer: vk::Buffer,
    image: vk::Image,
    _: vk::ImageLayout,
    count: u32,
    regions: *const vk::BufferImageCopy,
) {
    for &region in unsafe { array(regions, count) } {
        unsafe {
            transfer(
                cmd,
                Transfer::BufferImage {
                    direction: Direction::Upload,
                    buffer,
                    image,
                    region,
                },
            )
        };
    }
}

pub unsafe extern "system" fn download(
    cmd: vk::CommandBuffer,
    image: vk::Image,
    _: vk::ImageLayout,
    buffer: vk::Buffer,
    count: u32,
    regions: *const vk::BufferImageCopy,
) {
    for &region in unsafe { array(regions, count) } {
        unsafe {
            transfer(
                cmd,
                Transfer::BufferImage {
                    direction: Direction::Download,
                    buffer,
                    image,
                    region,
                },
            )
        };
    }
}

pub unsafe extern "system" fn fill_buffer(
    cmd: vk::CommandBuffer,
    dst: vk::Buffer,
    offset: u64,
    size: u64,
    value: u32,
) {
    unsafe {
        transfer(
            cmd,
            Transfer::Fill {
                dst,
                offset,
                size,
                value,
            },
        )
    };
}

pub unsafe extern "system" fn update_buffer(
    cmd: vk::CommandBuffer,
    dst: vk::Buffer,
    offset: u64,
    size: u64,
    data: *const std::ffi::c_void,
) {
    if !(4..=65536).contains(&size) || !size.is_multiple_of(4) || data.is_null() {
        unsafe { record(cmd, Event::Invalid) };
        return;
    }
    let bytes = unsafe { array(data.cast::<u8>(), size as u32) }.into();
    unsafe { transfer(cmd, Transfer::Update { dst, offset, bytes }) };
}

pub unsafe extern "system" fn copy_buffer(
    cmd: vk::CommandBuffer,
    src: vk::Buffer,
    dst: vk::Buffer,
    count: u32,
    regions: *const vk::BufferCopy,
) {
    for &region in unsafe { array(regions, count) } {
        unsafe { transfer(cmd, Transfer::Buffer { src, dst, region }) };
    }
}

pub unsafe extern "system" fn copy_image(
    cmd: vk::CommandBuffer,
    src: vk::Image,
    _: vk::ImageLayout,
    dst: vk::Image,
    _: vk::ImageLayout,
    count: u32,
    regions: *const vk::ImageCopy,
) {
    for &region in unsafe { array(regions, count) } {
        unsafe { transfer(cmd, Transfer::Image { src, dst, region }) };
    }
}

pub unsafe extern "system" fn copy_buffer2(
    cmd: vk::CommandBuffer,
    info: *const vk::CopyBufferInfo2,
) {
    let i = unsafe { &*info };
    for r in unsafe { array(i.p_regions, i.region_count) } {
        let region = vk::BufferCopy {
            src_offset: r.src_offset,
            dst_offset: r.dst_offset,
            size: r.size,
        };
        unsafe { copy_buffer(cmd, i.src_buffer, i.dst_buffer, 1, &region) };
    }
}

pub unsafe extern "system" fn copy_image2(cmd: vk::CommandBuffer, info: *const vk::CopyImageInfo2) {
    let i = unsafe { &*info };
    for r in unsafe { array(i.p_regions, i.region_count) } {
        let region = vk::ImageCopy {
            src_subresource: r.src_subresource,
            src_offset: r.src_offset,
            dst_subresource: r.dst_subresource,
            dst_offset: r.dst_offset,
            extent: r.extent,
        };
        unsafe {
            copy_image(
                cmd,
                i.src_image,
                i.src_image_layout,
                i.dst_image,
                i.dst_image_layout,
                1,
                &region,
            )
        };
    }
}

fn buffer_image_region(r: &vk::BufferImageCopy2) -> vk::BufferImageCopy {
    vk::BufferImageCopy {
        buffer_offset: r.buffer_offset,
        buffer_row_length: r.buffer_row_length,
        buffer_image_height: r.buffer_image_height,
        image_subresource: r.image_subresource,
        image_offset: r.image_offset,
        image_extent: r.image_extent,
    }
}

pub unsafe extern "system" fn upload2(
    cmd: vk::CommandBuffer,
    info: *const vk::CopyBufferToImageInfo2,
) {
    let i = unsafe { &*info };
    for r in unsafe { array(i.p_regions, i.region_count) } {
        let region = buffer_image_region(r);
        unsafe {
            upload(
                cmd,
                i.src_buffer,
                i.dst_image,
                i.dst_image_layout,
                1,
                &region,
            )
        };
    }
}

pub unsafe extern "system" fn download2(
    cmd: vk::CommandBuffer,
    info: *const vk::CopyImageToBufferInfo2,
) {
    let i = unsafe { &*info };
    for r in unsafe { array(i.p_regions, i.region_count) } {
        let region = buffer_image_region(r);
        unsafe {
            download(
                cmd,
                i.src_image,
                i.src_image_layout,
                i.dst_buffer,
                1,
                &region,
            )
        };
    }
}
