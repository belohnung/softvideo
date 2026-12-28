//! Picture planes over Mesa's mapped suballocations; offsets and row pitches are in bytes

use crate::profile::Layout as ImageLayout;
use lye::{VkResult, vk};

const BOUNDS: vk::Result = vk::Result::ERROR_VALIDATION_FAILED_EXT;

#[derive(Clone, Copy)]
pub struct Bitstream {
    pub buffer: vk::Buffer,
    pub offset: u64,
    pub size: u64,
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
    pub(crate) view: vk::ImageView,
    pub(crate) layer: u32,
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
}

pub(crate) struct Planes {
    layout: ImageLayout,
    width: usize,
    height: usize,
    y: *mut [u8],
    uv: *mut [u8],
    pitch: [usize; 2],
}

impl Planes {
    pub(crate) fn new(
        data: *mut [u8],
        layout: ImageLayout,
        width: usize,
        height: usize,
        offsets: [u64; 2],
        pitches: [u64; 2],
    ) -> VkResult<Self> {
        let row = width.checked_mul(layout.bytes_per_sample()).ok_or(BOUNDS)?;
        if width == 0 || height == 0 || !(width | height).is_multiple_of(2) {
            return Err(BOUNDS);
        }
        let plane = |i: usize, rows: usize| {
            let start = offsets[i];
            let pitch = pitches[i];
            let size = pitch.checked_mul(rows as u64).ok_or(BOUNDS)?;
            let end = start.checked_add(size).ok_or(BOUNDS)?;
            if pitch < row as u64 || end > data.len() as u64 {
                return Err(BOUNDS);
            }
            let ptr = data.cast::<u8>().wrapping_add(start as usize);
            Ok((std::ptr::slice_from_raw_parts_mut(ptr, size as usize), end))
        };
        let (y, y_end) = plane(0, height)?;
        let (uv, uv_end) = plane(1, height / 2)?;
        if offsets[0] < uv_end && offsets[1] < y_end {
            return Err(BOUNDS);
        }
        Ok(Self {
            layout,
            width,
            height,
            y,
            uv,
            pitch: pitches.map(|p| p as usize),
        })
    }

    pub(crate) unsafe fn input<'a>(
        self,
        picture: Picture,
        visible: vk::Extent2D,
    ) -> VkResult<Nv12<'a>> {
        if self.layout != ImageLayout::Nv12
            || self.pitch[0] != self.pitch[1]
            || visible.width > picture.extent.width
            || visible.height > picture.extent.height
            || picture.extent.width as usize > self.width
            || picture.extent.height as usize > self.height
        {
            return Err(BOUNDS);
        }
        Ok(Nv12 {
            y: unsafe { &*self.y },
            uv: unsafe { &*self.uv },
            stride: self.pitch[0],
        })
    }

    pub(crate) unsafe fn write(self, picture: Picture, frame: Planar, rows: Rows) -> VkResult<()> {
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
        if layout != self.layout
            || width > self.width
            || height > self.height / step
            || chroma_height > self.height / 2 / step
            || width > picture.extent.width as usize
            || height > picture.extent.height as usize
        {
            return Err(BOUNDS);
        }
        let (y, uv) = unsafe { (&mut *self.y, &mut *self.uv) };
        let y = y
            .chunks_exact_mut(self.pitch[0])
            .skip(first)
            .step_by(step)
            .take(height);
        let uv = uv
            .chunks_exact_mut(self.pitch[1])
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
