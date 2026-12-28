//! Vulkan loader ABI and object lifetimes; all entry points require valid Vulkan arguments

use lye::{Handle, TaggedStructure, vk};
use std::{cell::UnsafeCell, ffi::c_void, slice};

pub type Allocator<'a> = *const vk::AllocationCallbacks<'a>;

// vk_icd.h: the loader replaces the first word of dispatchable handles
#[repr(C)]
pub struct Dispatch<T> {
    loader: UnsafeCell<usize>,
    pub data: T,
}

impl<T> Dispatch<T> {
    pub fn new(data: T) -> Self {
        Self {
            loader: UnsafeCell::new(0x01cd_c0de),
            data,
        }
    }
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

    /// SAFETY: externally synchronized by the Vulkan caller
    unsafe fn exclusive<'a>(self) -> &'a mut Self::Data {
        unsafe { &mut *(self.as_raw() as *mut Self::Data) }
    }

    /// SAFETY: a live parent device; child lifetime ends here
    unsafe fn destroy_child(self, device: vk::Device) {
        if !self.is_null() {
            unsafe {
                crate::device::private::retire(device, self);
                self.destroy();
            }
        }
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
