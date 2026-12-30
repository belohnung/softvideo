//! Vulkan loader ABI and object lifetimes; all entry points require valid Vulkan arguments

use lye::{Handle, TaggedStructure, vk};
use std::{
    any::Any,
    ffi::{CStr, c_void},
    slice,
};

pub type Allocator<'a> = *const vk::AllocationCallbacks<'a>;

pub fn extension((name, version): (&CStr, u32)) -> vk::ExtensionProperties {
    vk::ExtensionProperties::default()
        .spec_version(version)
        .extension_name(name)
        .unwrap()
}

// One concrete object type per handle; only the owner may take it back
pub trait Object: Handle + Copy {
    type Data;

    fn allocate(value: Self::Data) -> Self {
        Self::from_raw(Box::into_raw(Box::new(value)) as u64)
    }

    /// SAFETY: a live handle for the duration of the borrow
    unsafe fn get<'a>(self) -> &'a Self::Data {
        unsafe { &*(self.as_raw() as *const Self::Data) }
    }

    /// SAFETY: a matching allocation; no outstanding references
    unsafe fn destroy(self) {
        if !self.is_null() {
            unsafe { drop(Box::from_raw(self.as_raw() as *mut Self::Data)) };
        }
    }
}

/// SAFETY: a Vulkan counted array; only a zero count permits null
pub unsafe fn array<'a, T>(p: *const T, count: u32) -> &'a [T] {
    if count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(p, count as usize) }
    }
}

/// SAFETY: the chain is well formed and live for the borrow
pub unsafe fn find<'a, T: TaggedStructure<'a>>(next: *const c_void) -> Option<&'a T> {
    let mut p = next.cast::<vk::BaseInStructure>();
    while let Some(header) = unsafe { p.as_ref() } {
        if header.s_type == T::STRUCTURE_TYPE {
            return Some(unsafe { &*p.cast() });
        }
        p = header.p_next;
    }
    None
}

/// The app's chain without some structures. It's the app's to read, so what comes before them is copied.
pub struct Chain {
    pub head: *const c_void,
    _copies: Vec<Box<dyn Any>>,
}

impl Chain {
    /// SAFETY: a well-formed chain that outlives the result
    pub unsafe fn without(next: *const c_void, unwanted: &[vk::StructureType]) -> Self {
        let mut before = Vec::new();
        let mut kept = 0;
        let mut p = next.cast::<vk::BaseInStructure>();
        let mut rest = next;
        while let Some(header) = unsafe { p.as_ref() } {
            if unwanted.contains(&header.s_type) {
                kept = before.len();
                rest = header.p_next.cast();
            } else {
                before.push(p);
            }
            p = header.p_next;
        }
        let mut chain = Self {
            head: rest,
            _copies: Vec::new(),
        };
        for p in before[..kept].iter().rev() {
            let Some((head, copy)) = (unsafe { copy(*p, chain.head) }) else {
                // A structure of unknown size; drivers ignore the ones they don't know either
                chain.head = next;
                return chain;
            };
            chain.head = head;
            chain._copies.push(copy);
        }
        chain
    }
}

/// What apps put before a video profile list when they create or ask for images and buffers
unsafe fn copy(
    p: *const vk::BaseInStructure,
    next: *const c_void,
) -> Option<(*const c_void, Box<dyn Any>)> {
    macro_rules! known {
        ($($ty:ident),* $(,)?) => {
            match unsafe { (*p).s_type } {
                $(vk::$ty::STRUCTURE_TYPE => {
                    let mut copy = Box::new(unsafe { p.cast::<vk::$ty<'static>>().read() });
                    copy.p_next = next;
                    Some((std::ptr::from_ref(&*copy).cast(), copy))
                })*
                _ => None,
            }
        };
    }
    known!(
        ExternalMemoryBufferCreateInfo,
        ExternalMemoryImageCreateInfo,
        ImageFormatListCreateInfo,
        ImageStencilUsageCreateInfo,
        BufferOpaqueCaptureAddressCreateInfo,
        PhysicalDeviceExternalImageFormatInfo,
    )
}

/// SAFETY: a writable output chain; preserve links and ignore unknown structures
pub unsafe fn fill<'a, T: TaggedStructure<'a>>(next: *mut c_void, value: T) {
    let mut p = next.cast::<vk::BaseOutStructure>();
    while let Some(header) = unsafe { p.as_ref() } {
        let tail = header.p_next;
        if header.s_type == T::STRUCTURE_TYPE {
            unsafe {
                p.cast::<T>().write(value);
                (*p).p_next = tail;
            }
            return;
        }
        p = tail;
    }
}

/// SAFETY: a count pointer and optional output array with capacity `*count`
pub unsafe fn enumerate<T: Copy>(count: *mut u32, out: *mut T, values: &[T]) -> vk::Result {
    if out.is_null() {
        unsafe { count.write(values.len() as u32) };
        return vk::Result::SUCCESS;
    }
    let n = values.len().min(unsafe { *count } as usize);
    unsafe {
        out.copy_from_nonoverlapping(values.as_ptr(), n);
        count.write(n as u32);
    }
    if n < values.len() {
        vk::Result::INCOMPLETE
    } else {
        vk::Result::SUCCESS
    }
}
