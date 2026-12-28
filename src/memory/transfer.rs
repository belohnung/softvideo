use super::{BOUNDS, Image, Object, Storage, VkResult, vk};

pub enum Direction {
    Upload,
    Download,
}

pub enum Transfer {
    Fill {
        dst: vk::Buffer,
        offset: u64,
        size: u64,
        value: u32,
    },
    Update {
        dst: vk::Buffer,
        offset: u64,
        bytes: Box<[u8]>,
    },
    Buffer {
        src: vk::Buffer,
        dst: vk::Buffer,
        region: vk::BufferCopy,
    },
    Image {
        src: vk::Image,
        dst: vk::Image,
        region: vk::ImageCopy,
    },
    BufferImage {
        direction: Direction,
        buffer: vk::Buffer,
        image: vk::Image,
        region: vk::BufferImageCopy,
    },
}

// Byte strides; only the last copied row needs to fit, excluding trailing padding
struct Surface {
    start: *mut u8,
    pitch: usize,
    layer_stride: usize,
    texel: usize,
    layers: u32,
}

impl Surface {
    unsafe fn plane(
        image: &Image,
        sub: vk::ImageSubresourceLayers,
        offset: vk::Offset3D,
        extent: vk::Extent3D,
    ) -> VkResult<Self> {
        let sample = image.layout.bytes_per_sample();
        let (base, texel, rows) = match sub.aspect_mask {
            vk::ImageAspectFlags::PLANE_0 => (0, sample, image.height),
            vk::ImageAspectFlags::PLANE_1 => (image.luma_len(), 2 * sample, image.height / 2),
            _ => return Err(BOUNDS),
        };
        let x = usize::try_from(offset.x).map_err(|_| BOUNDS)?;
        let y = usize::try_from(offset.y).map_err(|_| BOUNDS)?;
        if sub.mip_level != 0
            || offset.z != 0
            || extent.depth != 1
            || extent.width == 0
            || extent.height == 0
            || sub.layer_count == 0
            || sub.layer_count > image.layers
            || sub.base_array_layer > image.layers - sub.layer_count
            || x > image.pitch() / texel
            || extent.width as usize > image.pitch() / texel - x
            || y > rows
            || extent.height as usize > rows - y
        {
            return Err(BOUNDS);
        }
        let pitch = image.pitch();
        let layer = unsafe { image.layer(sub.base_array_layer)? };
        Ok(Self {
            start: unsafe { layer.cast::<u8>().add(base + y * pitch + x * texel) },
            pitch,
            layer_stride: layer.len(),
            texel,
            layers: sub.layer_count,
        })
    }

    unsafe fn buffer(&self, storage: &Storage, r: &vk::BufferImageCopy) -> VkResult<Self> {
        let w = r.image_extent.width;
        let h = r.image_extent.height;
        if (r.buffer_row_length != 0 && r.buffer_row_length < w)
            || (r.buffer_image_height != 0 && r.buffer_image_height < h)
        {
            return Err(BOUNDS);
        }
        let pitch = u64::from(r.buffer_row_length.max(w)) * self.texel as u64;
        let rows = u64::from(r.buffer_image_height.max(h));
        let last_row = u64::from(self.layers - 1) * rows + u64::from(h - 1);
        let span = last_row
            .checked_mul(pitch)
            .and_then(|n| n.checked_add(u64::from(w) * self.texel as u64))
            .ok_or(BOUNDS)?;
        if span > storage.size {
            return Err(BOUNDS);
        }
        let start = unsafe { storage.region(r.buffer_offset, span)? }.cast();
        // Single-layer copies never step by the potentially oversized image height
        let layer_stride = if self.layers == 1 {
            0
        } else {
            (rows * pitch) as usize
        };
        Ok(Self {
            start,
            pitch: pitch as usize,
            layer_stride,
            texel: self.texel,
            layers: self.layers,
        })
    }

    unsafe fn copy_to(&self, dst: &Self, extent: vk::Extent3D) -> VkResult<()> {
        if self.texel != dst.texel || self.layers != dst.layers {
            return Err(BOUNDS);
        }
        let bytes = extent.width as usize * self.texel;
        for layer in 0..self.layers as usize {
            for row in 0..extent.height as usize {
                let line =
                    |s: &Self| unsafe { s.start.add(layer * s.layer_stride + row * s.pitch) };
                unsafe { line(dst).copy_from(line(self), bytes) };
            }
        }
        Ok(())
    }
}

impl Transfer {
    pub unsafe fn execute(&self) -> VkResult<()> {
        match *self {
            Self::Fill {
                dst,
                offset,
                size,
                value,
            } => {
                if !offset.is_multiple_of(4)
                    || size == 0
                    || (size != vk::WHOLE_SIZE && !size.is_multiple_of(4))
                {
                    return Err(BOUNDS);
                }
                let data = unsafe { &mut *dst.get().region(offset, size)? };
                data.as_chunks_mut::<4>().0.fill(value.to_ne_bytes());
            }
            Self::Update {
                dst,
                offset,
                ref bytes,
            } => {
                if !offset.is_multiple_of(4) {
                    return Err(BOUNDS);
                }
                unsafe { &mut *dst.get().region(offset, bytes.len() as u64)? }
                    .copy_from_slice(bytes);
            }
            Self::Buffer {
                src,
                dst,
                region: r,
            } => {
                if r.size == 0 || r.size == vk::WHOLE_SIZE {
                    return Err(BOUNDS);
                }
                unsafe {
                    let from = src.get().region(r.src_offset, r.size)?;
                    let to = dst.get().region(r.dst_offset, r.size)?;
                    to.cast::<u8>().copy_from(from.cast(), from.len());
                }
            }
            Self::Image {
                src,
                dst,
                region: r,
            } => unsafe {
                let from = Surface::plane(src.get(), r.src_subresource, r.src_offset, r.extent)?;
                let to = Surface::plane(dst.get(), r.dst_subresource, r.dst_offset, r.extent)?;
                from.copy_to(&to, r.extent)?;
            },
            Self::BufferImage {
                ref direction,
                buffer,
                image,
                region: r,
            } => unsafe {
                let plane = Surface::plane(
                    image.get(),
                    r.image_subresource,
                    r.image_offset,
                    r.image_extent,
                )?;
                let buf = plane.buffer(buffer.get(), &r)?;
                match direction {
                    Direction::Upload => buf.copy_to(&plane, r.image_extent)?,
                    Direction::Download => plane.copy_to(&buf, r.image_extent)?,
                }
            },
        }
        Ok(())
    }
}
