//! Native handles stay with the driver; retain just the ranges needed by the codecs

use super::{
    Software,
    images::{PROFILES, Request, ResourceOwner, Translated},
};
use crate::abi::{Allocator, Chain, array, find};
use crate::memory::{Bitstream, Nv12, Picture, Planar, Planes, Rows};
use crate::profile::Layout;
use lye::{TaggedStructure, VkResult, vk};
use std::{
    collections::HashMap,
    ffi::c_void,
    ptr,
    sync::{Arc, Mutex, Weak},
};

const BOUNDS: vk::Result = vk::Result::ERROR_VALIDATION_FAILED_EXT;
const MAP_FAILED: vk::Result = vk::Result::ERROR_MEMORY_MAP_FAILED;

/// The device's memory types the CPU can use without flushes, as bits
#[derive(Clone, Copy)]
pub(super) struct Types {
    coherent: u32,
    /// Those of them that are also fast to read
    cached: u32,
}

/// What the CPU does with a resource
#[derive(Clone, Copy)]
enum CpuAccess {
    /// Nothing but writes or short reads, or only the driver uses it
    Coherent,
    /// Reads whole pictures
    Read,
}

impl Types {
    pub(super) unsafe fn read(next: &lye::Instance, pd: vk::PhysicalDevice) -> Self {
        use vk::MemoryPropertyFlags as F;
        let memory = unsafe { next.get_physical_device_memory_properties(pd) };
        let with = |flags| {
            (0..memory.memory_type_count)
                .filter(|&i| {
                    memory.memory_types[i as usize]
                        .property_flags
                        .contains(flags)
                })
                .fold(0, |bits, i| bits | 1 << i)
        };
        let coherent = F::HOST_VISIBLE | F::HOST_COHERENT;
        Self {
            coherent: with(coherent),
            cached: with(coherent | F::HOST_CACHED),
        }
    }

    /// Leaves the app only memory that the codecs can reach
    fn narrow(&self, requirements: &mut vk::MemoryRequirements, access: CpuAccess) {
        let bits = &mut requirements.memory_type_bits;
        *bits &= match access {
            CpuAccess::Read if *bits & self.cached != 0 => self.cached,
            _ => self.coherent,
        };
    }
}

#[derive(Default)]
pub(crate) struct Memory {
    allocations: Mutex<HashMap<vk::DeviceMemory, Arc<Allocation>>>,
    buffers: Mutex<HashMap<vk::Buffer, Buffer>>,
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
    /// Where the app asked for it, until it unmaps it; out of the codecs' reach
    Placed,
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
            Mapping::Placed => return Err(MAP_FAILED),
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

struct Buffer {
    storage: Storage,
    kind: BufferKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BufferKind {
    /// Read or written by our codecs
    Bitstream,
    Other,
}

struct Image {
    access: CpuAccess,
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
                .storage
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

    /// Whether `image` is a picture of our codecs
    pub(super) fn owns(&self, image: vk::Image) -> bool {
        self.images.lock().unwrap().contains_key(&image)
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
    // Only the driver knows how to map the others
    let coherent = d.software().memory.coherent & (1 << unsafe { (*info).memory_type_index }) != 0;
    if result == vk::Result::SUCCESS && coherent {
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
    let allocation = d.memory.allocations.lock().unwrap().get(&memory).cloned();
    let Some(allocation) = allocation.filter(|_| flags.is_empty()) else {
        return unsafe { (d.next.fp_v1_0().map_memory)(device, memory, offset, size, flags, out) };
    };
    match unsafe { allocation.address(offset, size) } {
        Ok(data) => {
            unsafe { out.write(data.cast()) };
            vk::Result::SUCCESS
        }
        Err(e) => e,
    }
}

impl Memory {
    /// Whether the driver has to unmap `memory`; a mapping shared with the codecs stays
    fn unmap(&self, memory: vk::DeviceMemory) -> bool {
        let Some(allocation) = self.allocations.lock().unwrap().get(&memory).cloned() else {
            return true;
        };
        let mut mapping = allocation.mapping.lock().unwrap();
        let placed = matches!(*mapping, Mapping::Placed);
        if placed {
            *mapping = Mapping::Unmapped;
        }
        placed
    }
}

pub(super) unsafe extern "system" fn unmap(device: vk::Device, memory: vk::DeviceMemory) {
    let d = super::device(device);
    if d.memory.unmap(memory) {
        unsafe { (d.next.fp_v1_0().unmap_memory)(device, memory) };
    }
}

pub(super) unsafe extern "system" fn map2(
    device: vk::Device,
    info: *const vk::MemoryMapInfo,
    out: *mut *mut c_void,
) -> vk::Result {
    let i = unsafe { &*info };
    if i.flags.is_empty() {
        return unsafe { map(device, i.memory, i.offset, i.size, i.flags, out) };
    }
    let d = super::device(device);
    let allocation = d.memory.allocations.lock().unwrap().get(&i.memory).cloned();
    let mut mapping = allocation.as_ref().map(|a| a.mapping.lock().unwrap());
    if matches!(mapping.as_deref(), Some(Mapping::Persistent(_))) {
        return MAP_FAILED;
    }
    let result = unsafe { (d.next.fp_v1_4().map_memory2)(device, info, out) };
    if result == vk::Result::SUCCESS
        && let Some(mapping) = mapping.as_deref_mut()
    {
        *mapping = Mapping::Placed;
    }
    result
}

pub(super) unsafe extern "system" fn unmap2(
    device: vk::Device,
    info: *const vk::MemoryUnmapInfo,
) -> vk::Result {
    let d = super::device(device);
    if d.memory.unmap(unsafe { (*info).memory }) {
        return unsafe { (d.next.fp_v1_4().unmap_memory2)(device, info) };
    }
    vk::Result::SUCCESS
}

/// Queue families a resource is shared between, as the driver counts them
struct Sharing {
    mode: vk::SharingMode,
    families: Vec<u32>,
}

impl Sharing {
    unsafe fn read(
        software: &Software,
        mode: vk::SharingMode,
        families: *const u32,
        count: u32,
    ) -> Self {
        let mut families: Vec<_> = if mode == vk::SharingMode::CONCURRENT {
            unsafe { array(families, count) }
                .iter()
                .map(|&f| software.native(f))
                .collect()
        } else {
            Vec::new()
        };
        families.sort_unstable();
        families.dedup();
        if families.len() < 2 {
            families.clear();
            return Self {
                mode: vk::SharingMode::EXCLUSIVE,
                families,
            };
        }
        Self { mode, families }
    }
}

struct NativeImage {
    // Points into the two below
    info: vk::ImageCreateInfo<'static>,
    _chain: Option<Chain>,
    _sharing: Sharing,
    layout: Option<(Layout, CpuAccess)>,
}

impl NativeImage {
    /// SAFETY: valid create info that outlives the result
    unsafe fn new(software: &Software, info: &vk::ImageCreateInfo) -> VkResult<Self> {
        let mut native = unsafe {
            std::mem::transmute::<vk::ImageCreateInfo<'_>, vk::ImageCreateInfo<'static>>(*info)
        };
        let request = Request {
            format: info.format,
            ty: info.image_type,
            tiling: info.tiling,
            usage: info.usage,
            flags: info.flags,
        };
        let mut chain = None;
        let layout = match unsafe { request.translate(software, info.p_next)? } {
            Translated::Driver => None,
            Translated::Ours(request, layout) => {
                if info.mip_levels != 1
                    || info.samples != vk::SampleCountFlagBits::TYPE_1
                    || !(info.extent.width | info.extent.height).is_multiple_of(2)
                {
                    return Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
                }
                (native.tiling, native.usage, native.flags) =
                    (request.tiling, request.usage, request.flags);
                let without = unsafe { Chain::without(info.p_next, PROFILES) };
                native.p_next = without.head;
                chain = Some(without);
                let access = if info
                    .usage
                    .contains(vk::ImageUsageFlags::VIDEO_ENCODE_SRC_KHR)
                {
                    CpuAccess::Read
                } else {
                    CpuAccess::Coherent
                };
                Some((layout, access))
            }
        };
        let sharing = unsafe {
            Sharing::read(
                software,
                info.sharing_mode,
                info.p_queue_family_indices,
                info.queue_family_index_count,
            )
        };
        native.sharing_mode = sharing.mode;
        native.queue_family_index_count = sharing.families.len() as u32;
        native.p_queue_family_indices = sharing.families.as_ptr();
        Ok(Self {
            info: native,
            _chain: chain,
            _sharing: sharing,
            layout,
        })
    }
}

struct NativeBuffer {
    // Points into the two below
    info: vk::BufferCreateInfo<'static>,
    _chain: Option<Chain>,
    _sharing: Sharing,
    kind: BufferKind,
}

impl NativeBuffer {
    /// SAFETY: valid create info that outlives the result
    unsafe fn new(software: &Software, info: &vk::BufferCreateInfo) -> VkResult<Self> {
        use vk::BufferUsageFlags as F;
        let mut native = unsafe {
            std::mem::transmute::<vk::BufferCreateInfo<'_>, vk::BufferCreateInfo<'static>>(*info)
        };
        let video = F::VIDEO_DECODE_SRC_KHR
            | F::VIDEO_DECODE_DST_KHR
            | F::VIDEO_ENCODE_SRC_KHR
            | F::VIDEO_ENCODE_DST_KHR;
        // Takes the place of the plain usage if it's there
        let extended = unsafe { find::<vk::BufferUsageFlags2CreateInfo>(info.p_next) };
        let usage = extended.map_or(info.usage, |e| F::from_raw(e.usage.as_raw() as u32));
        let mut kind = BufferKind::Other;
        let mut chain = None;
        if usage.intersects(video) && unsafe { software.owner(info.p_next)? } == ResourceOwner::Ours
        {
            kind = BufferKind::Bitstream;
            native.usage = (usage & !video) | F::TRANSFER_SRC | F::TRANSFER_DST;
            let unwanted = [PROFILES, &[vk::BufferUsageFlags2CreateInfo::STRUCTURE_TYPE]].concat();
            let without = unsafe { Chain::without(info.p_next, &unwanted) };
            native.p_next = without.head;
            chain = Some(without);
            native.flags &= !vk::BufferCreateFlags::VIDEO_PROFILE_INDEPENDENT_KHR;
        }
        let sharing = unsafe {
            Sharing::read(
                software,
                info.sharing_mode,
                info.p_queue_family_indices,
                info.queue_family_index_count,
            )
        };
        native.sharing_mode = sharing.mode;
        native.queue_family_index_count = sharing.families.len() as u32;
        native.p_queue_family_indices = sharing.families.as_ptr();
        Ok(Self {
            info: native,
            _chain: chain,
            _sharing: sharing,
            kind,
        })
    }
}

impl super::Device {
    fn narrow_image(&self, image: vk::Image, out: &mut vk::MemoryRequirements) {
        if let Some(image) = self.memory.images.lock().unwrap().get(&image) {
            self.software().memory.narrow(out, image.access);
        }
    }
    fn narrow_buffer(&self, buffer: vk::Buffer, out: &mut vk::MemoryRequirements) {
        if let Some(buffer) = self.memory.buffers.lock().unwrap().get(&buffer)
            && buffer.kind == BufferKind::Bitstream
        {
            self.software().memory.narrow(out, CpuAccess::Coherent);
        }
    }
}

pub(super) unsafe extern "system" fn image_requirements(
    device: vk::Device,
    image: vk::Image,
    out: *mut vk::MemoryRequirements,
) {
    let d = super::device(device);
    unsafe { (d.next.fp_v1_0().get_image_memory_requirements)(device, image, out) };
    d.narrow_image(image, unsafe { &mut *out });
}

pub(super) unsafe extern "system" fn image_requirements2(
    device: vk::Device,
    info: *const vk::ImageMemoryRequirementsInfo2,
    out: *mut vk::MemoryRequirements2,
) {
    let d = super::device(device);
    unsafe { (d.next.fp_v1_1().get_image_memory_requirements2)(device, info, out) };
    unsafe { d.narrow_image((*info).image, &mut (*out).memory_requirements) };
}

pub(super) unsafe extern "system" fn buffer_requirements(
    device: vk::Device,
    buffer: vk::Buffer,
    out: *mut vk::MemoryRequirements,
) {
    let d = super::device(device);
    unsafe { (d.next.fp_v1_0().get_buffer_memory_requirements)(device, buffer, out) };
    d.narrow_buffer(buffer, unsafe { &mut *out });
}

pub(super) unsafe extern "system" fn buffer_requirements2(
    device: vk::Device,
    info: *const vk::BufferMemoryRequirementsInfo2,
    out: *mut vk::MemoryRequirements2,
) {
    let d = super::device(device);
    unsafe { (d.next.fp_v1_1().get_buffer_memory_requirements2)(device, info, out) };
    unsafe { d.narrow_buffer((*info).buffer, &mut (*out).memory_requirements) };
}

pub(super) unsafe extern "system" fn device_image_requirements(
    device: vk::Device,
    info: *const vk::DeviceImageMemoryRequirements,
    out: *mut vk::MemoryRequirements2,
) {
    let d = super::device(device);
    let get = d.next.fp_v1_3().get_device_image_memory_requirements;
    let mut request = unsafe { *info };
    let Ok(native) = (unsafe { NativeImage::new(d.software(), &*request.p_create_info) }) else {
        unsafe { (*out).memory_requirements = vk::MemoryRequirements::default() };
        return;
    };
    request.p_create_info = &native.info;
    unsafe { get(device, &request, out) };
    if let Some((_, access)) = native.layout {
        let out = unsafe { &mut (*out).memory_requirements };
        d.software().memory.narrow(out, access);
    }
}

pub(super) unsafe extern "system" fn device_image_sparse_requirements(
    device: vk::Device,
    info: *const vk::DeviceImageMemoryRequirements,
    count: *mut u32,
    out: *mut vk::SparseImageMemoryRequirements2,
) {
    let d = super::device(device);
    let get = d.next.fp_v1_3().get_device_image_sparse_memory_requirements;
    let mut request = unsafe { *info };
    let Ok(native) = (unsafe { NativeImage::new(d.software(), &*request.p_create_info) }) else {
        return unsafe { count.write(0) };
    };
    request.p_create_info = &native.info;
    unsafe { get(device, &request, count, out) };
}

pub(super) unsafe extern "system" fn device_image_layout(
    device: vk::Device,
    info: *const vk::DeviceImageSubresourceInfo,
    out: *mut vk::SubresourceLayout2,
) {
    let d = super::device(device);
    let get = d.next.fp_v1_4().get_device_image_subresource_layout;
    let mut request = unsafe { *info };
    let Ok(native) = (unsafe { NativeImage::new(d.software(), &*request.p_create_info) }) else {
        unsafe { (*out).subresource_layout = Default::default() };
        return;
    };
    request.p_create_info = &native.info;
    unsafe { get(device, &request, out) };
}

pub(super) unsafe extern "system" fn device_buffer_requirements(
    device: vk::Device,
    info: *const vk::DeviceBufferMemoryRequirements,
    out: *mut vk::MemoryRequirements2,
) {
    let d = super::device(device);
    let get = d.next.fp_v1_3().get_device_buffer_memory_requirements;
    let mut request = unsafe { *info };
    let Ok(native) = (unsafe { NativeBuffer::new(d.software(), &*request.p_create_info) }) else {
        unsafe { (*out).memory_requirements = vk::MemoryRequirements::default() };
        return;
    };
    request.p_create_info = &native.info;
    unsafe { get(device, &request, out) };
    if native.kind == BufferKind::Bitstream {
        let out = unsafe { &mut (*out).memory_requirements };
        d.software().memory.narrow(out, CpuAccess::Coherent);
    }
}

pub(super) unsafe extern "system" fn create_buffer(
    device: vk::Device,
    info: *const vk::BufferCreateInfo,
    a: Allocator,
    out: *mut vk::Buffer,
) -> vk::Result {
    let d = super::device(device);
    let create = d.next.fp_v1_0().create_buffer;
    let native = match unsafe { NativeBuffer::new(d.software(), &*info) } {
        Ok(native) => native,
        Err(e) => return e,
    };
    let result = unsafe { create(device, &native.info, a, out) };
    if result == vk::Result::SUCCESS {
        d.memory.buffers.lock().unwrap().insert(
            unsafe { *out },
            Buffer {
                storage: Storage::new(native.info.size),
                kind: native.kind,
            },
        );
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
    let native = match unsafe { NativeImage::new(d.software(), &*info) } {
        Ok(native) => native,
        Err(e) => return e,
    };
    let i = &native.info;
    let result = unsafe { create(device, i, a, out) };
    if result == vk::Result::SUCCESS
        && let Some((layout, access)) = native.layout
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
                access,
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
    if !d.memory.owns(i.image) {
        return unsafe { create(device, info, a, out) };
    }
    let conversion = unsafe { find::<vk::SamplerYcbcrConversionInfo>(i.p_next) };
    let asked = unsafe { find::<vk::ImageViewUsageCreateInfo>(i.p_next) };
    let video = super::images::video_usage();
    let usage = match asked {
        Some(asked) => asked.usage & !video,
        None if i.subresource_range.aspect_mask != vk::ImageAspectFlags::COLOR => {
            vk::ImageUsageFlags::empty()
        }
        // Whole pictures can only be sampled through a conversion
        None if conversion.is_some() => vk::ImageUsageFlags::SAMPLED,
        None => vk::ImageUsageFlags::TRANSFER_SRC,
    };
    let chain =
        unsafe { Chain::without(i.p_next, &[vk::ImageViewUsageCreateInfo::STRUCTURE_TYPE]) };
    let mut native = vk::ImageViewUsageCreateInfo::default().usage(usage);
    if asked.is_some_and(|asked| asked.usage.intersects(video)) && usage.is_empty() {
        // The codecs only need the handle
        native.usage = vk::ImageUsageFlags::TRANSFER_SRC;
    }
    if !native.usage.is_empty() {
        native.p_next = chain.head;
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
            resource.storage.binding = self.binding(memory, offset);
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
