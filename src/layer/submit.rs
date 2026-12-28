//! Mesa signals a private timeline after incoming waits; the codec worker releases the native tail

use super::{Device, device, memory::Memory};
use crate::{
    abi::{array, find},
    command::{Command, Recorder},
};
use lye::{TaggedStructure, VkResult, vk};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
    thread,
};

#[derive(Default)]
pub(super) struct Queues(Mutex<HashMap<vk::Queue, Arc<Mutex<Lane>>>>);

struct Lane {
    next: lye::Device,
    timeline: vk::Semaphore,
    value: u64,
    send: mpsc::Sender<Message>,
    worker: thread::JoinHandle<()>,
}

enum Message {
    Run {
        ready: u64,
        recording: Arc<Recorder>,
    },
    Stop,
}

impl Lane {
    unsafe fn new(next: &lye::Device, memory: Arc<Memory>) -> VkResult<Self> {
        let mut ty =
            vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let timeline = unsafe {
            next.create_semaphore(&vk::SemaphoreCreateInfo::default().push(&mut ty), None)?
        };
        let (send, recv) = mpsc::channel();
        let device = next.clone();
        let worker = thread::Builder::new()
            .name("softvideo".into())
            .spawn(move || {
                while let Ok(Message::Run { ready, recording }) = recv.recv() {
                    let semaphores = [timeline];
                    let values = [ready];
                    let wait = vk::SemaphoreWaitInfo::default()
                        .semaphores(&semaphores)
                        .values(&values);
                    if unsafe { device.wait_semaphores(&wait, u64::MAX) }.is_err() {
                        break;
                    }
                    for command in &recording.commands {
                        match command {
                            Command::ResetQueries(q, count) => unsafe { q.reset(*count) },
                            Command::CopyQueries(copy) => {
                                let _ = unsafe { copy.execute(&memory) };
                            }
                            Command::Video(scope, op, query) => {
                                let result = unsafe { op.execute(*scope, &memory) };
                                if let Some(q) = query {
                                    unsafe { q.publish(result) };
                                }
                            }
                        }
                    }
                    drop(recording);
                    let signal = vk::SemaphoreSignalInfo::default()
                        .semaphore(timeline)
                        .value(ready + 1);
                    if unsafe { device.signal_semaphore(&signal) }.is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| {
                unsafe { next.destroy_semaphore(timeline, None) };
                vk::Result::ERROR_OUT_OF_HOST_MEMORY
            })?;
        Ok(Self {
            next: next.clone(),
            timeline,
            value: 0,
            send,
            worker,
        })
    }

    unsafe fn submit(
        &mut self,
        queue: vk::Queue,
        mut batch: Batch,
        fence: vk::Fence,
    ) -> VkResult<()> {
        let mut native = Vec::new();
        for (cmd, work) in batch.buffers {
            if let Some(recording) = work {
                let ready = self.value + 1;
                unsafe {
                    batch.waits.submit(
                        &self.next,
                        queue,
                        &native,
                        &Points::one(self.timeline, ready),
                        vk::Fence::null(),
                    )?;
                }
                self.send
                    .send(Message::Run { ready, recording })
                    .map_err(|_| vk::Result::ERROR_DEVICE_LOST)?;
                self.value = ready + 1;
                batch.waits = Points::one(self.timeline, self.value);
                native.clear();
            }
            native.push(cmd);
        }
        unsafe {
            batch
                .waits
                .submit(&self.next, queue, &native, &batch.signals, fence)
        }
    }
}

impl Queues {
    pub(super) unsafe fn shutdown(&self) {
        for (_, lane) in self.0.lock().unwrap().drain() {
            let lane = Arc::into_inner(lane).unwrap().into_inner().unwrap();
            let _ = lane.send.send(Message::Stop);
            let _ = lane.worker.join();
            unsafe { lane.next.destroy_semaphore(lane.timeline, None) };
        }
    }
}

struct Points {
    semaphores: Vec<vk::Semaphore>,
    values: Vec<u64>,
}
impl Points {
    fn one(sem: vk::Semaphore, value: u64) -> Self {
        Self {
            semaphores: vec![sem],
            values: vec![value],
        }
    }

    unsafe fn submit(
        &self,
        d: &lye::Device,
        queue: vk::Queue,
        buffers: &[vk::CommandBuffer],
        signals: &Self,
        fence: vk::Fence,
    ) -> VkResult<()> {
        let mut values = vk::TimelineSemaphoreSubmitInfo::default()
            .wait_semaphore_values(&self.values)
            .signal_semaphore_values(&signals.values);
        let stages = vec![vk::PipelineStageFlags::ALL_COMMANDS; self.semaphores.len()];
        let submit = vk::SubmitInfo::default()
            .wait_semaphores(&self.semaphores)
            .wait_dst_stage_mask(&stages)
            .command_buffers(buffers)
            .signal_semaphores(&signals.semaphores)
            .push(&mut values);
        unsafe { d.queue_submit(queue, &[submit], fence) }
    }
}

struct Batch {
    waits: Points,
    buffers: Vec<(vk::CommandBuffer, Option<Arc<Recorder>>)>,
    signals: Points,
}

impl Device {
    unsafe fn batch(&self, queue: vk::Queue, batch: Batch, fence: vk::Fence) -> vk::Result {
        let lane = {
            let mut lanes = self.queues.0.lock().unwrap();
            match lanes.entry(queue) {
                std::collections::hash_map::Entry::Occupied(e) => e.get().clone(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    let lane = match unsafe { Lane::new(&self.next, self.memory.clone()) } {
                        Ok(lane) => lane,
                        Err(e) => return e,
                    };
                    e.insert(Arc::new(Mutex::new(lane))).clone()
                }
            }
        };
        match unsafe { lane.lock().unwrap().submit(queue, batch, fence) } {
            Ok(()) => vk::Result::SUCCESS,
            Err(e) => e,
        }
    }
}

pub(super) unsafe extern "system" fn submit(
    queue: vk::Queue,
    count: u32,
    infos: *const vk::SubmitInfo,
    fence: vk::Fence,
) -> vk::Result {
    let d = device(queue);
    let submit = d.next.fp_v1_0().queue_submit;
    if count == 0 || !d.video_enabled() {
        return unsafe { submit(queue, count, infos, fence) };
    }
    for (idx, s) in unsafe { array(infos, count) }.iter().enumerate() {
        let fence = if idx + 1 == count as usize {
            fence
        } else {
            vk::Fence::null()
        };
        let buffers: Vec<_> = unsafe { array(s.p_command_buffers, s.command_buffer_count) }
            .iter()
            .map(|&cmd| (cmd, d.commands.work(cmd)))
            .collect();
        let result = if buffers.iter().all(|(_, host)| host.is_none()) {
            unsafe { submit(queue, 1, s, fence) }
        } else {
            let timeline = unsafe { find::<vk::TimelineSemaphoreSubmitInfo>(s.p_next) }
                .copied()
                .unwrap_or_default();
            let points = |sems, n, values, len| Points {
                semaphores: unsafe { array(sems, n) }.to_vec(),
                values: if len == 0 {
                    vec![0; n as usize]
                } else {
                    unsafe { array(values, len) }.to_vec()
                },
            };
            let waits = points(
                s.p_wait_semaphores,
                s.wait_semaphore_count,
                timeline.p_wait_semaphore_values,
                timeline.wait_semaphore_value_count,
            );
            let signals = points(
                s.p_signal_semaphores,
                s.signal_semaphore_count,
                timeline.p_signal_semaphore_values,
                timeline.signal_semaphore_value_count,
            );
            unsafe {
                d.batch(
                    queue,
                    Batch {
                        waits,
                        buffers,
                        signals,
                    },
                    fence,
                )
            }
        };
        if result != vk::Result::SUCCESS {
            return result;
        }
    }
    vk::Result::SUCCESS
}

pub(super) unsafe extern "system" fn submit2(
    queue: vk::Queue,
    count: u32,
    infos: *const vk::SubmitInfo2,
    fence: vk::Fence,
) -> vk::Result {
    let d = device(queue);
    let submit = d.next.fp_v1_3().queue_submit2;
    if count == 0 || !d.video_enabled() {
        return unsafe { submit(queue, count, infos, fence) };
    }
    for (idx, s) in unsafe { array(infos, count) }.iter().enumerate() {
        let fence = if idx + 1 == count as usize {
            fence
        } else {
            vk::Fence::null()
        };
        let buffers: Vec<_> =
            unsafe { array(s.p_command_buffer_infos, s.command_buffer_info_count) }
                .iter()
                .map(|c| (c.command_buffer, d.commands.work(c.command_buffer)))
                .collect();
        let result = if buffers.iter().all(|(_, host)| host.is_none()) {
            unsafe { submit(queue, 1, s, fence) }
        } else {
            let points = |ptr: *const vk::SemaphoreSubmitInfo, n| {
                let (semaphores, values) = unsafe { array(ptr, n) }
                    .iter()
                    .map(|p| (p.semaphore, p.value))
                    .unzip();
                Points { semaphores, values }
            };
            let waits = points(s.p_wait_semaphore_infos, s.wait_semaphore_info_count);
            let signals = points(s.p_signal_semaphore_infos, s.signal_semaphore_info_count);
            unsafe {
                d.batch(
                    queue,
                    Batch {
                        waits,
                        buffers,
                        signals,
                    },
                    fence,
                )
            }
        };
        if result != vk::Result::SUCCESS {
            return result;
        }
    }
    vk::Result::SUCCESS
}
