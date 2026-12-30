//! Queues with work for the CPU are threads that wait there and hand the driver only what can run at
//! once. If ours has to share a queue of the driver's with the app, the app's batches wait there too:
//! one that waits for a codec would otherwise keep the codec's own work from ever running.

use super::{Device, device, key, memory::Memory};
use crate::{
    abi::{Allocator, array, find},
    command::{Command, Recorder},
};
use lye::{Handle, TaggedStructure, VkResult, vk};
use std::{
    collections::{HashMap, HashSet},
    ffi::c_int,
    sync::{Arc, Condvar, Mutex, MutexGuard, atomic::AtomicUsize, mpsc},
    thread,
};

/// Which of the driver's queues runs our queue's barriers, copies and shaders
#[derive(Clone, Copy)]
pub(super) struct Backing {
    pub family: u32,
    pub index: u32,
    pub used_by: BackingUse,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BackingUse {
    Ours,
    SharedWithApp,
}

pub(super) struct Queues {
    ours: Option<Ours>,
    /// By the app's queue: ours, and the driver's that were given commands for our query pools
    lanes: Mutex<HashMap<vk::Queue, Arc<Lane>>>,
    progress: Arc<Progress>,
    timelines: Mutex<HashSet<vk::Semaphore>>,
    memory: Arc<Memory>,
}

struct Ours {
    /// What the app holds; tells our queue from the driver's when both are the same underneath
    handle: Box<Dispatchable>,
    native: Arc<NativeQueue>,
    used_by: BackingUse,
}

#[repr(C)]
struct Dispatchable {
    // The loader finds its tables through the first word, and writes it
    dispatch: AtomicUsize,
}

struct NativeQueue {
    handle: vk::Queue,
    lock: Mutex<()>,
}

impl NativeQueue {
    /// Held while the driver works on it, as a thread of ours may share it with the app
    fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap()
    }
}

struct Lane {
    id: LaneId,
    native: Arc<NativeQueue>,
    send: Mutex<mpsc::Sender<Batch>>,
    worker: thread::JoinHandle<()>,
}

/// A lane's place in `Progress`
type LaneId = usize;

/// How far the lanes are with handing their batches to the driver
#[derive(Default)]
struct Progress {
    state: Mutex<ProgressState>,
    changed: Condvar,
}

#[derive(Default)]
struct ProgressState {
    lanes: Vec<LaneProgress>,
    /// The batch that will signal each binary semaphore or fence the driver hasn't heard of yet
    signals: HashMap<Signal, (LaneId, u64)>,
}

#[derive(Default)]
struct LaneProgress {
    accepted: u64,
    submitted: u64,
    worker: WorkerState,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum WorkerState {
    #[default]
    Running,
    /// Only the app or another queue can get it going again
    AwaitingTimelines,
    Lost,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Signal {
    Semaphore(vk::Semaphore),
    Fence(vk::Fence),
}

impl Progress {
    fn add_lane(&self) -> LaneId {
        let mut state = self.state.lock().unwrap();
        state.lanes.push(LaneProgress::default());
        state.lanes.len() - 1
    }

    fn accept(&self, lane: LaneId, batch: &Batch) -> VkResult<()> {
        let mut state = self.state.lock().unwrap();
        let progress = &mut state.lanes[lane];
        // The app was told of an earlier batch's success already; this one hears of its failure
        if progress.worker == WorkerState::Lost {
            return Err(vk::Result::ERROR_DEVICE_LOST);
        }
        progress.accepted += 1;
        let number = progress.accepted;
        state
            .signals
            .extend(batch.pending_signals().map(|s| (s, (lane, number))));
        Ok(())
    }

    fn set(&self, lane: LaneId, worker: WorkerState) {
        self.state.lock().unwrap().lanes[lane].worker = worker;
        self.changed.notify_all();
    }

    fn submitted(&self, lane: LaneId) {
        let mut state = self.state.lock().unwrap();
        state.lanes[lane].submitted += 1;
        let done = (lane, state.lanes[lane].submitted);
        state.signals.retain(|_, batch| *batch != done);
        self.changed.notify_all();
    }

    fn wait_until(&self, done: impl Fn(&ProgressState) -> bool) {
        let state = self.state.lock().unwrap();
        drop(self.changed.wait_while(state, |s| !done(s)).unwrap());
    }

    fn is_idle(&self, lane: LaneId) -> bool {
        let state = self.state.lock().unwrap();
        state.lanes[lane].reached(state.lanes[lane].accepted)
    }

    /// Until everything `lane` has accepted so far is with the driver
    fn drain(&self, lane: LaneId) -> VkResult<()> {
        let last = self.state.lock().unwrap().lanes[lane].accepted;
        self.wait_until(|s| s.lanes[lane].reached(last));
        match self.state.lock().unwrap().lanes[lane].worker {
            WorkerState::Lost => Err(vk::Result::ERROR_DEVICE_LOST),
            _ => Ok(()),
        }
    }

    /// Until the driver knows of whatever signals these. An app may only wait for a binary semaphore
    /// once all that its signal depends on is submitted, so this never waits for the app.
    fn settle(&self, signals: &[Signal]) {
        self.wait_until(|s| {
            signals.iter().all(|signal| {
                s.signals
                    .get(signal)
                    .is_none_or(|&(lane, batch)| s.lanes[lane].reached(batch))
            })
        });
    }

    /// Until no lane can hand over more by itself
    fn rest(&self) {
        self.wait_until(|s| {
            s.lanes.iter().all(|lane| {
                lane.worker == WorkerState::AwaitingTimelines || lane.reached(lane.accepted)
            })
        });
    }
}

impl LaneProgress {
    /// Whether nothing is to be expected of the batch anymore
    fn reached(&self, batch: u64) -> bool {
        self.submitted >= batch || self.worker == WorkerState::Lost
    }
}

/// Runs batches in order, codecs on its thread and the rest on one of the driver's queues
struct Runner {
    next: lye::Device,
    lane: LaneId,
    progress: Arc<Progress>,
    queue: Arc<NativeQueue>,
    timeline: vk::Semaphore,
    value: u64,
    memory: Arc<Memory>,
}

impl Runner {
    fn work(mut self, batches: mpsc::Receiver<Batch>) {
        for batch in batches {
            match unsafe { self.run(batch) } {
                Ok(()) => self.progress.submitted(self.lane),
                Err(_) => {
                    self.progress.set(self.lane, WorkerState::Lost);
                    break;
                }
            }
        }
        unsafe { self.next.destroy_semaphore(self.timeline, None) };
    }

    unsafe fn run(&mut self, batch: Batch) -> VkResult<()> {
        let Batch {
            mut waits,
            buffers,
            signals,
            fence,
        } = batch;
        if !unsafe { waits.timelines_reached(&self.next)? } {
            self.progress.set(self.lane, WorkerState::AwaitingTimelines);
            unsafe { waits.wait_for_timelines(&self.next)? };
            self.progress.set(self.lane, WorkerState::Running);
        }
        self.progress.settle(&waits.binary());
        let mut native = Vec::new();
        for (cmd, work) in buffers {
            if let Some(recording) = work {
                // Earlier barriers and copies on this queue can be the codec's input
                self.value += 1;
                let ready = Points(vec![Point::Timeline(self.timeline, self.value)]);
                unsafe {
                    self.submit(&waits, &native, &ready, vk::Fence::null())?;
                    ready.wait_for_timelines(&self.next)?;
                    self.execute(&recording);
                }
                waits = Points::default();
                native.clear();
            }
            native.push(cmd);
        }
        unsafe { self.submit(&waits, &native, &signals, fence) }
    }

    unsafe fn execute(&self, recording: &Recorder) {
        for command in &recording.commands {
            match command {
                Command::ResetQueries(q, count) => unsafe { q.reset(*count) },
                Command::CopyQueries(copy) => {
                    let _ = unsafe { copy.execute(&self.memory) };
                }
                Command::Video(scope, op, query) => {
                    let result = unsafe { op.execute(*scope, &self.memory) };
                    if let Some(q) = query {
                        unsafe { q.publish(result) };
                    }
                }
            }
        }
    }

    unsafe fn submit(
        &self,
        waits: &Points,
        buffers: &[vk::CommandBuffer],
        signals: &Points,
        fence: vk::Fence,
    ) -> VkResult<()> {
        let (wait_semaphores, wait_values) = waits.split();
        let (signal_semaphores, signal_values) = signals.split();
        let mut values = vk::TimelineSemaphoreSubmitInfo::default()
            .wait_semaphore_values(&wait_values)
            .signal_semaphore_values(&signal_values);
        let stages = vec![vk::PipelineStageFlags::ALL_COMMANDS; wait_semaphores.len()];
        let info = vk::SubmitInfo::default()
            .wait_semaphores(&wait_semaphores)
            .wait_dst_stage_mask(&stages)
            .command_buffers(buffers)
            .signal_semaphores(&signal_semaphores)
            .push(&mut values);
        let _guard = self.queue.lock();
        // The app may wait for the fence already; Mesa, which has all the drivers that lack codecs,
        // only reads it in both places
        unsafe { self.next.queue_submit(self.queue.handle, &[info], fence) }
    }
}

impl Lane {
    unsafe fn new(
        next: &lye::Device,
        native: Arc<NativeQueue>,
        progress: &Arc<Progress>,
        memory: &Arc<Memory>,
    ) -> VkResult<Self> {
        let mut ty =
            vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let info = vk::SemaphoreCreateInfo::default().push(&mut ty);
        let id = progress.add_lane();
        let runner = Runner {
            next: next.clone(),
            lane: id,
            progress: progress.clone(),
            queue: native.clone(),
            timeline: unsafe { next.create_semaphore(&info, None)? },
            value: 0,
            memory: memory.clone(),
        };
        let timeline = runner.timeline;
        let (send, batches) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("softvideo".into())
            .spawn(move || runner.work(batches))
            .map_err(|_| {
                unsafe { next.destroy_semaphore(timeline, None) };
                vk::Result::ERROR_OUT_OF_HOST_MEMORY
            })?;
        Ok(Self {
            id,
            native,
            send: Mutex::new(send),
            worker,
        })
    }

    fn run(&self, progress: &Progress, batch: Batch) -> VkResult<()> {
        progress.accept(self.id, &batch)?;
        self.send
            .lock()
            .unwrap()
            .send(batch)
            .map_err(|_| vk::Result::ERROR_DEVICE_LOST)
    }
}

impl Queues {
    pub(super) unsafe fn new(
        next: &lye::Device,
        backing: Option<Backing>,
        memory: Arc<Memory>,
    ) -> VkResult<Self> {
        let mut queues = Self {
            ours: None,
            lanes: Mutex::default(),
            progress: Arc::default(),
            timelines: Mutex::default(),
            memory,
        };
        if let Some(Backing {
            family,
            index,
            used_by,
        }) = backing
        {
            let dispatch = key(next.handle());
            let handle = unsafe { next.get_device_queue(family, index) };
            // Layers below look a queue up by this word, which the loader only sets for the app
            unsafe { (handle.as_raw() as *mut usize).write(dispatch) };
            let native = Arc::new(NativeQueue {
                handle,
                lock: Mutex::default(),
            });
            let lane =
                unsafe { Lane::new(next, native.clone(), &queues.progress, &queues.memory)? };
            let ours = Ours {
                handle: Box::new(Dispatchable {
                    dispatch: dispatch.into(),
                }),
                native,
                used_by,
            };
            queues
                .lanes
                .lock()
                .unwrap()
                .insert(ours.handle(), Arc::new(lane));
            queues.ours = Some(ours);
        }
        Ok(queues)
    }

    /// The handle the app gets for our queue
    pub(super) fn video(&self) -> vk::Queue {
        self.ours.as_ref().map_or(vk::Queue::null(), Ours::handle)
    }

    fn is_ours(&self, queue: vk::Queue) -> bool {
        self.ours.as_ref().is_some_and(|o| o.handle() == queue)
    }

    /// The driver's queue that does the work of the app's
    fn native(&self, queue: vk::Queue) -> Arc<NativeQueue> {
        if let Some(lane) = self.lane(queue) {
            return lane.native.clone();
        }
        match &self.ours {
            Some(ours) if ours.native.handle == queue => ours.native.clone(),
            // The app takes care that nobody else uses it at the same time
            _ => Arc::new(NativeQueue {
                handle: queue,
                lock: Mutex::default(),
            }),
        }
    }

    fn lane(&self, queue: vk::Queue) -> Option<Arc<Lane>> {
        self.lanes.lock().unwrap().get(&queue).cloned()
    }

    /// Once a queue has a thread, all its batches have to go there to stay in order
    unsafe fn add_lane(&self, next: &lye::Device, queue: vk::Queue) -> VkResult<Arc<Lane>> {
        let native = self.native(queue);
        let lane = unsafe { Lane::new(next, native, &self.progress, &self.memory)? };
        let lane = Arc::new(lane);
        self.lanes.lock().unwrap().insert(queue, lane.clone());
        Ok(lane)
    }

    /// Whether the driver can take the batch from the app's thread right away
    unsafe fn passes(&self, next: &lye::Device, queue: vk::Queue, batch: &Batch) -> VkResult<bool> {
        if self.is_ours(queue) || !batch.is_native() {
            return Ok(false);
        }
        if self
            .lane(queue)
            .is_some_and(|l| !self.progress.is_idle(l.id))
        {
            return Ok(false);
        }
        let shared = self
            .ours
            .as_ref()
            .is_some_and(|o| o.used_by == BackingUse::SharedWithApp);
        // Any queue's, as the shared one can come to wait for them through a binary semaphore
        Ok(!shared || unsafe { batch.waits.timelines_reached(next)? })
    }

    fn drain(&self, queue: vk::Queue) -> VkResult<()> {
        match self.lane(queue) {
            Some(lane) => self.progress.drain(lane.id),
            None => Ok(()),
        }
    }

    /// Before the app waits for query results. Some drivers give up on a query that no work they
    /// know of will write.
    pub(super) fn rest(&self) {
        self.progress.rest();
    }

    /// Before the driver waits for `semaphores`
    fn settle_all(&self, semaphores: &[vk::Semaphore]) {
        let signals: Vec<_> = semaphores.iter().copied().map(Signal::Semaphore).collect();
        self.progress.settle(&signals);
    }

    fn points(&self, semaphores: impl Iterator<Item = (vk::Semaphore, u64)>) -> Points {
        let timelines = self.timelines.lock().unwrap();
        Points(
            semaphores
                .map(|(semaphore, value)| {
                    if timelines.contains(&semaphore) {
                        Point::Timeline(semaphore, value)
                    } else {
                        Point::Binary(semaphore)
                    }
                })
                .collect(),
        )
    }

    pub(super) fn shutdown(self) {
        for (_, lane) in self.lanes.into_inner().unwrap() {
            let lane = Arc::into_inner(lane).expect("no other call uses a queue of a dying device");
            drop(lane.send);
            let _ = lane.worker.join();
        }
    }
}

impl Ours {
    fn handle(&self) -> vk::Queue {
        vk::Queue::from_raw(std::ptr::from_ref(&*self.handle) as u64)
    }
}

#[derive(Clone, Copy)]
enum Point {
    Binary(vk::Semaphore),
    Timeline(vk::Semaphore, u64),
}

#[derive(Default)]
struct Points(Vec<Point>);

impl Points {
    fn binary(&self) -> Vec<Signal> {
        self.0
            .iter()
            .filter_map(|p| match *p {
                Point::Binary(semaphore) => Some(Signal::Semaphore(semaphore)),
                Point::Timeline(..) => None,
            })
            .collect()
    }

    fn split(&self) -> (Vec<vk::Semaphore>, Vec<u64>) {
        self.0
            .iter()
            .map(|p| match *p {
                Point::Binary(semaphore) => (semaphore, 0),
                Point::Timeline(semaphore, value) => (semaphore, value),
            })
            .unzip()
    }

    unsafe fn wait_for_timelines(&self, next: &lye::Device) -> VkResult<()> {
        unsafe { self.wait(next, u64::MAX) }
    }

    unsafe fn timelines_reached(&self, next: &lye::Device) -> VkResult<bool> {
        match unsafe { self.wait(next, 0) } {
            Err(vk::Result::TIMEOUT) => Ok(false),
            result => result.map(|()| true),
        }
    }

    unsafe fn wait(&self, next: &lye::Device, timeout: u64) -> VkResult<()> {
        let (semaphores, values): (Vec<_>, Vec<_>) = self
            .0
            .iter()
            .filter_map(|p| match *p {
                Point::Binary(_) => None,
                Point::Timeline(semaphore, value) => Some((semaphore, value)),
            })
            .unzip();
        if semaphores.is_empty() {
            return Ok(());
        }
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        unsafe { next.wait_semaphores(&info, timeout) }
    }
}

struct Batch {
    waits: Points,
    buffers: Vec<(vk::CommandBuffer, Option<Arc<Recorder>>)>,
    signals: Points,
    fence: vk::Fence,
}

impl Batch {
    fn is_native(&self) -> bool {
        self.buffers.iter().all(|(_, host)| host.is_none())
    }

    /// What the driver doesn't know the batch will signal before it's handed over
    fn pending_signals(&self) -> impl Iterator<Item = Signal> {
        let fence = (!self.fence.is_null()).then_some(Signal::Fence(self.fence));
        self.signals.binary().into_iter().chain(fence)
    }
}

impl Device {
    /// Batches of one submission in order; `native` passes one that's all the driver's straight on
    unsafe fn submit(
        &self,
        queue: vk::Queue,
        batches: Vec<Batch>,
        mut native: impl FnMut(usize, vk::Fence) -> vk::Result,
    ) -> vk::Result {
        let queues = &self.queues;
        for (idx, batch) in batches.into_iter().enumerate() {
            let result = match unsafe { queues.passes(&self.next, queue, &batch) } {
                Ok(true) => {
                    queues.progress.settle(&batch.waits.binary());
                    let driver = queues.native(queue);
                    let _guard = driver.lock();
                    native(idx, batch.fence).result()
                }
                Ok(false) => match queues.lane(queue) {
                    Some(lane) => lane.run(&queues.progress, batch),
                    None => unsafe { queues.add_lane(&self.next, queue) }
                        .and_then(|lane| lane.run(&queues.progress, batch)),
                },
                Err(e) => Err(e),
            };
            if let Err(e) = result {
                return e;
            }
        }
        vk::Result::SUCCESS
    }

    fn buffers(
        &self,
        buffers: impl Iterator<Item = vk::CommandBuffer>,
    ) -> Vec<(vk::CommandBuffer, Option<Arc<Recorder>>)> {
        buffers.map(|cmd| (cmd, self.commands.work(cmd))).collect()
    }

    /// A submission without batches still signals its fence
    fn fence_only(&self, fence: vk::Fence) -> Vec<Batch> {
        vec![Batch {
            waits: Points::default(),
            buffers: Vec::new(),
            signals: Points::default(),
            fence,
        }]
    }
}

/// The fence goes with the last of `count` batches
fn fence_of(idx: usize, count: usize, fence: vk::Fence) -> vk::Fence {
    if idx + 1 == count {
        fence
    } else {
        vk::Fence::null()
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
    let infos = unsafe { array(infos, count) };
    if infos.is_empty() {
        let native = |_, fence| unsafe { submit(queue, 0, std::ptr::null(), fence) };
        return unsafe { d.submit(queue, d.fence_only(fence), native) };
    }
    let batches = infos.iter().enumerate().map(|(idx, s)| {
        let timeline = unsafe { find::<vk::TimelineSemaphoreSubmitInfo>(s.p_next) }
            .copied()
            .unwrap_or_default();
        let points = |semaphores, n, values, len| {
            let semaphores = unsafe { array(semaphores, n) }.iter().copied();
            // Without a value for each, they're all binary
            let values = unsafe { array(values, len) }.iter().copied();
            d.queues
                .points(semaphores.zip(values.chain(std::iter::repeat(0))))
        };
        Batch {
            waits: points(
                s.p_wait_semaphores,
                s.wait_semaphore_count,
                timeline.p_wait_semaphore_values,
                timeline.wait_semaphore_value_count,
            ),
            buffers: d.buffers(
                unsafe { array(s.p_command_buffers, s.command_buffer_count) }
                    .iter()
                    .copied(),
            ),
            signals: points(
                s.p_signal_semaphores,
                s.signal_semaphore_count,
                timeline.p_signal_semaphore_values,
                timeline.signal_semaphore_value_count,
            ),
            fence: fence_of(idx, infos.len(), fence),
        }
    });
    let native = |idx: usize, fence| unsafe { submit(queue, 1, &infos[idx], fence) };
    unsafe { d.submit(queue, batches.collect(), native) }
}

pub(super) unsafe extern "system" fn submit2(
    queue: vk::Queue,
    count: u32,
    infos: *const vk::SubmitInfo2,
    fence: vk::Fence,
) -> vk::Result {
    let d = device(queue);
    let submit = d.next.fp_v1_3().queue_submit2;
    let infos = unsafe { array(infos, count) };
    if infos.is_empty() {
        let native = |_, fence| unsafe { submit(queue, 0, std::ptr::null(), fence) };
        return unsafe { d.submit(queue, d.fence_only(fence), native) };
    }
    let batches = infos.iter().enumerate().map(|(idx, s)| {
        let points = |list: *const vk::SemaphoreSubmitInfo, n| {
            d.queues.points(
                unsafe { array(list, n) }
                    .iter()
                    .map(|p| (p.semaphore, p.value)),
            )
        };
        Batch {
            waits: points(s.p_wait_semaphore_infos, s.wait_semaphore_info_count),
            buffers: d.buffers(
                unsafe { array(s.p_command_buffer_infos, s.command_buffer_info_count) }
                    .iter()
                    .map(|c| c.command_buffer),
            ),
            signals: points(s.p_signal_semaphore_infos, s.signal_semaphore_info_count),
            fence: fence_of(idx, infos.len(), fence),
        }
    });
    let native = |idx: usize, fence| unsafe { submit(queue, 1, &infos[idx], fence) };
    unsafe { d.submit(queue, batches.collect(), native) }
}

pub(super) unsafe extern "system" fn wait_idle(queue: vk::Queue) -> vk::Result {
    let d = device(queue);
    if let Err(e) = d.queues.drain(queue) {
        return e;
    }
    let native = d.queues.native(queue);
    let _guard = native.lock();
    unsafe { (d.next.fp_v1_0().queue_wait_idle)(native.handle) }
}

pub(super) unsafe extern "system" fn device_wait_idle(handle: vk::Device) -> vk::Result {
    let d = device(handle);
    let lanes: Vec<_> = d.queues.lanes.lock().unwrap().values().cloned().collect();
    for lane in &lanes {
        if let Err(e) = d.queues.progress.drain(lane.id) {
            return e;
        }
    }
    // The app keeps its hands off all queues during this call, and the threads have nothing left
    unsafe { (d.next.fp_v1_0().device_wait_idle)(handle) }
}

pub(super) unsafe extern "system" fn bind_sparse(
    queue: vk::Queue,
    count: u32,
    infos: *const vk::BindSparseInfo,
    fence: vk::Fence,
) -> vk::Result {
    let d = device(queue);
    if d.queues.is_ours(queue) {
        return vk::Result::ERROR_FEATURE_NOT_PRESENT;
    }
    for info in unsafe { array(infos, count) } {
        let semaphores = unsafe { array(info.p_wait_semaphores, info.wait_semaphore_count) };
        d.queues.settle_all(semaphores);
    }
    let native = d.queues.native(queue);
    let _guard = native.lock();
    unsafe { (d.next.fp_v1_0().queue_bind_sparse)(queue, count, infos, fence) }
}

pub(super) unsafe extern "system" fn present(
    queue: vk::Queue,
    info: *const vk::PresentInfoKHR,
) -> vk::Result {
    let d = device(queue);
    let i = unsafe { &*info };
    let semaphores = unsafe { array(i.p_wait_semaphores, i.wait_semaphore_count) };
    d.queues.settle_all(semaphores);
    let native = d.queues.native(queue);
    let _guard = native.lock();
    unsafe { (d.driver.present.queue_present)(queue, info) }
}

pub(super) unsafe extern "system" fn begin_label(
    queue: vk::Queue,
    info: *const vk::DebugUtilsLabelEXT,
) {
    let d = device(queue);
    if !d.queues.is_ours(queue) {
        let native = d.queues.native(queue);
        let _guard = native.lock();
        unsafe { (d.driver.debug.queue_begin_debug_utils_label)(queue, info) };
    }
}

pub(super) unsafe extern "system" fn end_label(queue: vk::Queue) {
    let d = device(queue);
    if !d.queues.is_ours(queue) {
        let native = d.queues.native(queue);
        let _guard = native.lock();
        unsafe { (d.driver.debug.queue_end_debug_utils_label)(queue) };
    }
}

pub(super) unsafe extern "system" fn insert_label(
    queue: vk::Queue,
    info: *const vk::DebugUtilsLabelEXT,
) {
    let d = device(queue);
    if !d.queues.is_ours(queue) {
        let native = d.queues.native(queue);
        let _guard = native.lock();
        unsafe { (d.driver.debug.queue_insert_debug_utils_label)(queue, info) };
    }
}

pub(super) unsafe extern "system" fn semaphore_fd(
    handle: vk::Device,
    info: *const vk::SemaphoreGetFdInfoKHR,
    out: *mut c_int,
) -> vk::Result {
    let d = device(handle);
    let signal = Signal::Semaphore(unsafe { (*info).semaphore });
    d.queues.progress.settle(&[signal]);
    unsafe { (d.driver.semaphore_fd.get_semaphore_fd)(handle, info, out) }
}

pub(super) unsafe extern "system" fn fence_fd(
    handle: vk::Device,
    info: *const vk::FenceGetFdInfoKHR,
    out: *mut c_int,
) -> vk::Result {
    let d = device(handle);
    let signal = Signal::Fence(unsafe { (*info).fence });
    d.queues.progress.settle(&[signal]);
    unsafe { (d.driver.fence_fd.get_fence_fd)(handle, info, out) }
}

impl Device {
    /// The driver would take the handle for one of its own objects
    fn is_ours(&self, ty: vk::ObjectType, handle: u64) -> bool {
        match ty {
            vk::ObjectType::QUEUE => self.queues.is_ours(vk::Queue::from_raw(handle)),
            vk::ObjectType::QUERY_POOL => self.commands.owns(vk::QueryPool::from_raw(handle)),
            vk::ObjectType::VIDEO_SESSION_KHR | vk::ObjectType::VIDEO_SESSION_PARAMETERS_KHR => {
                self.sessions.owns(handle)
            }
            _ => false,
        }
    }
}

pub(super) unsafe extern "system" fn name_object(
    handle: vk::Device,
    info: *const vk::DebugUtilsObjectNameInfoEXT,
) -> vk::Result {
    let d = device(handle);
    let i = unsafe { &*info };
    if d.is_ours(i.object_type, i.object_handle) {
        return vk::Result::SUCCESS;
    }
    unsafe { (d.driver.debug.set_debug_utils_object_name)(handle, info) }
}

pub(super) unsafe extern "system" fn tag_object(
    handle: vk::Device,
    info: *const vk::DebugUtilsObjectTagInfoEXT,
) -> vk::Result {
    let d = device(handle);
    let i = unsafe { &*info };
    if d.is_ours(i.object_type, i.object_handle) {
        return vk::Result::SUCCESS;
    }
    unsafe { (d.driver.debug.set_debug_utils_object_tag)(handle, info) }
}

pub(super) unsafe extern "system" fn create_semaphore(
    handle: vk::Device,
    info: *const vk::SemaphoreCreateInfo,
    a: Allocator,
    out: *mut vk::Semaphore,
) -> vk::Result {
    let d = device(handle);
    let result = unsafe { (d.next.fp_v1_0().create_semaphore)(handle, info, a, out) };
    if result == vk::Result::SUCCESS
        && unsafe { find::<vk::SemaphoreTypeCreateInfo>((*info).p_next) }
            .is_some_and(|ty| ty.semaphore_type == vk::SemaphoreType::TIMELINE)
    {
        d.queues.timelines.lock().unwrap().insert(unsafe { *out });
    }
    result
}

pub(super) unsafe extern "system" fn destroy_semaphore(
    handle: vk::Device,
    semaphore: vk::Semaphore,
    a: Allocator,
) {
    let d = device(handle);
    d.queues.timelines.lock().unwrap().remove(&semaphore);
    unsafe { (d.next.fp_v1_0().destroy_semaphore)(handle, semaphore, a) };
}
