//! Bounded uncached mappings for PCI MMIO resources on x86_64.
//!
//! The bootloader physical-memory window is for RAM; device registers must use explicit
//! cache-disabled leaf mappings. A mapping handle owns its virtual window until it is dropped.

use crate::mm::{
    frame::FRAME_SIZE,
    paging::{ActivePageTable, PagingError},
};
use crate::sync::Spinlock;
use core::ptr::NonNull;

const WINDOW_START: u64 = 0xffff_9000_0000_0000;
const WINDOW_PAGES: usize = 1024;
const WORDS: usize = WINDOW_PAGES / 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MmioError {
    EmptyRange,
    AddressOverflow,
    TooLarge,
    OutOfVirtualSpace,
    AlreadyMapped,
    OutOfBounds,
    UnalignedAccess,
    Paging(PagingError),
}

struct WindowState {
    used: [u64; WORDS],
}

impl WindowState {
    const fn new() -> Self {
        Self { used: [0; WORDS] }
    }

    fn reserve(&mut self, pages: usize) -> Result<usize, MmioError> {
        if pages == 0 || pages > WINDOW_PAGES {
            return Err(MmioError::TooLarge);
        }
        let mut run = 0;
        let mut start = 0;
        for page in 0..WINDOW_PAGES {
            if self.is_used(page) {
                run = 0;
                start = page + 1;
            } else {
                run += 1;
                if run == pages {
                    for allocated in start..start + pages {
                        self.set_used(allocated, true);
                    }
                    return Ok(start);
                }
            }
        }
        Err(MmioError::OutOfVirtualSpace)
    }

    fn release(&mut self, start: usize, pages: usize) -> bool {
        let Some(end) = start.checked_add(pages) else {
            return false;
        };
        if pages == 0 || end > WINDOW_PAGES || (start..end).any(|page| !self.is_used(page)) {
            return false;
        }
        for page in start..end {
            self.set_used(page, false);
        }
        true
    }

    fn is_used(&self, page: usize) -> bool {
        self.used[page / 64] & (1u64 << (page % 64)) != 0
    }

    fn set_used(&mut self, page: usize, value: bool) {
        let bit = 1u64 << (page % 64);
        if value {
            self.used[page / 64] |= bit;
        } else {
            self.used[page / 64] &= !bit;
        }
    }
}

static WINDOW: Spinlock<WindowState> = Spinlock::new(WindowState::new());

/// Owns one virtual mapping of a device physical range. Stop the device before dropping it.
pub struct MmioMapping {
    virtual_page: u64,
    physical_page: u64,
    page_count: usize,
    first_page: usize,
    byte_offset: usize,
    length: usize,
    physical_memory_offset: u64,
}

impl MmioMapping {
    /// Creates cache-disabled 4 KiB mappings for a physical device range.
    ///
    /// # Safety
    /// `physical_memory_offset` must be the active page-table mapping used to access page tables.
    /// The caller must own or exclusively reserve this device range and must not use the mapping
    /// after dropping it. The device must be quiesced before the handle is dropped.
    pub unsafe fn map(
        physical_memory_offset: u64,
        physical_address: u64,
        length: usize,
    ) -> Result<Self, MmioError> {
        if length == 0 {
            return Err(MmioError::EmptyRange);
        }
        let byte_offset = (physical_address % FRAME_SIZE) as usize;
        let physical_page = physical_address & !(FRAME_SIZE - 1);
        let covered = byte_offset
            .checked_add(length)
            .ok_or(MmioError::AddressOverflow)?;
        let page_count = covered.div_ceil(FRAME_SIZE as usize);
        let byte_span = u64::try_from(page_count)
            .ok()
            .and_then(|count| count.checked_mul(FRAME_SIZE))
            .ok_or(MmioError::AddressOverflow)?;
        physical_page
            .checked_add(byte_span - 1)
            .ok_or(MmioError::AddressOverflow)?;

        let mut window = WINDOW.lock();
        let first_page = window.reserve(page_count)?;
        let virtual_page = WINDOW_START + first_page as u64 * FRAME_SIZE;
        // SAFETY: the caller provided the active bootloader mapping contract.
        let mut page_table = unsafe { ActivePageTable::current(physical_memory_offset) };
        for index in 0..page_count {
            let virtual_address = virtual_page + index as u64 * FRAME_SIZE;
            let physical = physical_page + index as u64 * FRAME_SIZE;
            match page_table.translate(virtual_address) {
                Ok(None) => {}
                Ok(Some(_)) => {
                    let _ = window.release(first_page, page_count);
                    return Err(MmioError::AlreadyMapped);
                }
                Err(error) => {
                    let _ = window.release(first_page, page_count);
                    return Err(MmioError::Paging(error));
                }
            }
            if let Err(error) = page_table.map_4k_device(virtual_address, physical) {
                for rollback in 0..index {
                    let _ = page_table.unmap_4k(virtual_page + rollback as u64 * FRAME_SIZE);
                }
                let _ = window.release(first_page, page_count);
                return Err(MmioError::Paging(error));
            }
        }
        Ok(Self {
            virtual_page,
            physical_page,
            page_count,
            first_page,
            byte_offset,
            length,
            physical_memory_offset,
        })
    }

    /// Returns the virtual pointer for volatile device-register access.
    pub fn as_non_null(&self) -> NonNull<u8> {
        // The mapped window is nonzero and the original range was checked to fit its pages.
        unsafe { NonNull::new_unchecked((self.virtual_page as *mut u8).add(self.byte_offset)) }
    }

    /// Reads an aligned MMIO byte using a volatile access.
    pub fn read_u8(&self, offset: usize) -> Result<u8, MmioError> {
        let pointer = self.access_pointer(offset, 1)?;
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: map() established a live mapping for length bytes; the checked offset fits.
        let value = unsafe { core::ptr::read_volatile(pointer.cast::<u8>().as_ptr()) };
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        Ok(value)
    }

    /// Reads an aligned little-endian 32-bit MMIO register using a volatile access.
    pub fn read_u32(&self, offset: usize) -> Result<u32, MmioError> {
        let pointer = self.access_pointer(offset, 4)?;
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: range and alignment checks make this a valid volatile register access.
        let value = unsafe { core::ptr::read_volatile(pointer.cast::<u32>().as_ptr()) };
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        Ok(u32::from_le(value))
    }

    /// Reads an aligned little-endian 16-bit MMIO register using a volatile access.
    pub fn read_u16(&self, offset: usize) -> Result<u16, MmioError> {
        let pointer = self.access_pointer(offset, 2)?;
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: range and alignment checks make this a valid volatile register access.
        let value = unsafe { core::ptr::read_volatile(pointer.cast::<u16>().as_ptr()) };
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        Ok(u16::from_le(value))
    }

    /// Reads an aligned little-endian 64-bit MMIO register using a volatile access.
    pub fn read_u64(&self, offset: usize) -> Result<u64, MmioError> {
        let pointer = self.access_pointer(offset, 8)?;
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: range and alignment checks make this a valid volatile register access.
        let value = unsafe { core::ptr::read_volatile(pointer.cast::<u64>().as_ptr()) };
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        Ok(u64::from_le(value))
    }

    /// Writes an MMIO byte using a volatile access.
    pub fn write_u8(&self, offset: usize, value: u8) -> Result<(), MmioError> {
        let pointer = self.access_pointer(offset, 1)?;
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: map() established a live mapping for length bytes; the checked offset fits.
        unsafe { core::ptr::write_volatile(pointer.cast::<u8>().as_ptr(), value) };
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// Writes an aligned little-endian 32-bit MMIO register using a volatile access.
    pub fn write_u32(&self, offset: usize, value: u32) -> Result<(), MmioError> {
        let pointer = self.access_pointer(offset, 4)?;
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: range and alignment checks make this a valid volatile register access.
        unsafe { core::ptr::write_volatile(pointer.cast::<u32>().as_ptr(), value.to_le()) };
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// Writes an aligned little-endian 16-bit MMIO register using a volatile access.
    pub fn write_u16(&self, offset: usize, value: u16) -> Result<(), MmioError> {
        let pointer = self.access_pointer(offset, 2)?;
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: range and alignment checks make this a valid volatile register access.
        unsafe { core::ptr::write_volatile(pointer.cast::<u16>().as_ptr(), value.to_le()) };
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// Writes an aligned little-endian 64-bit MMIO register using a volatile access.
    pub fn write_u64(&self, offset: usize, value: u64) -> Result<(), MmioError> {
        let pointer = self.access_pointer(offset, 8)?;
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: range and alignment checks make this a valid volatile register access.
        unsafe { core::ptr::write_volatile(pointer.cast::<u64>().as_ptr(), value.to_le()) };
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn access_pointer(&self, offset: usize, width: usize) -> Result<NonNull<u8>, MmioError> {
        if offset % width != 0 {
            return Err(MmioError::UnalignedAccess);
        }
        let end = offset.checked_add(width).ok_or(MmioError::OutOfBounds)?;
        if end > self.length {
            return Err(MmioError::OutOfBounds);
        }
        // SAFETY: bounds above prove offset is within the mapped range.
        Ok(unsafe { self.as_non_null().add(offset) })
    }

    pub const fn len(&self) -> usize {
        self.length
    }

    pub const fn is_empty(&self) -> bool {
        false
    }

    pub const fn physical_start(&self) -> u64 {
        self.physical_page + self.byte_offset as u64
    }
}

impl Drop for MmioMapping {
    fn drop(&mut self) {
        let mut window = WINDOW.lock();
        // Keep the virtual slot reserved if any translation changed unexpectedly. That leaks
        // address space rather than letting a future device alias a stale mapping.
        // SAFETY: the mapping handle was created from this still-active page-table mapping.
        let mut page_table = unsafe { ActivePageTable::current(self.physical_memory_offset) };
        for index in 0..self.page_count {
            let virtual_address = self.virtual_page + index as u64 * FRAME_SIZE;
            let expected_physical = self.physical_page + index as u64 * FRAME_SIZE;
            match page_table.translate(virtual_address) {
                Ok(Some(actual)) if actual == expected_physical => {
                    if page_table.unmap_4k(virtual_address).is_err() {
                        return;
                    }
                }
                _ => return,
            }
        }
        let _ = window.release(self.first_page, self.page_count);
    }
}

#[cfg(test)]
mod tests {
    use super::{MmioError, WindowState, WINDOW_PAGES};

    #[test]
    fn reserves_contiguous_windows_and_reuses_released_space() {
        let mut state = WindowState::new();
        let first = state.reserve(3).unwrap();
        let second = state.reserve(2).unwrap();
        assert_eq!((first, second), (0, 3));
        assert!(state.release(first, 3));
        assert_eq!(state.reserve(2), Ok(0));
    }

    #[test]
    fn rejects_invalid_or_exhausted_window_requests_without_mutation() {
        let mut state = WindowState::new();
        assert_eq!(state.reserve(0), Err(MmioError::TooLarge));
        assert_eq!(state.reserve(WINDOW_PAGES + 1), Err(MmioError::TooLarge));
        state.reserve(WINDOW_PAGES).unwrap();
        assert_eq!(state.reserve(1), Err(MmioError::OutOfVirtualSpace));
        assert!(state.release(0, WINDOW_PAGES));
        assert!(!state.release(0, 1));
    }
}
