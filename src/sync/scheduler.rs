//! One execution lane per device; keep the running submission at the FIFO head
//! until completion so idle waits include commands executing outside the lock
use super::*;
use crate::command::{Dependency, Execution};
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::Duration,
};

type Point = (vk::Semaphore, u64);
enum Gate {
    Semaphores(Vec<Point>),
    Command(Dependency),
}

pub(super) struct Batch {
    waits: Gate,
    commands: Execution,
    signals: Vec<Point>,
}

impl Batch {
    pub(super) fn new(
        waits: impl Iterator<Item = Point>,
        commands: impl Iterator<Item = vk::CommandBuffer>,
        signals: impl Iterator<Item = Point>,
    ) -> Self {
        Self {
            waits: Gate::Semaphores(waits.collect()),
            commands: Execution::new(commands),
            signals: signals.collect(),
        }
    }

    fn ready(&self) -> bool {
        match &self.waits {
            Gate::Command(dependency) => unsafe { dependency.ready() },
            Gate::Semaphores(points) => points.iter().all(|&(s, v)| {
                let sem = unsafe { s.get() };
                sem.value.load(Ordering::Acquire)
                    >= if sem.kind == vk::SemaphoreType::BINARY {
                        1
                    } else {
                        v
                    }
            }),
        }
    }
}

struct Submission {
    batches: VecDeque<Batch>,
    fence: vk::Fence,
}

pub struct Queue {
    pub(crate) index: usize,
    pub(crate) wake: Arc<Wake>,
}
pub struct Wake {
    lock: Mutex<Scheduler>,
    changed: Condvar,
}
pub(super) struct Scheduler {
    queues: Vec<VecDeque<Submission>>,
    state: State,
}
pub(crate) enum IdleScope {
    Device,
    Queue(usize),
}

enum State {
    Scheduling,
    Running(usize),
    Lost,
}
#[derive(Clone, Copy, PartialEq)]
enum Trigger {
    Host,
    Submit(usize),
}
enum Event {
    Poll,
    Blocked(Batch),
    Completed,
    Failed(Trigger),
}
enum Effect {
    Pending,
    Ready(Batch),
    Publish(vk::Fence),
    Reject,
    DeviceLost,
}

impl Scheduler {
    fn step(&mut self, event: Event) -> Effect {
        match (&self.state, event) {
            (State::Scheduling, Event::Poll) => {
                for (index, fifo) in self.queues.iter_mut().enumerate() {
                    let Some(sub) = fifo.front_mut() else {
                        continue;
                    };
                    if sub.batches[0].ready() {
                        self.state = State::Running(index);
                        return Effect::Ready(sub.batches.pop_front().unwrap());
                    }
                }
                Effect::Pending
            }
            (State::Running(_), Event::Poll) | (State::Lost, Event::Poll) => Effect::Pending,
            (State::Running(index), Event::Blocked(batch)) => {
                self.queues[*index][0].batches.push_front(batch);
                self.state = State::Scheduling;
                Effect::Pending
            }
            (State::Running(index), Event::Completed) => {
                let fifo = &mut self.queues[*index];
                self.state = State::Scheduling;
                let fence = if fifo[0].batches.is_empty() {
                    fifo.pop_front().unwrap().fence
                } else {
                    vk::Fence::null()
                };
                Effect::Publish(fence)
            }
            (State::Running(index), Event::Failed(trigger)) => {
                let fifo = &mut self.queues[*index];
                fifo.pop_front();
                // Queue calls are externally synchronized; only the triggering submit can be the tail
                if trigger == Trigger::Submit(*index) && fifo.is_empty() {
                    self.state = State::Scheduling;
                    Effect::Reject
                } else {
                    // A deferred submit already returned; unblock its waiters without false signals
                    self.state = State::Lost;
                    Effect::DeviceLost
                }
            }
            _ => unreachable!(),
        }
    }
}

impl Queue {
    pub(super) fn enqueue(&self, mut batches: VecDeque<Batch>, fence: vk::Fence) -> vk::Result {
        // A zero-submit fence occupies its own FIFO position
        if batches.is_empty() {
            batches.push_back(Batch::new(
                std::iter::empty(),
                std::iter::empty(),
                std::iter::empty(),
            ));
        }
        let mut scheduler = self.wake.lock.lock().unwrap();
        if matches!(scheduler.state, State::Lost) {
            return vk::Result::ERROR_DEVICE_LOST;
        }
        scheduler.queues[self.index].push_back(Submission { batches, fence });
        self.wake.drive(scheduler, Trigger::Submit(self.index))
    }
}

impl Wake {
    pub(crate) fn new(count: usize) -> Self {
        Self {
            lock: Mutex::new(Scheduler {
                queues: (0..count).map(|_| VecDeque::new()).collect(),
                state: State::Scheduling,
            }),
            changed: Condvar::new(),
        }
    }

    pub(super) fn signal(&self, sem: vk::Semaphore, value: u64) -> vk::Result {
        let scheduler = self.lock.lock().unwrap();
        if matches!(scheduler.state, State::Lost) {
            return vk::Result::ERROR_DEVICE_LOST;
        }
        unsafe { sem.get() }.value.store(value, Ordering::Release);
        self.changed.notify_all();
        self.drive(scheduler, Trigger::Host)
    }

    pub(crate) fn resume(&self) -> vk::Result {
        self.drive(self.lock.lock().unwrap(), Trigger::Host)
    }

    fn drive<'a>(
        &'a self,
        mut scheduler: MutexGuard<'a, Scheduler>,
        trigger: Trigger,
    ) -> vk::Result {
        let mut status = vk::Result::SUCCESS;
        while let Effect::Ready(mut batch) = scheduler.step(Event::Poll) {
            // Vulkan keeps submitted handles alive through use; consume only after all waits pass
            if let Gate::Semaphores(points) = &batch.waits {
                for &(s, _) in points {
                    let sem = unsafe { s.get() };
                    if sem.kind == vk::SemaphoreType::BINARY {
                        sem.value.store(0, Ordering::Release);
                    }
                }
            }
            drop(scheduler);
            let result = unsafe { batch.commands.run() };
            scheduler = self.lock.lock().unwrap();
            match result {
                Ok(None) => (),
                Ok(Some(wait)) => {
                    batch.waits = Gate::Command(wait);
                    scheduler.step(Event::Blocked(batch));
                    self.changed.notify_all();
                    continue;
                }
                Err(error) => {
                    let effect = scheduler.step(Event::Failed(trigger));
                    self.changed.notify_all();
                    match effect {
                        Effect::Reject => {
                            status = error;
                            continue;
                        }
                        Effect::DeviceLost => return vk::Result::ERROR_DEVICE_LOST,
                        _ => unreachable!(),
                    }
                }
            }
            let Effect::Publish(fence) = scheduler.step(Event::Completed) else {
                unreachable!()
            };
            for (s, value) in batch.signals {
                let sem = unsafe { s.get() };
                sem.value.store(
                    if sem.kind == vk::SemaphoreType::BINARY {
                        1
                    } else {
                        value
                    },
                    Ordering::Release,
                );
            }
            if !fence.is_null() {
                unsafe { fence.get() }.store(1, Ordering::Release);
            }
            self.changed.notify_all();
        }
        status
    }

    pub(crate) fn idle(&self, scope: IdleScope) -> vk::Result {
        self.wait(u64::MAX, |scheduler| match scope {
            IdleScope::Queue(i) => scheduler.queues[i].is_empty(),
            IdleScope::Device => scheduler.queues.iter().all(VecDeque::is_empty),
        })
    }

    pub(crate) fn wait_until(&self, ready: impl Fn() -> bool) -> vk::Result {
        self.wait(u64::MAX, |_| ready())
    }

    pub(super) fn wait(&self, timeout: u64, ready: impl Fn(&Scheduler) -> bool) -> vk::Result {
        let guard = self.lock.lock().unwrap();
        let pending = |s: &mut Scheduler| !matches!(s.state, State::Lost) && !ready(s);
        let guard = match timeout {
            0 => guard,
            u64::MAX => self.changed.wait_while(guard, pending).unwrap(),
            ns => {
                self.changed
                    .wait_timeout_while(guard, Duration::from_nanos(ns), pending)
                    .unwrap()
                    .0
            }
        };
        if matches!(guard.state, State::Lost) {
            vk::Result::ERROR_DEVICE_LOST
        } else if ready(&guard) {
            vk::Result::SUCCESS
        } else {
            vk::Result::TIMEOUT
        }
    }
}
