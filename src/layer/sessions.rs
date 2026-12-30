//! Our sessions beside the driver's; which one it is follows from the queue family it's made for

use super::device;
use crate::{
    abi::{Allocator, Object},
    session::{self, Session},
};
use lye::{Handle, vk};
use std::{collections::HashSet, ffi::c_void, sync::Mutex};

/// The sessions and session parameters made here
#[derive(Default)]
pub(super) struct Sessions(Mutex<HashSet<u64>>);

impl Sessions {
    pub(super) fn owns(&self, handle: u64) -> bool {
        self.0.lock().unwrap().contains(&handle)
    }
    fn add(&self, handle: u64) {
        self.0.lock().unwrap().insert(handle);
    }
    fn remove(&self, handle: u64) -> bool {
        self.0.lock().unwrap().remove(&handle)
    }
}

pub(super) unsafe extern "system" fn create(
    d: vk::Device,
    info: *const vk::VideoSessionCreateInfoKHR,
    a: Allocator,
    out: *mut vk::VideoSessionKHR,
) -> vk::Result {
    let dev = device(d);
    let i = unsafe { &*info };
    let software = dev.software();
    if i.queue_family_index != software.family {
        return if software.driver_has_codecs() {
            unsafe { (dev.driver.video.create_video_session)(d, info, a, out) }
        } else {
            vk::Result::ERROR_VIDEO_PROFILE_FORMAT_NOT_SUPPORTED_KHR
        };
    }
    match unsafe { Session::new(i, software.codecs) } {
        Ok(session) => {
            let session = vk::VideoSessionKHR::allocate(session);
            dev.sessions.add(session.as_raw());
            unsafe { out.write(session) };
            vk::Result::SUCCESS
        }
        Err(e) => e,
    }
}

pub(super) unsafe extern "system" fn destroy(
    d: vk::Device,
    session: vk::VideoSessionKHR,
    a: Allocator,
) {
    let dev = device(d);
    if dev.sessions.remove(session.as_raw()) {
        unsafe { session.destroy() };
    } else if dev.software().driver_has_codecs() {
        unsafe { (dev.driver.video.destroy_video_session)(d, session, a) };
    }
}

pub(super) unsafe extern "system" fn requirements(
    d: vk::Device,
    session: vk::VideoSessionKHR,
    count: *mut u32,
    out: *mut vk::VideoSessionMemoryRequirementsKHR,
) -> vk::Result {
    let dev = device(d);
    if dev.sessions.owns(session.as_raw()) {
        // Codecs allocate their own working memory
        unsafe { count.write(0) };
        return vk::Result::SUCCESS;
    }
    unsafe { (dev.driver.video.get_video_session_memory_requirements)(d, session, count, out) }
}

pub(super) unsafe extern "system" fn bind(
    d: vk::Device,
    session: vk::VideoSessionKHR,
    count: u32,
    infos: *const vk::BindVideoSessionMemoryInfoKHR,
) -> vk::Result {
    let dev = device(d);
    if dev.sessions.owns(session.as_raw()) {
        return if count == 0 {
            vk::Result::SUCCESS
        } else {
            vk::Result::ERROR_VALIDATION_FAILED_EXT
        };
    }
    unsafe { (dev.driver.video.bind_video_session_memory)(d, session, count, infos) }
}

pub(super) unsafe extern "system" fn create_parameters(
    d: vk::Device,
    info: *const vk::VideoSessionParametersCreateInfoKHR,
    a: Allocator,
    out: *mut vk::VideoSessionParametersKHR,
) -> vk::Result {
    let dev = device(d);
    if !dev.sessions.owns(unsafe { (*info).video_session }.as_raw()) {
        return unsafe { (dev.driver.video.create_video_session_parameters)(d, info, a, out) };
    }
    match unsafe { session::Parameters::new(&*info) } {
        Ok(params) => {
            let params = vk::VideoSessionParametersKHR::allocate(params);
            dev.sessions.add(params.as_raw());
            unsafe { out.write(params) };
            vk::Result::SUCCESS
        }
        Err(e) => e,
    }
}

pub(super) unsafe extern "system" fn update_parameters(
    d: vk::Device,
    params: vk::VideoSessionParametersKHR,
    info: *const vk::VideoSessionParametersUpdateInfoKHR,
) -> vk::Result {
    let dev = device(d);
    if dev.sessions.owns(params.as_raw()) {
        return unsafe { session::update_parameters(params, &*info) };
    }
    unsafe { (dev.driver.video.update_video_session_parameters)(d, params, info) }
}

pub(super) unsafe extern "system" fn destroy_parameters(
    d: vk::Device,
    params: vk::VideoSessionParametersKHR,
    a: Allocator,
) {
    let dev = device(d);
    if dev.sessions.remove(params.as_raw()) {
        unsafe { params.destroy() };
    } else if dev.software().driver_has_codecs() {
        unsafe { (dev.driver.video.destroy_video_session_parameters)(d, params, a) };
    }
}

pub(super) unsafe extern "system" fn encoded_parameters(
    d: vk::Device,
    info: *const vk::VideoEncodeSessionParametersGetInfoKHR,
    feedback: *mut vk::VideoEncodeSessionParametersFeedbackInfoKHR,
    size: *mut usize,
    out: *mut c_void,
) -> vk::Result {
    let dev = device(d);
    let i = unsafe { &*info };
    if dev.sessions.owns(i.video_session_parameters.as_raw()) {
        return unsafe { session::encoded_parameters(i, feedback, size, out) };
    }
    unsafe {
        (dev.driver.encode.get_encoded_video_session_parameters)(d, info, feedback, size, out)
    }
}
