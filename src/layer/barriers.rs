//! Map the layer's video layouts and queue ownership to the driver's

use super::{Device, commands::QueueOwner, device};
use crate::abi::array;
use lye::vk::{self, AccessFlags2 as Access, ImageLayout as Layout, PipelineStageFlags2 as Stage};

fn layout(value: Layout) -> Layout {
    match value {
        Layout::VIDEO_DECODE_DST_KHR
        | Layout::VIDEO_DECODE_DPB_KHR
        | Layout::VIDEO_DECODE_SRC_KHR
        | Layout::VIDEO_ENCODE_DST_KHR
        | Layout::VIDEO_ENCODE_DPB_KHR
        | Layout::VIDEO_ENCODE_SRC_KHR => Layout::GENERAL,
        other => other,
    }
}

/// What a barrier has to say to the driver about our queue and our pictures
struct Translation<'a> {
    device: &'a Device,
    /// A stage or a layout of video is ours in our commands, and everywhere if the driver has none
    ours: bool,
}

impl<'a> Translation<'a> {
    fn new(device: &'a Device, cmd: vk::CommandBuffer) -> Self {
        Self {
            device,
            ours: device.commands.queue(cmd) == QueueOwner::Ours
                || !device.software().driver_has_codecs(),
        }
    }

    fn families(&self, src: &mut u32, dst: &mut u32) {
        let software = self.device.software();
        *src = software.native(*src);
        *dst = software.native(*dst);
    }

    fn layouts(&self, image: vk::Image, old: &mut Layout, new: &mut Layout) {
        if self.ours || self.device.memory.owns(image) {
            *old = layout(*old);
            *new = layout(*new);
        }
    }

    fn scope(&self, stages: &mut Stage, access: &mut Access) {
        if self.ours {
            scope(stages, access);
        }
    }
}

fn scope(stages: &mut Stage, access: &mut Access) {
    let video = Stage::VIDEO_DECODE_KHR | Stage::VIDEO_ENCODE_KHR;
    if stages.intersects(video) {
        *stages = (*stages & !video) | Stage::HOST;
    }
    let read = Access::VIDEO_DECODE_READ_KHR | Access::VIDEO_ENCODE_READ_KHR;
    let write = Access::VIDEO_DECODE_WRITE_KHR | Access::VIDEO_ENCODE_WRITE_KHR;
    if access.intersects(read) {
        *access = (*access & !read) | Access::HOST_READ;
    }
    if access.intersects(write) {
        *access = (*access & !write) | Access::HOST_WRITE;
    }
}

pub(super) unsafe extern "system" fn barrier2(
    cmd: vk::CommandBuffer,
    info: *const vk::DependencyInfo,
) {
    let d = device(cmd);
    let t = Translation::new(&d, cmd);
    let i = unsafe { &*info };
    let mut memory = unsafe { array(i.p_memory_barriers, i.memory_barrier_count) }.to_vec();
    let mut buffers =
        unsafe { array(i.p_buffer_memory_barriers, i.buffer_memory_barrier_count) }.to_vec();
    let mut images =
        unsafe { array(i.p_image_memory_barriers, i.image_memory_barrier_count) }.to_vec();
    for b in &mut memory {
        t.scope(&mut b.src_stage_mask, &mut b.src_access_mask);
        t.scope(&mut b.dst_stage_mask, &mut b.dst_access_mask);
    }
    for b in &mut buffers {
        t.scope(&mut b.src_stage_mask, &mut b.src_access_mask);
        t.scope(&mut b.dst_stage_mask, &mut b.dst_access_mask);
        t.families(&mut b.src_queue_family_index, &mut b.dst_queue_family_index);
    }
    for b in &mut images {
        t.scope(&mut b.src_stage_mask, &mut b.src_access_mask);
        t.scope(&mut b.dst_stage_mask, &mut b.dst_access_mask);
        t.families(&mut b.src_queue_family_index, &mut b.dst_queue_family_index);
        t.layouts(b.image, &mut b.old_layout, &mut b.new_layout);
    }
    let native = i
        .memory_barriers(&memory)
        .buffer_memory_barriers(&buffers)
        .image_memory_barriers(&images);
    unsafe { d.next.cmd_pipeline_barrier2(cmd, &native) };
}

pub(super) unsafe extern "system" fn barrier(
    cmd: vk::CommandBuffer,
    src: vk::PipelineStageFlags,
    dst: vk::PipelineStageFlags,
    flags: vk::DependencyFlags,
    n: u32,
    memory: *const vk::MemoryBarrier,
    nb: u32,
    buffers: *const vk::BufferMemoryBarrier,
    ni: u32,
    images: *const vk::ImageMemoryBarrier,
) {
    let d = device(cmd);
    let t = Translation::new(&d, cmd);
    let mut buffers = unsafe { array(buffers, nb) }.to_vec();
    let mut images = unsafe { array(images, ni) }.to_vec();
    for b in &mut buffers {
        t.families(&mut b.src_queue_family_index, &mut b.dst_queue_family_index);
    }
    for b in &mut images {
        t.families(&mut b.src_queue_family_index, &mut b.dst_queue_family_index);
        t.layouts(b.image, &mut b.old_layout, &mut b.new_layout);
    }
    unsafe {
        d.next
            .cmd_pipeline_barrier(cmd, src, dst, flags, array(memory, n), &buffers, &images)
    };
}
