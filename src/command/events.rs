//! Host and device events share state; a host signal can resume a submitted command buffer

use super::{Command, Event, record};
use crate::abi::{Allocator, Object, array};
use lye::vk;
use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq)]
pub enum Signal {
    Set,
    Reset,
}

impl Object for vk::Event {
    type Data = Mutex<Signal>;
}

pub unsafe extern "system" fn create(
    _: vk::Device,
    _: *const vk::EventCreateInfo,
    _: Allocator,
    out: *mut vk::Event,
) -> vk::Result {
    unsafe { out.write(vk::Event::allocate(Mutex::new(Signal::Reset))) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy(device: vk::Device, event: vk::Event, _: Allocator) {
    unsafe { event.destroy_child(device) };
}

pub unsafe extern "system" fn status(_: vk::Device, event: vk::Event) -> vk::Result {
    match *unsafe { event.get() }.lock().unwrap() {
        Signal::Set => vk::Result::EVENT_SET,
        Signal::Reset => vk::Result::EVENT_RESET,
    }
}

pub unsafe extern "system" fn set(device: vk::Device, event: vk::Event) -> vk::Result {
    *unsafe { event.get() }.lock().unwrap() = Signal::Set;
    unsafe { device.get() }.data.wake.resume()
}

pub unsafe extern "system" fn reset(_: vk::Device, event: vk::Event) -> vk::Result {
    *unsafe { event.get() }.lock().unwrap() = Signal::Reset;
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn cmd_set(
    cmd: vk::CommandBuffer,
    event: vk::Event,
    _: vk::PipelineStageFlags,
) {
    unsafe { record(cmd, Event::Sync(Command::Signal(event, Signal::Set))) };
}

pub unsafe extern "system" fn cmd_reset(
    cmd: vk::CommandBuffer,
    event: vk::Event,
    _: vk::PipelineStageFlags,
) {
    unsafe { record(cmd, Event::Sync(Command::Signal(event, Signal::Reset))) };
}

pub unsafe extern "system" fn cmd_wait(
    cmd: vk::CommandBuffer,
    count: u32,
    events: *const vk::Event,
    _: vk::PipelineStageFlags,
    _: vk::PipelineStageFlags,
    _: u32,
    _: *const vk::MemoryBarrier,
    _: u32,
    _: *const vk::BufferMemoryBarrier,
    _: u32,
    _: *const vk::ImageMemoryBarrier,
) {
    unsafe { cmd_wait2(cmd, count, events, std::ptr::null()) };
}

pub unsafe extern "system" fn cmd_set2(
    cmd: vk::CommandBuffer,
    event: vk::Event,
    _: *const vk::DependencyInfo,
) {
    unsafe { cmd_set(cmd, event, vk::PipelineStageFlags::empty()) };
}

pub unsafe extern "system" fn cmd_reset2(
    cmd: vk::CommandBuffer,
    event: vk::Event,
    _: vk::PipelineStageFlags2,
) {
    unsafe { cmd_reset(cmd, event, vk::PipelineStageFlags::empty()) };
}

pub unsafe extern "system" fn cmd_wait2(
    cmd: vk::CommandBuffer,
    count: u32,
    events: *const vk::Event,
    _: *const vk::DependencyInfo,
) {
    for &event in unsafe { array(events, count) } {
        unsafe { record(cmd, Event::Sync(Command::Wait(event))) };
    }
}
