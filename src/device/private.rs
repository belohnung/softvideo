//! Device-local private data; retire associations before handles can be reused

use crate::abi::{Allocator, Object};
use lye::{Handle, vk};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

type Key = (vk::ObjectType, u64, vk::PrivateDataSlot);

#[derive(Default)]
pub(super) struct Store(OnceLock<Mutex<HashMap<Key, u64>>>);

impl Object for vk::PrivateDataSlot {
    type Data = u8;
}

pub unsafe extern "system" fn create(
    _: vk::Device,
    _: *const vk::PrivateDataSlotCreateInfo,
    _: Allocator,
    out: *mut vk::PrivateDataSlot,
) -> vk::Result {
    unsafe { out.write(vk::PrivateDataSlot::allocate(0)) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy(device: vk::Device, slot: vk::PrivateDataSlot, _: Allocator) {
    unsafe { slot.destroy_child(device) };
}

pub(crate) unsafe fn retire<T: Handle>(device: vk::Device, handle: T) {
    if let Some(data) = unsafe { device.get() }.data.private.0.get() {
        let raw = handle.as_raw();
        data.lock().unwrap().retain(|&(kind, object, slot), _| {
            (kind != T::TYPE || object != raw)
                && (T::TYPE != vk::ObjectType::PRIVATE_DATA_SLOT || slot.as_raw() != raw)
        });
    }
}

pub unsafe extern "system" fn set(
    device: vk::Device,
    kind: vk::ObjectType,
    object: u64,
    slot: vk::PrivateDataSlot,
    value: u64,
) -> vk::Result {
    let store = &unsafe { device.get() }.data.private;
    let mut data = store.0.get_or_init(Default::default).lock().unwrap();
    if value == 0 {
        data.remove(&(kind, object, slot));
    } else {
        data.insert((kind, object, slot), value);
    }
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn get(
    device: vk::Device,
    kind: vk::ObjectType,
    object: u64,
    slot: vk::PrivateDataSlot,
    out: *mut u64,
) {
    let store = &unsafe { device.get() }.data.private;
    let value = store
        .0
        .get()
        .and_then(|data| data.lock().unwrap().get(&(kind, object, slot)).copied());
    unsafe { out.write(value.unwrap_or_default()) };
}
