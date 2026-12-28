//! Native handles stay with Mesa; retain just the ranges needed by the codecs

use crate::abi::{Allocator, array, find};
use crate::memory::{Bitstream, Nv12, Picture, Planar, Planes, Rows};
use crate::profile::Layout;
use lye::{VkResult, vk};
use std::{
    collections::HashMap,
    ffi::c_void,
    ptr,
    sync::{Arc, Mutex, Weak},
};

const BOUNDS: vk::Result = vk::Result::ERROR_VALIDATION_FAILED_EXT;
const MAP_FAILED: vk::Result = vk::Result::ERROR_MEMORY_MAP_FAILED;

#[derive(Default)]
pub(crate) struct Memory {
    allocations: Mutex<HashMap<vk::DeviceMemory, Arc<Allocation>>>,
    buffers: Mutex<HashMap<vk::Buffer, Storage>>,
    images: Mutex<HashMap<vk::Image, Image>>,
    views: Mutex<HashMap<vk::ImageView, View>>,
}

struct Allocation {
    device: vk::Device,
    memory: vk::DeviceMemory,
    size: u64,
    map: vk::PFN_vkMapMemory,
    mapping: Mutex<Mapping>,
}

enum Mapping {
    Unmapped,
    Persistent(usize),
}

impl Allocation {
    // One coherent mapping shared by application subranges and codec work
    unsafe fn address(&self, offset: u64, size: u64) -> VkResult<*mut u8> {
        if offset >= self.size
            || size == 0
            || (size != vk::WHOLE_SIZE && size > self.size - offset)
            || self.size > isize::MAX as u64
        {
            return Err(MAP_FAILED);
        }
        let mut mapping = self.mapping.lock().unwrap();
        let base = match *mapping {
            Mapping::Persistent(base) => base,
            Mapping::Unmapped => {
                let mut data = ptr::null_mut();
                let result = unsafe {
                    (self.map)(
                        self.device,
                        self.memory,
                        0,
                        vk::WHOLE_SIZE,
                        vk::MemoryMapFlags::default(),
                        &mut data,
                    )
                };
                if result != vk::Result::SUCCESS {
                    return Err(result);
                }
                let base = data.expose_provenance();
                *mapping = Mapping::Persistent(base);
                base
            }
        };
        Ok(ptr::with_exposed_provenance_mut(base + offset as usize))
    }
}

struct Storage {
    size: u64,
    binding: Binding,
}

enum Binding {
    Unbound,
    Bound(Weak<Allocation>, u64),
}

impl Storage {
    fn new(size: u64) -> Self {
        Self {
            size,
            binding: Binding::Unbound,
        }
    }
    unsafe fn region(&self, offset: u64, size: u64) -> VkResult<*mut [u8]> {
        let Binding::Bound(memory, base) = &self.binding else {
            return Err(BOUNDS);
        };
        let memory = memory.upgrade().ok_or(BOUNDS)?;
        let remaining = self.size.checked_sub(offset).ok_or(BOUNDS)?;
        let size = if size == vk::WHOLE_SIZE {
            remaining
        } else {
            size
        };
        if size > remaining || self.size > memory.size.checked_sub(*base).ok_or(BOUNDS)? {
            return Err(BOUNDS);
        }
        let data = unsafe { memory.address(base + offset, size)? };
        Ok(ptr::slice_from_raw_parts_mut(data, size as usize))
    }
}

struct Image {
    storage: Storage,
    layout: Layout,
    extent: vk::Extent3D,
    layers: Vec<[vk::SubresourceLayout; 2]>,
}

struct View {
    image: vk::Image,
    base: u32,
    count: u32,
}

impl Memory {
    fn binding(&self, memory: vk::DeviceMemory, offset: u64) -> Binding {
        match self.allocations.lock().unwrap().get(&memory) {
            Some(allocation) => Binding::Bound(Arc::downgrade(allocation), offset),
            None => Binding::Unbound,
        }
    }
    unsafe fn resolve(&self, picture: Picture) -> VkResult<Planes> {
        let views = self.views.lock().unwrap();
        let view = views.get(&picture.view).ok_or(BOUNDS)?;
        if picture.layer >= view.count {
            return Err(BOUNDS);
        }
        let index = view.base.checked_add(picture.layer).ok_or(BOUNDS)?;
        let images = self.images.lock().unwrap();
        let image = images.get(&view.image).ok_or(BOUNDS)?;
        let layer = *image.layers.get(index as usize).ok_or(BOUNDS)?;
        let data = unsafe { image.storage.region(0, vk::WHOLE_SIZE)? };
        Planes::new(
            data,
            image.layout,
            image.extent.width as usize,
            image.extent.height as usize,
            layer.map(|p| p.offset),
            layer.map(|p| p.row_pitch),
        )
    }

    // Bindings remain live and synchronized through execution
    pub(crate) unsafe fn bytes(&self, stream: Bitstream) -> VkResult<*mut [u8]> {
        unsafe {
            self.buffers
                .lock()
                .unwrap()
                .get(&stream.buffer)
                .ok_or(BOUNDS)?
                .region(stream.offset, stream.size)
        }
    }
    pub(crate) unsafe fn input(
        &self,
        picture: Picture,
        visible: vk::Extent2D,
    ) -> VkResult<Nv12<'_>> {
        unsafe { self.resolve(picture)?.input(picture, visible) }
    }
    pub(crate) unsafe fn write(&self, picture: Picture, frame: Planar, rows: Rows) -> VkResult<()> {
        unsafe { self.resolve(picture)?.write(picture, frame, rows) }
    }
}

pub(super) unsafe extern "system" fn allocate(
    device: vk::Device,
    info: *const vk::MemoryAllocateInfo,
    a: Allocator,
    out: *mut vk::DeviceMemory,
) -> vk::Result {
    let d = super::device(device);
    let fp = d.next.fp_v1_0();
    let result = unsafe { (fp.allocate_memory)(device, info, a, out) };
    if result == vk::Result::SUCCESS {
        let memory = unsafe { *out };
        d.memory.allocations.lock().unwrap().insert(
            memory,
            Arc::new(Allocation {
                device,
                memory,
                size: unsafe { (*info).allocation_size },
                map: fp.map_memory,
                mapping: Mutex::new(Mapping::Unmapped),
            }),
        );
    }
    result
}

pub(super) unsafe extern "system" fn free(
    device: vk::Device,
    memory: vk::DeviceMemory,
    a: Allocator,
) {
    let d = super::device(device);
    d.memory.allocations.lock().unwrap().remove(&memory);
    // vkFreeMemory implicitly unmaps the allocation
    unsafe { (d.next.fp_v1_0().free_memory)(device, memory, a) }
}

pub(super) unsafe extern "system" fn map(
    device: vk::Device,
    memory: vk::DeviceMemory,
    offset: u64,
    size: u64,
    flags: vk::MemoryMapFlags,
    out: *mut *mut c_void,
) -> vk::Result {
    let d = super::device(device);
    if flags != vk::MemoryMapFlags::default() {
        return MAP_FAILED;
    }
    let allocation = d.memory.allocations.lock().unwrap().get(&memory).cloned();
    let Some(allocation) = allocation else {
        return MAP_FAILED;
    };
    match unsafe { allocation.address(offset, size) } {
        Ok(data) => {
            unsafe { out.write(data.cast()) };
            vk::Result::SUCCESS
        }
        Err(e) => e,
    }
}

pub(super) unsafe extern "system" fn unmap(_: vk::Device, _: vk::DeviceMemory) {}

pub(super) unsafe extern "system" fn map2(
    device: vk::Device,
    info: *const vk::MemoryMapInfo,
    out: *mut *mut c_void,
) -> vk::Result {
    let i = unsafe { &*info };
    unsafe { map(device, i.memory, i.offset, i.size, i.flags, out) }
}

pub(super) unsafe extern "system" fn unmap2(
    _: vk::Device,
    _: *const vk::MemoryUnmapInfo,
) -> vk::Result {
    vk::Result::SUCCESS
}

fn native_image(i: &mut vk::ImageCreateInfo) -> VkResult<()> {
    (i.tiling, i.usage, i.flags) =
        super::images::translate(i.format, i.image_type, i.tiling, i.usage, i.flags)?;
    i.sharing_mode = vk::SharingMode::EXCLUSIVE;
    i.queue_family_index_count = 0;
    i.p_queue_family_indices = ptr::null();
    Ok(())
}
fn native_buffer(i: &mut vk::BufferCreateInfo) {
    use vk::BufferUsageFlags as F;
    i.sharing_mode = vk::SharingMode::EXCLUSIVE;
    i.queue_family_index_count = 0;
    i.p_queue_family_indices = ptr::null();
    let video = F::VIDEO_DECODE_SRC_KHR
        | F::VIDEO_DECODE_DST_KHR
        | F::VIDEO_ENCODE_SRC_KHR
        | F::VIDEO_ENCODE_DST_KHR;
    if i.usage.intersects(video) {
        i.usage = (i.usage & !video) | F::TRANSFER_SRC | F::TRANSFER_DST;
    }
    i.flags &= !vk::BufferCreateFlags::VIDEO_PROFILE_INDEPENDENT_KHR;
}

pub(super) unsafe extern "system" fn device_image_requirements(
    device: vk::Device,
    info: *const vk::DeviceImageMemoryRequirements,
    out: *mut vk::MemoryRequirements2,
) {
    let d = super::device(device);
    let get = d.next.fp_v1_3().get_device_image_memory_requirements;
    let mut request = unsafe { *info };
    let mut create = unsafe { *request.p_create_info };
    if native_image(&mut create).is_err() {
        unsafe { (*out).memory_requirements = vk::MemoryRequirements::default() };
        return;
    }
    request.p_create_info = &create;
    unsafe { get(device, &request, out) }
}

pub(super) unsafe extern "system" fn device_buffer_requirements(
    device: vk::Device,
    info: *const vk::DeviceBufferMemoryRequirements,
    out: *mut vk::MemoryRequirements2,
) {
    let d = super::device(device);
    let get = d.next.fp_v1_3().get_device_buffer_memory_requirements;
    let mut request = unsafe { *info };
    let mut create = unsafe { *request.p_create_info };
    native_buffer(&mut create);
    request.p_create_info = &create;
    unsafe { get(device, &request, out) }
}

pub(super) unsafe extern "system" fn create_buffer(
    device: vk::Device,
    info: *const vk::BufferCreateInfo,
    a: Allocator,
    out: *mut vk::Buffer,
) -> vk::Result {
    let d = super::device(device);
    let create = d.next.fp_v1_0().create_buffer;
    let mut i = unsafe { *info };
    native_buffer(&mut i);
    let result = unsafe { create(device, &i, a, out) };
    if result == vk::Result::SUCCESS {
        d.memory
            .buffers
            .lock()
            .unwrap()
            .insert(unsafe { *out }, Storage::new(i.size));
    }
    result
}

pub(super) unsafe extern "system" fn create_image(
    device: vk::Device,
    info: *const vk::ImageCreateInfo,
    a: Allocator,
    out: *mut vk::Image,
) -> vk::Result {
    let d = super::device(device);
    let create = d.next.fp_v1_0().create_image;
    let mut i = unsafe { *info };
    let video = i.usage.intersects(super::images::video_usage());
    if video {
        if let Err(e) = unsafe { super::images::check_profile(i.format, i.p_next) } {
            return e;
        }
        if i.mip_levels != 1
            || i.samples != vk::SampleCountFlagBits::TYPE_1
            || !(i.extent.width | i.extent.height).is_multiple_of(2)
        {
            return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
        }
    }
    if let Err(e) = native_image(&mut i) {
        return e;
    }
    let result = unsafe { create(device, &i, a, out) };
    if video
        && result == vk::Result::SUCCESS
        && let Some(layout) = Layout::from_format(i.format)
    {
        let image = unsafe { *out };
        let size = unsafe { d.next.get_image_memory_requirements(image) }.size;
        // Per-layer offsets include the array stride
        let layers = (0..i.array_layers)
            .map(|array_layer| {
                [vk::ImageAspectFlags::PLANE_0, vk::ImageAspectFlags::PLANE_1].map(
                    |aspect_mask| unsafe {
                        d.next.get_image_subresource_layout(
                            image,
                            &vk::ImageSubresource {
                                aspect_mask,
                                array_layer,
                                mip_level: 0,
                            },
                        )
                    },
                )
            })
            .collect();
        d.memory.images.lock().unwrap().insert(
            image,
            Image {
                storage: Storage::new(size),
                layout,
                extent: i.extent,
                layers,
            },
        );
    }
    result
}

pub(super) unsafe extern "system" fn create_view(
    device: vk::Device,
    info: *const vk::ImageViewCreateInfo,
    a: Allocator,
    out: *mut vk::ImageView,
) -> vk::Result {
    let d = super::device(device);
    let create = d.next.fp_v1_0().create_image_view;
    let mut i = unsafe { *info };
    let video = d.memory.images.lock().unwrap().contains_key(&i.image);
    if !video {
        return unsafe { create(device, info, a, out) };
    }
    let mut native = vk::ImageViewUsageCreateInfo::default();
    let mut conversion;
    if let Some(usage) = unsafe { find::<vk::ImageViewUsageCreateInfo>(i.p_next) } {
        if usage.usage.intersects(super::images::video_usage()) {
            native.usage =
                (usage.usage & !super::images::video_usage()) | vk::ImageUsageFlags::SAMPLED;
            // Keep the application chain intact; replace the usage node in a local copy
            native.p_next = usage.p_next;
            if let Some(ycbcr) = unsafe { find::<vk::SamplerYcbcrConversionInfo>(i.p_next) }
                && unsafe { find::<vk::SamplerYcbcrConversionInfo>(usage.p_next) }.is_none()
            {
                conversion = *ycbcr;
                conversion.p_next = native.p_next;
                native.p_next = ptr::from_ref(&conversion).cast();
            }
            i.p_next = ptr::from_ref(&native).cast();
        }
    } else if i.subresource_range.aspect_mask == vk::ImageAspectFlags::COLOR {
        native.usage = vk::ImageUsageFlags::SAMPLED;
        native.p_next = i.p_next;
        i.p_next = ptr::from_ref(&native).cast();
    }
    let result = unsafe { create(device, &i, a, out) };
    if result == vk::Result::SUCCESS && i.subresource_range.base_mip_level == 0 {
        let r = i.subresource_range;
        d.memory.views.lock().unwrap().insert(
            unsafe { *out },
            View {
                image: i.image,
                base: r.base_array_layer,
                count: r.layer_count,
            },
        );
    }
    result
}

pub(super) unsafe extern "system" fn destroy_image(
    device: vk::Device,
    image: vk::Image,
    a: Allocator,
) {
    let d = super::device(device);
    d.memory.images.lock().unwrap().remove(&image);
    unsafe { (d.next.fp_v1_0().destroy_image)(device, image, a) }
}

impl Memory {
    fn bind_image(&self, image: vk::Image, memory: vk::DeviceMemory, offset: u64) {
        if let Some(resource) = self.images.lock().unwrap().get_mut(&image) {
            resource.storage.binding = self.binding(memory, offset);
        }
    }
}

pub(super) unsafe extern "system" fn bind_image(
    device: vk::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    offset: u64,
) -> vk::Result {
    let d = super::device(device);
    let result = unsafe { (d.next.fp_v1_0().bind_image_memory)(device, image, memory, offset) };
    if result == vk::Result::SUCCESS {
        d.memory.bind_image(image, memory, offset);
    }
    result
}

pub(super) unsafe extern "system" fn bind_images(
    device: vk::Device,
    n: u32,
    infos: *const vk::BindImageMemoryInfo,
) -> vk::Result {
    let d = super::device(device);
    let result = unsafe { (d.next.fp_v1_1().bind_image_memory2)(device, n, infos) };
    if result == vk::Result::SUCCESS {
        for i in unsafe { array(infos, n) } {
            d.memory.bind_image(i.image, i.memory, i.memory_offset);
        }
    }
    result
}

pub(super) unsafe extern "system" fn destroy_buffer(
    device: vk::Device,
    buffer: vk::Buffer,
    a: Allocator,
) {
    let d = super::device(device);
    d.memory.buffers.lock().unwrap().remove(&buffer);
    unsafe { (d.next.fp_v1_0().destroy_buffer)(device, buffer, a) }
}

impl Memory {
    fn bind_buffer(&self, buffer: vk::Buffer, memory: vk::DeviceMemory, offset: u64) {
        if let Some(resource) = self.buffers.lock().unwrap().get_mut(&buffer) {
            resource.binding = self.binding(memory, offset);
        }
    }
}

pub(super) unsafe extern "system" fn bind_buffer(
    device: vk::Device,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    offset: u64,
) -> vk::Result {
    let d = super::device(device);
    let result = unsafe { (d.next.fp_v1_0().bind_buffer_memory)(device, buffer, memory, offset) };
    if result == vk::Result::SUCCESS {
        d.memory.bind_buffer(buffer, memory, offset);
    }
    result
}

pub(super) unsafe extern "system" fn bind_buffers(
    device: vk::Device,
    n: u32,
    infos: *const vk::BindBufferMemoryInfo,
) -> vk::Result {
    let d = super::device(device);
    let result = unsafe { (d.next.fp_v1_1().bind_buffer_memory2)(device, n, infos) };
    if result == vk::Result::SUCCESS {
        for i in unsafe { array(infos, n) } {
            d.memory.bind_buffer(i.buffer, i.memory, i.memory_offset);
        }
    }
    result
}

pub(super) unsafe extern "system" fn destroy_view(
    device: vk::Device,
    view: vk::ImageView,
    a: Allocator,
) {
    let d = super::device(device);
    d.memory.views.lock().unwrap().remove(&view);
    unsafe { (d.next.fp_v1_0().destroy_image_view)(device, view, a) }
}
