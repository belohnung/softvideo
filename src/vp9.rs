//! Prefer system libvpx; the bundled 8-bit decoder supports up to 4096 pixels per side

use crate::{
    memory::Planar,
    profile::{Layout, UNSUPPORTED},
};
use libloading::Library;
use lye::{VkResult, vk};
use sk_vpx_sys::ffi as vpx;
use std::{
    ffi::{c_long, c_void},
    ptr,
    sync::LazyLock,
};

const BAD_PACKET: vk::Result = vk::Result::ERROR_INVALID_VIDEO_STD_PARAMETERS_KHR;
const INIT: vk::Result = vk::Result::ERROR_INITIALIZATION_FAILED;

pub const BUNDLED_MAX: u32 = 4096;

pub enum Decoder {
    Bundled(sk_vpx_sys::Decoder),
    System(SystemDecoder<'static>),
}

impl Decoder {
    pub fn new(layout: Layout, max: vk::Extent2D) -> VkResult<Self> {
        let system = SYSTEM
            .as_ref()
            .ok_or(UNSUPPORTED)
            .and_then(|api| SystemDecoder::new(api, layout));
        match system {
            Ok(decoder) => Ok(Self::System(decoder)),
            Err(_) if layout == Layout::Nv12 && max.width.max(max.height) <= BUNDLED_MAX => {
                sk_vpx_sys::Decoder::new()
                    .map(Self::Bundled)
                    .map_err(|_| INIT)
            }
            Err(error) => Err(error),
        }
    }

    pub fn decode(&mut self, packet: &[u8], refresh: u8) -> VkResult<Option<Planar<'_>>> {
        match self {
            Self::Bundled(decoder) => {
                if !decoder.decode(packet).map_err(|_| BAD_PACKET)? {
                    let Some(show) = show_hidden(packet, refresh) else {
                        return Ok(None);
                    };
                    if !decoder.decode(&[show]).map_err(|_| BAD_PACKET)? {
                        return Err(BAD_PACKET);
                    }
                }
                let frame = decoder.frame().ok_or(BAD_PACKET)?;
                if frame.format != sk_vpx_sys::Format::I420 {
                    return Err(UNSUPPORTED);
                }
                Ok(Some(Planar::I420 {
                    width: frame.width as usize,
                    height: frame.height as usize,
                    planes: frame.planes.map(|p| p.data),
                    strides: frame.planes.map(|p| p.stride),
                }))
            }
            Self::System(decoder) => decoder.decode(packet, refresh),
        }
    }
}

// A hidden frame has no display output; show_existing_frame selects a refreshed
// reference without changing the map. Profiles 0 and 2 have a four-bit prefix.
fn show_hidden(packet: &[u8], refresh: u8) -> Option<u8> {
    let header = *packet.first()?;
    if !matches!(header & 0xfa, 0x80 | 0x90) {
        return None;
    }
    // Keyframes implicitly replace all eight references
    let slot = match (header & 0x04, refresh) {
        (0, _) => 0,
        (_, 0) => return None,
        (_, mask) => mask.trailing_zeros() as u8,
    };
    Some((header & 0xf0) | 0x08 | slot)
}

type Vp9Interface = unsafe extern "C" fn() -> *const vpx::vpx_codec_iface_t;

// The bundled v1.17 bindings match libvpx.so.12; keep the library alive with its symbols
struct Api {
    _library: Library,
    high_bit_depth: bool,
    vp9: Vp9Interface,
    init: unsafe extern "C" fn(
        *mut vpx::vpx_codec_ctx_t,
        *const vpx::vpx_codec_iface_t,
        *const vpx::vpx_codec_dec_cfg_t,
        c_long,
        i32,
    ) -> i32,
    decode:
        unsafe extern "C" fn(*mut vpx::vpx_codec_ctx_t, *const u8, u32, *mut c_void, c_long) -> i32,
    frame: unsafe extern "C" fn(
        *mut vpx::vpx_codec_ctx_t,
        *mut vpx::vpx_codec_iter_t,
    ) -> *mut vpx::vpx_image_t,
    destroy: unsafe extern "C" fn(*mut vpx::vpx_codec_ctx_t) -> i32,
}

static SYSTEM: LazyLock<Option<Api>> = LazyLock::new(|| {
    const DECODER: c_long = 0x1;
    const HIGH_BIT_DEPTH: c_long = 0x4;
    type Caps = unsafe extern "C" fn(*const vpx::vpx_codec_iface_t) -> c_long;
    // SAFETY: libvpx 1.17's public vpx_codec.h and vpx_decoder.h ABI
    unsafe {
        let library = Library::new("libvpx.so.12").ok()?;
        let vp9 = *library.get::<Vp9Interface>(c"vpx_codec_vp9_dx").ok()?;
        let get_caps = library.get::<Caps>(c"vpx_codec_get_caps").ok()?;
        let caps = get_caps(vp9());
        if caps & DECODER == 0 {
            return None;
        }
        let api = Api {
            high_bit_depth: caps & HIGH_BIT_DEPTH != 0,
            vp9,
            init: *library.get(c"vpx_codec_dec_init_ver").ok()?,
            decode: *library.get(c"vpx_codec_decode").ok()?,
            frame: *library.get(c"vpx_codec_get_frame").ok()?,
            destroy: *library.get(c"vpx_codec_destroy").ok()?,
            _library: library,
        };
        // Verify the decoder ABI before advertising the system profiles
        SystemDecoder::new(&api, Layout::Nv12).ok()?;
        Some(api)
    }
});

pub fn supports_ten_bit() -> bool {
    SYSTEM.as_ref().is_some_and(|api| api.high_bit_depth)
}

pub struct SystemDecoder<'a> {
    layout: Layout,
    api: &'a Api,
    context: Box<vpx::vpx_codec_ctx_t>,
}

// Unique context; only the owning session calls it, under its engine lock
unsafe impl Send for SystemDecoder<'_> {}

impl<'a> SystemDecoder<'a> {
    fn new(api: &'a Api, layout: Layout) -> VkResult<Self> {
        if layout == Layout::P010 && !api.high_bit_depth {
            return Err(UNSUPPORTED);
        }
        // SAFETY: the C context comprises nullable pointers and integer fields
        let mut context = Box::new(unsafe { std::mem::zeroed() });
        let config = vpx::vpx_codec_dec_cfg_t {
            threads: 1,
            w: 0,
            h: 0,
        };
        let status = unsafe {
            (api.init)(
                &mut *context,
                (api.vp9)(),
                &config,
                0,
                vpx::VPX_DECODER_ABI_VERSION,
            )
        };
        if status != vpx::VPX_CODEC_OK {
            return Err(INIT);
        }
        Ok(Self {
            api,
            context,
            layout,
        })
    }

    fn decode(&mut self, packet: &[u8], refresh: u8) -> VkResult<Option<Planar<'_>>> {
        let size = u32::try_from(packet.len()).map_err(|_| BAD_PACKET)?;
        if size == 0 {
            return Err(BAD_PACKET);
        }
        let status = unsafe {
            (self.api.decode)(
                &mut *self.context,
                packet.as_ptr(),
                size,
                ptr::null_mut(),
                0,
            )
        };
        if status != vpx::VPX_CODEC_OK {
            // Discard failed reference buffers; restart at the next keyframe
            *self = Self::new(self.api, self.layout)?;
            return Err(BAD_PACKET);
        }
        let mut iter = ptr::null();

        let Some(img) = (unsafe { (self.api.frame)(&mut *self.context, &mut iter).as_ref() })
        else {
            return match show_hidden(packet, refresh) {
                Some(show) => self.decode(&[show], 0),
                None => Ok(None),
            };
        };
        let (width, height) = (img.d_w as usize, img.d_h as usize);
        const I010: i32 = vpx::VPX_IMG_FMT_I420 | vpx::VPX_IMG_FMT_HIGHBITDEPTH;
        match (self.layout, img.fmt, img.bit_depth) {
            (Layout::Nv12, vpx::VPX_IMG_FMT_I420, 8) => {
                let (planes, strides) = unsafe { planes::<u8>(img)? };
                Ok(Some(Planar::I420 {
                    width,
                    height,
                    planes,
                    strides,
                }))
            }
            (Layout::P010, I010, 10) => {
                let (planes, strides) = unsafe { planes::<u16>(img)? };
                Ok(Some(Planar::I010 {
                    width,
                    height,
                    planes,
                    strides,
                }))
            }
            _ => Err(UNSUPPORTED),
        }
    }
}

/// SAFETY: libvpx owns this live 4:2:0 image; T matches the decoded component type
unsafe fn planes<T>(img: &vpx::vpx_image_t) -> VkResult<([&[T]; 3], [usize; 3])> {
    let (width, height) = (img.d_w as usize, img.d_h as usize);
    let mut strides = [0; 3];
    let mut planes: [&[T]; 3] = [&[]; 3];
    for (i, dst) in planes.iter_mut().enumerate() {
        let (w, h) = if i == 0 {
            (width, height)
        } else {
            (width.div_ceil(2), height.div_ceil(2))
        };
        let pitch = usize::try_from(img.stride[i]).map_err(|_| BAD_PACKET)?;
        let data = img.planes[i].cast::<T>();
        if w == 0
            || h == 0
            || pitch < size_of::<T>() * w
            || !pitch.is_multiple_of(size_of::<T>())
            || data.is_null()
            || !data.is_aligned()
        {
            return Err(BAD_PACKET);
        }
        strides[i] = pitch / size_of::<T>();
        // SAFETY: the decoder owns each plane until the next exclusive borrow or Drop
        *dst = unsafe { std::slice::from_raw_parts(data, (h - 1) * strides[i] + w) };
    }
    Ok((planes, strides))
}

impl Drop for SystemDecoder<'_> {
    fn drop(&mut self) {
        unsafe { (self.api.destroy)(&mut *self.context) };
    }
}
