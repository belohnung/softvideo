//! Host-coherent memory; keep suballocations as byte ranges until execution

use crate::abi::{Allocator, Object, array, fill};
use crate::profile::{self, Layout as ImageLayout, Profile};
use lye::{VkResult, vk};
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::{ffi::c_void, ptr::NonNull, sync::OnceLock};

const ALIGN: usize = 64;
const BOUNDS: vk::Result = vk::Result::ERROR_VALIDATION_FAILED_EXT;

pub struct Allocation {
    data: NonNull<u8>,
    layout: Layout,
}

impl Drop for Allocation {
    fn drop(&mut self) {
        unsafe { dealloc(self.data.as_ptr(), self.layout) };
    }
}

impl Object for vk::DeviceMemory {
    type Data = Allocation;
}

pub unsafe extern "system" fn allocate(
    _: vk::Device,
    info: *const vk::MemoryAllocateInfo,
    _: Allocator,
    out: *mut vk::DeviceMemory,
) -> vk::Result {
    let size = unsafe { (*info).allocation_size };
    if size == 0 || size > isize::MAX as u64 {
        return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
    }
    let Ok(layout) = Layout::from_size_align(size as usize, ALIGN) else {
        return vk::Result::ERROR_OUT_OF_DEVICE_MEMORY;
    };
    let Some(data) = NonNull::new(unsafe { alloc_zeroed(layout) }) else {
        return vk::Result::ERROR_OUT_OF_HOST_MEMORY;
    };
    unsafe { out.write(vk::DeviceMemory::allocate(Allocation { data, layout })) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn free(_: vk::Device, memory: vk::DeviceMemory, _: Allocator) {
    unsafe { memory.destroy() };
}

pub unsafe extern "system" fn map(
    _: vk::Device,
    memory: vk::DeviceMemory,
    offset: u64,
    size: u64,
    _: vk::MemoryMapFlags,
    out: *mut *mut c_void,
) -> vk::Result {
    let allocation = unsafe { memory.get() };
    let capacity = allocation.layout.size() as u64;
    if offset >= capacity || (size != vk::WHOLE_SIZE && size > capacity - offset) {
        return vk::Result::ERROR_MEMORY_MAP_FAILED;
    }
    unsafe { out.write(allocation.data.as_ptr().add(offset as usize).cast()) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn unmap(_: vk::Device, _: vk::DeviceMemory) {}
pub unsafe extern "system" fn coherent(
    _: vk::Device,
    _: u32,
    _: *const vk::MappedMemoryRange,
) -> vk::Result {
    vk::Result::SUCCESS
}

pub struct Storage {
    size: u64,
    binding: OnceLock<(vk::DeviceMemory, u64)>,
}

impl Storage {
    fn new(size: u64) -> Self {
        Self {
            size,
            binding: OnceLock::new(),
        }
    }

    fn requirements(&self) -> vk::MemoryRequirements {
        vk::MemoryRequirements {
            size: self.size,
            alignment: ALIGN as u64,
            memory_type_bits: 1,
        }
    }

    unsafe fn bind(&self, memory: vk::DeviceMemory, offset: u64) -> vk::Result {
        let capacity = unsafe { memory.get() }.layout.size() as u64;
        if !offset.is_multiple_of(ALIGN as u64)
            || offset > capacity
            || self.size > capacity - offset
            || self.binding.set((memory, offset)).is_err()
        {
            return BOUNDS;
        }
        vk::Result::SUCCESS
    }

    // Only borrow the region involved in the transfer; gpu-allocator packs many resources together
    unsafe fn region(&self, offset: u64, size: u64) -> VkResult<*mut [u8]> {
        let &(memory, base) = self.binding.get().ok_or(BOUNDS)?;
        let available = self.size.checked_sub(offset).ok_or(BOUNDS)?;
        let len = if size == vk::WHOLE_SIZE {
            available
        } else {
            size
        };
        if len > available {
            return Err(BOUNDS);
        }
        let ptr = unsafe { memory.get().data.as_ptr().add((base + offset) as usize) };
        Ok(std::ptr::slice_from_raw_parts_mut(ptr, len as usize))
    }
}

#[derive(Clone, Copy)]
pub struct Bitstream {
    pub buffer: vk::Buffer,
    pub offset: u64,
    pub size: u64,
}

impl Bitstream {
    pub unsafe fn bytes(self) -> VkResult<*mut [u8]> {
        unsafe { self.buffer.get().region(self.offset, self.size) }
    }
}

impl Object for vk::Buffer {
    type Data = Storage;
}

pub unsafe extern "system" fn create_buffer(
    _: vk::Device,
    info: *const vk::BufferCreateInfo,
    _: Allocator,
    out: *mut vk::Buffer,
) -> vk::Result {
    let info = unsafe { &*info };
    use vk::BufferUsageFlags as F;
    if info
        .usage
        .intersects(F::VIDEO_ENCODE_DST_KHR | F::VIDEO_ENCODE_SRC_KHR)
        && !crate::encode::available()
    {
        return vk::Result::ERROR_FEATURE_NOT_PRESENT;
    }
    unsafe { out.write(vk::Buffer::allocate(Storage::new(info.size))) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy_buffer(_: vk::Device, buffer: vk::Buffer, _: Allocator) {
    unsafe { buffer.destroy() };
}

pub unsafe extern "system" fn buffer_requirements(
    _: vk::Device,
    buffer: vk::Buffer,
    out: *mut vk::MemoryRequirements,
) {
    unsafe { out.write(buffer.get().requirements()) };
}

pub unsafe extern "system" fn buffer_requirements2(
    device: vk::Device,
    info: *const vk::BufferMemoryRequirementsInfo2,
    out: *mut vk::MemoryRequirements2,
) {
    unsafe {
        buffer_requirements(device, (*info).buffer, &raw mut (*out).memory_requirements);
        fill((*out).p_next, vk::MemoryDedicatedRequirements::default());
    }
}

pub unsafe extern "system" fn bind_buffer(
    _: vk::Device,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    offset: u64,
) -> vk::Result {
    unsafe { buffer.get().bind(memory, offset) }
}

pub unsafe extern "system" fn bind_buffers(
    device: vk::Device,
    n: u32,
    infos: *const vk::BindBufferMemoryInfo,
) -> vk::Result {
    for i in unsafe { array(infos, n) } {
        let result = unsafe { bind_buffer(device, i.buffer, i.memory, i.memory_offset) };
        if result != vk::Result::SUCCESS {
            return result;
        }
    }
    vk::Result::SUCCESS
}

pub struct Image {
    storage: Storage,
    layout: ImageLayout,
    width: usize,
    height: usize,
    layers: u32,
}

impl Image {
    fn pitch(&self) -> usize {
        self.width * self.layout.bytes_per_sample()
    }
    fn luma_len(&self) -> usize {
        self.pitch() * self.height
    }
    unsafe fn layer(&self, layer: u32) -> VkResult<*mut [u8]> {
        if layer >= self.layers {
            return Err(BOUNDS);
        }
        let size = (self.luma_len() * 3 / 2) as u64;
        unsafe { self.storage.region(size * u64::from(layer), size) }
    }
}

impl Object for vk::Image {
    type Data = Image;
}
impl Object for vk::ImageView {
    type Data = (vk::Image, u32);
}

pub unsafe extern "system" fn create_image(
    _: vk::Device,
    info: *const vk::ImageCreateInfo,
    _: Allocator,
    out: *mut vk::Image,
) -> vk::Result {
    let i = unsafe { &*info };
    let vk::Extent3D {
        width,
        height,
        depth,
    } = i.extent;
    let Some(layout) = ImageLayout::from_format(i.format) else {
        return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
    };
    match unsafe { Profile::picture_layout(i.p_next) } {
        Ok(Some(requested)) if layout != requested => {
            return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
        }
        Err(error) => return error,
        _ => (),
    }
    if i.image_type != vk::ImageType::TYPE_2D
        || i.tiling != vk::ImageTiling::OPTIMAL
        || !layout.usage().contains(i.usage)
        || depth != 1
        || i.mip_levels != 1
        || i.samples != vk::SampleCountFlagBits::TYPE_1
        || !(1..=profile::MAX_LAYERS).contains(&i.array_layers)
        || width.max(height) > profile::MAX_SIDE
        || width.min(height) == 0
        || (width | height) % 2 != 0
    {
        return vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
    }
    let size = u64::from(width * height) * layout.bytes_per_sample() as u64 * 3 / 2
        * u64::from(i.array_layers);
    let image = Image {
        layout,
        storage: Storage::new(size),
        width: width as usize,
        height: height as usize,
        layers: i.array_layers,
    };
    unsafe { out.write(vk::Image::allocate(image)) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy_image(_: vk::Device, image: vk::Image, _: Allocator) {
    unsafe { image.destroy() };
}

pub unsafe extern "system" fn image_requirements(
    _: vk::Device,
    image: vk::Image,
    out: *mut vk::MemoryRequirements,
) {
    unsafe { out.write(image.get().storage.requirements()) };
}

pub unsafe extern "system" fn image_requirements2(
    device: vk::Device,
    info: *const vk::ImageMemoryRequirementsInfo2,
    out: *mut vk::MemoryRequirements2,
) {
    unsafe {
        image_requirements(device, (*info).image, &raw mut (*out).memory_requirements);
        fill((*out).p_next, vk::MemoryDedicatedRequirements::default());
    }
}

pub unsafe extern "system" fn bind_image(
    _: vk::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    offset: u64,
) -> vk::Result {
    unsafe { image.get().storage.bind(memory, offset) }
}

pub unsafe extern "system" fn bind_images(
    device: vk::Device,
    n: u32,
    infos: *const vk::BindImageMemoryInfo,
) -> vk::Result {
    for i in unsafe { array(infos, n) } {
        let result = unsafe { bind_image(device, i.image, i.memory, i.memory_offset) };
        if result != vk::Result::SUCCESS {
            return result;
        }
    }
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn create_view(
    _: vk::Device,
    info: *const vk::ImageViewCreateInfo,
    _: Allocator,
    out: *mut vk::ImageView,
) -> vk::Result {
    let i = unsafe { &*info };
    unsafe {
        out.write(vk::ImageView::allocate((
            i.image,
            i.subresource_range.base_array_layer,
        )))
    };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy_view(_: vk::Device, view: vk::ImageView, _: Allocator) {
    unsafe { view.destroy() };
}

#[derive(Clone, Copy)]
pub struct Nv12<'a> {
    pub y: &'a [u8],
    pub uv: &'a [u8],
    pub stride: usize,
}

// Strides are measured in samples of the plane's native bit depth
#[derive(Clone, Copy)]
pub enum Planar<'a> {
    I420 {
        width: usize,
        height: usize,
        planes: [&'a [u8]; 3],
        strides: [usize; 3],
    },
    I010 {
        width: usize,
        height: usize,
        planes: [&'a [u16]; 3],
        strides: [usize; 3],
    },
}

#[derive(Clone, Copy)]
pub enum Rows {
    Frame,
    TopField,
    BottomField,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Picture {
    view: vk::ImageView,
    layer: u32,
    extent: vk::Extent2D,
}

impl Picture {
    pub fn from_info(info: &vk::VideoPictureResourceInfoKHR) -> VkResult<Self> {
        if info.coded_offset.x != 0 || info.coded_offset.y != 0 {
            return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
        }
        Ok(Self {
            view: info.image_view_binding,
            layer: info.base_array_layer,
            extent: info.coded_extent,
        })
    }

    unsafe fn resolve<'a>(self) -> VkResult<(&'a Image, *mut [u8])> {
        let &(image, base) = unsafe { self.view.get() };
        let image = unsafe { image.get() };
        let data = unsafe { image.layer(base.checked_add(self.layer).ok_or(BOUNDS)?)? };
        Ok((image, data))
    }

    pub unsafe fn input<'a>(self, visible: vk::Extent2D) -> VkResult<Nv12<'a>> {
        let (image, data) = unsafe { self.resolve()? };
        if image.layout != ImageLayout::Nv12
            || visible.width > self.extent.width
            || visible.height > self.extent.height
            || self.extent.width as usize > image.width
            || self.extent.height as usize > image.height
        {
            return Err(BOUNDS);
        }
        // The chroma plane follows the full image, including any padded luma rows
        let (y, uv) = unsafe { &*data }.split_at(image.luma_len());
        Ok(Nv12 {
            y,
            uv,
            stride: image.width,
        })
    }

    pub unsafe fn write(self, frame: Planar, rows: Rows) -> VkResult<()> {
        let (image, data) = unsafe { self.resolve()? };
        let (layout, width, height) = match frame {
            Planar::I420 { width, height, .. } => (ImageLayout::Nv12, width, height),
            Planar::I010 { width, height, .. } => (ImageLayout::P010, width, height),
        };
        let (first, step) = match rows {
            Rows::Frame => (0, 1),
            Rows::TopField => (0, 2),
            Rows::BottomField => (1, 2),
        };
        let chroma_height = height.div_ceil(2);
        if layout != image.layout
            || width > image.width
            || height * step > image.height
            || chroma_height * step > image.height / 2
            || width > self.extent.width as usize
            || height > self.extent.height as usize
        {
            return Err(BOUNDS);
        }
        let (y, uv) = unsafe { &mut *data }.split_at_mut(image.luma_len());
        let y = y
            .chunks_exact_mut(image.pitch())
            .skip(first)
            .step_by(step)
            .take(height);
        let uv = uv
            .chunks_exact_mut(image.pitch())
            .skip(first)
            .step_by(step)
            .take(chroma_height);
        let cw = width.div_ceil(2);
        match frame {
            Planar::I420 {
                planes: [ys, us, vs],
                strides: [sy, su, sv],
                ..
            } => {
                for (i, dst) in y.enumerate() {
                    dst[..width].copy_from_slice(ys.get(i * sy..i * sy + width).ok_or(BOUNDS)?);
                }
                for (i, dst) in uv.enumerate() {
                    let u = us.get(i * su..i * su + cw).ok_or(BOUNDS)?;
                    let v = vs.get(i * sv..i * sv + cw).ok_or(BOUNDS)?;
                    for (j, pair) in dst.as_chunks_mut::<2>().0.iter_mut().take(cw).enumerate() {
                        *pair = [u[j], v[j]];
                    }
                }
            }
            Planar::I010 {
                planes: [ys, us, vs],
                strides: [sy, su, sv],
                ..
            } => {
                // P010 stores each 10-bit value in the high bits of a 16-bit component
                for (i, dst) in y.enumerate() {
                    let samples = ys.get(i * sy..i * sy + width).ok_or(BOUNDS)?;
                    for (bytes, sample) in dst.as_chunks_mut::<2>().0.iter_mut().zip(samples) {
                        *bytes = (sample << 6).to_le_bytes();
                    }
                }
                for (i, dst) in uv.enumerate() {
                    let u = us.get(i * su..i * su + cw).ok_or(BOUNDS)?;
                    let v = vs.get(i * sv..i * sv + cw).ok_or(BOUNDS)?;
                    for (j, pair) in dst.as_chunks_mut::<4>().0.iter_mut().take(cw).enumerate() {
                        let [a, b] = (u[j] << 6).to_le_bytes();
                        let [c, d] = (v[j] << 6).to_le_bytes();
                        *pair = [a, b, c, d];
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Direction {
    Upload,
    Download,
}

pub struct Transfer {
    pub direction: Direction,
    pub buffer: vk::Buffer,
    pub image: vk::Image,
    pub region: vk::BufferImageCopy,
}

impl Transfer {
    pub unsafe fn execute(&self) -> VkResult<()> {
        let i = unsafe { self.image.get() };
        let b = unsafe { self.buffer.get() };
        let r = &self.region;
        let layers = r.image_subresource;
        // Plane 1 extents and pitches are measured in two-component chroma texels
        let sample = i.layout.bytes_per_sample();
        let (start, texel, rows) = match layers.aspect_mask {
            vk::ImageAspectFlags::PLANE_0 => (0, sample, i.height),
            vk::ImageAspectFlags::PLANE_1 => (i.luma_len(), 2 * sample, i.height / 2),
            _ => return Err(BOUNDS),
        };
        let x = usize::try_from(r.image_offset.x).map_err(|_| BOUNDS)? * texel;
        let y = usize::try_from(r.image_offset.y).map_err(|_| BOUNDS)?;
        let bytes = r.image_extent.width as usize * texel;
        let height = r.image_extent.height as usize;
        if x + bytes > i.pitch() || y + height > rows {
            return Err(BOUNDS);
        }
        let pitch = r.buffer_row_length.max(r.image_extent.width) as u64 * texel as u64;
        let image_rows = r.buffer_image_height.max(r.image_extent.height) as u64;
        for layer in 0..layers.layer_count {
            let base = layers.base_array_layer.checked_add(layer).ok_or(BOUNDS)?;
            let dst = unsafe { i.layer(base)? }.cast::<u8>();
            for row in 0..height {
                let line = u64::from(layer) * image_rows + row as u64;
                let off = line
                    .checked_mul(pitch)
                    .and_then(|n| n.checked_add(r.buffer_offset))
                    .ok_or(BOUNDS)?;
                let buffer = unsafe { b.region(off, bytes as u64)? }.cast::<u8>();
                // Bounds checked above; the submitter synchronizes access to both resources
                unsafe {
                    let image = dst.add(start + (row + y) * i.pitch() + x);
                    match self.direction {
                        Direction::Upload => image.copy_from(buffer, bytes),
                        Direction::Download => buffer.copy_from(image, bytes),
                    }
                }
            }
        }
        Ok(())
    }
}
