use super::*;
use crate::device;
use std::ptr::null;

struct Fixture {
    dev: vk::Device,
    a: vk::Queue,
    b: vk::Queue,
    gate: vk::Semaphore,
    binary: vk::Semaphore,
    done: vk::Fence,
}
impl Fixture {
    fn new() -> Self {
        unsafe {
            let mut dev = vk::Device::null();
            assert_eq!(
                device::create_device(
                    vk::PhysicalDevice::null(),
                    &Default::default(),
                    null(),
                    &mut dev
                ),
                vk::Result::SUCCESS
            );
            let mut a = vk::Queue::null();
            let mut b = a;
            device::queue(dev, 0, 0, &mut a);
            device::queue(dev, 1, 0, &mut b);
            let mut gate = vk::Semaphore::null();
            let mut binary = gate;
            let ty =
                vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
            create_semaphore(
                dev,
                &vk::SemaphoreCreateInfo {
                    p_next: std::ptr::from_ref(&ty).cast(),
                    ..Default::default()
                },
                null(),
                &mut gate,
            );
            create_semaphore(dev, &Default::default(), null(), &mut binary);
            let mut done = vk::Fence::null();
            create_fence(dev, &Default::default(), null(), &mut done);
            Self {
                dev,
                a,
                b,
                gate,
                binary,
                done,
            }
        }
    }
    fn block(&self) {
        unsafe {
            let wait = vk::SemaphoreSubmitInfo::default()
                .semaphore(self.gate)
                .value(7);
            let s = vk::SubmitInfo2::default().wait_semaphore_infos(std::slice::from_ref(&wait));
            assert_eq!(
                submit2(self.a, 1, &s, vk::Fence::null()),
                vk::Result::SUCCESS
            );
            assert_eq!(submit(self.a, 0, null(), self.done), vk::Result::SUCCESS);
            assert_eq!(fence_status(self.dev, self.done), vk::Result::NOT_READY);
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe {
            destroy_fence(self.dev, self.done, null());
            destroy_semaphore(self.dev, self.gate, null());
            destroy_semaphore(self.dev, self.binary, null());
            device::destroy_device(self.dev, null());
        }
    }
}
#[test]
fn host_signal_releases_the_damn_fifo() {
    unsafe {
        let f = Fixture::new();
        f.block();
        assert_eq!(device::queue_wait(f.b), vk::Result::SUCCESS);
        let dev = f.dev;
        let gate = f.gate;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                assert_eq!(
                    signal(
                        dev,
                        &vk::SemaphoreSignalInfo::default().semaphore(gate).value(7)
                    ),
                    vk::Result::SUCCESS
                )
            });
            assert_eq!(device::device_wait(dev), vk::Result::SUCCESS);
            assert_eq!(fence_status(dev, f.done), vk::Result::SUCCESS);
        });
    }
}

#[test]
fn cross_queue_submit2_releases_legacy_batches_without_eating_the_damn_binary() {
    unsafe {
        let f = Fixture::new();
        let sems = [f.binary, f.gate];
        let points = vk::TimelineSemaphoreSubmitInfo::default().wait_semaphore_values(&[123, 9]);
        let stages = [vk::PipelineStageFlags::ALL_COMMANDS; 2];
        let mut second = vk::SubmitInfo::default()
            .wait_semaphores(&sems)
            .wait_dst_stage_mask(&stages);
        second.p_next = std::ptr::from_ref(&points).cast();
        let batches = [
            vk::SubmitInfo::default().signal_semaphores(&sems[..1]),
            second,
        ];
        assert_eq!(
            submit(f.a, 2, batches.as_ptr(), f.done),
            vk::Result::SUCCESS
        );
        assert_eq!(
            wait_fences(f.dev, 1, &f.done, vk::TRUE, 0),
            vk::Result::TIMEOUT
        );
        assert_eq!(f.binary.get().value.load(Ordering::Acquire), 1);
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(f.gate)
            .value(9)];
        let s = vk::SubmitInfo2::default().signal_semaphore_infos(&signals);
        assert_eq!(submit2(f.b, 1, &s, vk::Fence::null()), vk::Result::SUCCESS);
        assert_eq!(
            wait_fences(f.dev, 1, &f.done, vk::TRUE, 0),
            vk::Result::SUCCESS
        );
        assert_eq!(f.binary.get().value.load(Ordering::Acquire), 0);
        let mut value = 0;
        counter(f.dev, f.gate, &mut value);
        assert_eq!(value, 9);
    }
}

#[test]
fn simultaneous_submit_and_signal_dont_lose_a_damn_wakeup() {
    unsafe {
        let f = Fixture::new();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let waits = [vk::SemaphoreSubmitInfo::default()
                    .semaphore(f.gate)
                    .value(7)];
                let s = vk::SubmitInfo2::default().wait_semaphore_infos(&waits);
                start.wait();
                assert_eq!(submit2(f.a, 1, &s, vk::Fence::null()), vk::Result::SUCCESS);
                assert_eq!(submit2(f.a, 0, null(), f.done), vk::Result::SUCCESS);
                assert_eq!(device::queue_wait(f.a), vk::Result::SUCCESS);
                assert_eq!(fence_status(f.dev, f.done), vk::Result::SUCCESS);
            });
            let points = vk::TimelineSemaphoreSubmitInfo::default().signal_semaphore_values(&[7]);
            let mut s = vk::SubmitInfo::default().signal_semaphores(std::slice::from_ref(&f.gate));
            s.p_next = std::ptr::from_ref(&points).cast();
            start.wait();
            assert_eq!(submit(f.b, 1, &s, vk::Fence::null()), vk::Result::SUCCESS);
        });
    }
}

#[test]
fn bad_damn_commands_reject_now_or_wake_deferred_waiters() {
    unsafe {
        use crate::command;
        let f = Fixture::new();
        let mut pool = vk::CommandPool::null();
        command::create_pool(f.dev, &Default::default(), null(), &mut pool);
        let mut cmd = vk::CommandBuffer::null();
        let alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(pool)
            .command_buffer_count(1);
        assert_eq!(
            command::allocate(f.dev, &alloc, &mut cmd),
            vk::Result::SUCCESS
        );
        // Unrecorded buffer; exercise the interpreter's error path
        let s = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd));
        assert_eq!(
            submit(f.a, 1, &s, f.done),
            vk::Result::ERROR_VALIDATION_FAILED_EXT
        );
        assert_eq!(fence_status(f.dev, f.done), vk::Result::NOT_READY);
        assert_eq!(device::queue_wait(f.a), vk::Result::SUCCESS);
        let waits = [vk::SemaphoreSubmitInfo::default()
            .semaphore(f.gate)
            .value(1)];
        let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
        let delayed = vk::SubmitInfo2::default()
            .wait_semaphore_infos(&waits)
            .command_buffer_infos(&commands);
        assert_eq!(submit2(f.a, 1, &delayed, f.done), vk::Result::SUCCESS);
        assert_eq!(
            signal(
                f.dev,
                &vk::SemaphoreSignalInfo::default()
                    .semaphore(f.gate)
                    .value(1)
            ),
            vk::Result::ERROR_DEVICE_LOST
        );
        assert_eq!(device::device_wait(f.dev), vk::Result::ERROR_DEVICE_LOST);
        assert_eq!(
            wait_fences(f.dev, 1, &f.done, vk::TRUE, u64::MAX),
            vk::Result::ERROR_DEVICE_LOST
        );
        command::destroy_pool(f.dev, pool, null());
    }
}
