//! Physical frame allocator (bitmap based).
//!
//! One bit per 4 KiB frame (1 = used, 0 = free) covering physical addresses from 0 up to
//! the end of the highest usable region. The bitmap itself is carved out of the first
//! usable region large enough to hold it and accessed through an injected
//! physical-memory mapper. Frames below 1 MiB are never handed out.

use crate::mm::mapper::PhysicalMemoryMapper;
use crate::sync::Spinlock;

/// Size of a physical frame in bytes.
pub const FRAME_SIZE: u64 = 4096;
/// Lowest physical address eligible for allocation (legacy / firmware area is skipped).
const MIN_PHYS_ADDR: u64 = 0x10_0000;

/// Errors returned by frame allocator operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// Allocator was not initialized.
    Uninitialized,
    /// No usable region can hold the bitmap.
    NoSpaceForBitmap,
    /// Address is not frame-aligned or outside the managed range.
    InvalidAddress,
    /// The frame being freed is not currently allocated.
    DoubleFree,
    /// The frame is reserved memory and was never handed out by this allocator.
    NotAllocated,
    /// A usable memory-map region is malformed or overlaps another usable region.
    InvalidMemoryMap,
    /// A physical-memory address calculation overflowed.
    AddressOverflow,
    /// The physical-memory mapping does not satisfy bitmap alignment requirements.
    InvalidMapping,
}

/// Minimal memory-map contract consumed by the physical frame allocator.
///
/// Boot protocols implement this trait in their adapter layer so the allocator does not
/// depend on a particular firmware or boot descriptor layout.
pub trait FrameMemoryRegion {
    fn start(&self) -> u64;
    fn end(&self) -> u64;
    fn is_usable(&self) -> bool;
}

/// Indexed memory-map view consumed by the allocator without requiring an early heap copy.
pub trait FrameMemoryMap {
    type Region: FrameMemoryRegion + Copy;

    fn region_count(&self) -> usize;
    fn region_at(&self, index: usize) -> Option<Self::Region>;
}

impl<R: FrameMemoryRegion + Copy, const N: usize> FrameMemoryMap for [R; N] {
    type Region = R;

    fn region_count(&self) -> usize {
        N
    }

    fn region_at(&self, index: usize) -> Option<Self::Region> {
        self.get(index).copied()
    }
}

impl<R: FrameMemoryRegion + Copy> FrameMemoryMap for [R] {
    type Region = R;

    fn region_count(&self) -> usize {
        self.len()
    }

    fn region_at(&self, index: usize) -> Option<Self::Region> {
        self.get(index).copied()
    }
}

/// Snapshot of allocator statistics.
#[derive(Debug, Clone, Copy)]
pub struct FrameStats {
    pub total_frames: usize,
    pub free_frames: usize,
}

pub struct BitmapFrameAllocator {
    bitmap: &'static mut [u64],
    /// Tracks ownership separately from the used bitmap so reserved frames cannot be freed.
    allocated: &'static mut [u64],
    total_frames: usize,
    free_frames: usize,
    next_hint: usize,
}

fn checked_align_up(value: u64, align: u64) -> Option<u64> {
    value
        .checked_add(align - 1)
        .map(|value| value & !(align - 1))
}

const fn align_down(value: u64, align: u64) -> u64 {
    value & !(align - 1)
}

impl BitmapFrameAllocator {
    /// Builds the allocator from an architecture-neutral memory map.
    ///
    /// # Safety
    /// The mapper must provide valid writable mappings for every requested range, and
    /// regions marked usable must really be unused.
    unsafe fn new<RM: FrameMemoryMap + ?Sized, M: PhysicalMemoryMapper>(
        regions: &RM,
        mapper: &M,
    ) -> Result<Self, FrameError> {
        validate_usable_regions(regions)?;
        let mut max_addr = None;
        for index in 0..regions.region_count() {
            let region = regions
                .region_at(index)
                .ok_or(FrameError::InvalidMemoryMap)?;
            if region.is_usable() {
                max_addr =
                    Some(max_addr.map_or(region.end(), |current: u64| current.max(region.end())));
            }
        }
        let max_addr = max_addr.ok_or(FrameError::NoSpaceForBitmap)?;

        let aligned_max =
            checked_align_up(max_addr, FRAME_SIZE).ok_or(FrameError::AddressOverflow)?;
        let total_frames =
            usize::try_from(aligned_max / FRAME_SIZE).map_err(|_| FrameError::AddressOverflow)?;
        let words = total_frames.div_ceil(64);
        // Two bitmaps: one records used/free frames; the other records frames actually
        // allocated by this allocator. This prevents freeing firmware/reserved memory.
        let words_u64 = u64::try_from(words).map_err(|_| FrameError::AddressOverflow)?;
        let metadata_bytes = words_u64
            .checked_mul(16)
            .ok_or(FrameError::AddressOverflow)?;
        let metadata_size =
            checked_align_up(metadata_bytes, FRAME_SIZE).ok_or(FrameError::AddressOverflow)?;
        let metadata_frames = metadata_size / FRAME_SIZE;

        // Find a usable region (above MIN_PHYS_ADDR) that can host both bitmaps.
        let mut bitmap_phys = None;
        for index in 0..regions.region_count() {
            let region = regions
                .region_at(index)
                .ok_or(FrameError::InvalidMemoryMap)?;
            if !region.is_usable() {
                continue;
            }
            let start = checked_align_up(region.start().max(MIN_PHYS_ADDR), FRAME_SIZE)
                .ok_or(FrameError::AddressOverflow)?;
            let end = align_down(region.end(), FRAME_SIZE);
            if end > start && end - start >= metadata_size {
                bitmap_phys = Some(start);
                break;
            }
        }
        let bitmap_phys = bitmap_phys.ok_or(FrameError::NoSpaceForBitmap)?;

        let bitmap_bytes = words
            .checked_mul(core::mem::size_of::<u64>())
            .ok_or(FrameError::AddressOverflow)?;
        let bitmap_ptr = unsafe { mapper.map_physical(bitmap_phys, bitmap_bytes) }
            .ok_or(FrameError::InvalidMapping)?;
        let allocated_phys = bitmap_phys
            .checked_add(
                words_u64
                    .checked_mul(8)
                    .ok_or(FrameError::AddressOverflow)?,
            )
            .ok_or(FrameError::AddressOverflow)?;
        let allocated_ptr = unsafe { mapper.map_physical(allocated_phys, bitmap_bytes) }
            .ok_or(FrameError::InvalidMapping)?;
        let bitmap_start = bitmap_ptr.as_ptr() as usize;
        let allocated_start = allocated_ptr.as_ptr() as usize;
        let bitmap_end = bitmap_start
            .checked_add(bitmap_bytes)
            .ok_or(FrameError::AddressOverflow)?;
        let allocated_end = allocated_start
            .checked_add(bitmap_bytes)
            .ok_or(FrameError::AddressOverflow)?;
        if bitmap_start % core::mem::align_of::<u64>() != 0
            || allocated_start % core::mem::align_of::<u64>() != 0
            || (bitmap_start < allocated_end && allocated_start < bitmap_end)
        {
            return Err(FrameError::InvalidMapping);
        }
        // SAFETY: the mapper contract guarantees each pointer covers bitmap_bytes writable
        // bytes for the kernel lifetime; the allocator owns these usable physical ranges.
        let bitmap =
            unsafe { core::slice::from_raw_parts_mut(bitmap_ptr.cast::<u64>().as_ptr(), words) };
        bitmap.fill(u64::MAX); // everything used until proven free

        // Place the ownership bitmap directly after the used/free bitmap.
        // SAFETY: same mapper guarantee as the primary bitmap above.
        let allocated =
            unsafe { core::slice::from_raw_parts_mut(allocated_ptr.cast::<u64>().as_ptr(), words) };
        allocated.fill(0);

        let mut alloc = Self {
            bitmap,
            allocated,
            total_frames,
            free_frames: 0,
            next_hint: 0,
        };

        // Free every frame of every usable region (>= MIN_PHYS_ADDR).
        for index in 0..regions.region_count() {
            let region = regions
                .region_at(index)
                .ok_or(FrameError::InvalidMemoryMap)?;
            if !region.is_usable() {
                continue;
            }
            let start = checked_align_up(region.start().max(MIN_PHYS_ADDR), FRAME_SIZE)
                .ok_or(FrameError::AddressOverflow)?;
            let end = align_down(region.end(), FRAME_SIZE);
            let mut addr = start;
            while addr < end {
                alloc.clear_bit((addr / FRAME_SIZE) as usize);
                alloc.free_frames += 1;
                addr += FRAME_SIZE;
            }
        }

        // The bitmap's own frames are in use.
        let first = (bitmap_phys / FRAME_SIZE) as usize;
        for frame in first..first + metadata_frames as usize {
            alloc.set_bit(frame);
            alloc.free_frames -= 1;
        }

        Ok(alloc)
    }

    #[inline]
    fn is_used(&self, frame: usize) -> bool {
        self.bitmap[frame / 64] & (1 << (frame % 64)) != 0
    }

    #[inline]
    fn is_allocated(&self, frame: usize) -> bool {
        self.allocated[frame / 64] & (1 << (frame % 64)) != 0
    }

    #[inline]
    fn set_allocated(&mut self, frame: usize, allocated: bool) {
        let mask = 1u64 << (frame % 64);
        if allocated {
            self.allocated[frame / 64] |= mask;
        } else {
            self.allocated[frame / 64] &= !mask;
        }
    }

    #[inline]
    fn set_bit(&mut self, frame: usize) {
        self.bitmap[frame / 64] |= 1 << (frame % 64);
    }

    #[inline]
    fn clear_bit(&mut self, frame: usize) {
        self.bitmap[frame / 64] &= !(1 << (frame % 64));
    }

    /// Allocates one frame; returns its physical address.
    fn allocate(&mut self) -> Option<u64> {
        // The bitmap scan is proportional to managed physical memory. The maintained count
        // makes the common exhausted case constant-time, including repeated failed requests.
        if self.free_frames == 0 {
            return None;
        }
        let words = self.bitmap.len();
        let start_word = self.next_hint / 64;
        for i in 0..words {
            let w = (start_word + i) % words;
            let value = self.bitmap[w];
            if value != u64::MAX {
                let bit = (!value).trailing_zeros() as usize;
                let frame = w * 64 + bit;
                if frame >= self.total_frames {
                    continue; // padding bits past the end are always set, but stay defensive
                }
                self.set_bit(frame);
                self.set_allocated(frame, true);
                self.free_frames -= 1;
                self.next_hint = frame + 1;
                return Some(frame as u64 * FRAME_SIZE);
            }
        }
        None
    }

    /// Frees the frame at physical address `addr`.
    fn deallocate(&mut self, addr: u64) -> Result<(), FrameError> {
        if addr % FRAME_SIZE != 0 {
            return Err(FrameError::InvalidAddress);
        }
        let frame = (addr / FRAME_SIZE) as usize;
        if frame >= self.total_frames || addr < MIN_PHYS_ADDR {
            return Err(FrameError::InvalidAddress);
        }
        if !self.is_used(frame) {
            return Err(FrameError::DoubleFree);
        }
        if !self.is_allocated(frame) {
            return Err(FrameError::NotAllocated);
        }
        self.set_allocated(frame, false);
        self.clear_bit(frame);
        self.free_frames += 1;
        if frame < self.next_hint {
            self.next_hint = frame;
        }
        Ok(())
    }
}

/// Reject malformed or overlapping usable ranges before changing allocator accounting.
fn validate_usable_regions<RM: FrameMemoryMap + ?Sized>(regions: &RM) -> Result<(), FrameError> {
    for index in 0..regions.region_count() {
        let region = regions
            .region_at(index)
            .ok_or(FrameError::InvalidMemoryMap)?;
        if !region.is_usable() {
            continue;
        }
        if region.end() < region.start() {
            return Err(FrameError::InvalidMemoryMap);
        }
        let start = checked_align_up(region.start().max(MIN_PHYS_ADDR), FRAME_SIZE)
            .ok_or(FrameError::AddressOverflow)?;
        let end = align_down(region.end(), FRAME_SIZE);
        if start >= end {
            continue;
        }

        for previous_index in 0..index {
            let previous = regions
                .region_at(previous_index)
                .ok_or(FrameError::InvalidMemoryMap)?;
            if !previous.is_usable() {
                continue;
            }
            if previous.end() < previous.start() {
                return Err(FrameError::InvalidMemoryMap);
            }
            let previous_start = checked_align_up(previous.start().max(MIN_PHYS_ADDR), FRAME_SIZE)
                .ok_or(FrameError::AddressOverflow)?;
            let previous_end = align_down(previous.end(), FRAME_SIZE);
            if previous_start < previous_end && start < previous_end && previous_start < end {
                return Err(FrameError::InvalidMemoryMap);
            }
        }
    }
    Ok(())
}

static ALLOCATOR: Spinlock<Option<BitmapFrameAllocator>> = Spinlock::new(None);

/// Initializes the global frame allocator.
///
/// # Safety
/// The mapper must return valid writable mappings for requested physical ranges, and the
/// regions marked usable in `regions` must not be in use by anything else.
pub unsafe fn init<RM: FrameMemoryMap + ?Sized, M: PhysicalMemoryMapper>(
    regions: &RM,
    mapper: &M,
) -> Result<FrameStats, FrameError> {
    let allocator = BitmapFrameAllocator::new(regions, mapper)?;
    let stats = FrameStats {
        total_frames: allocator.total_frames,
        free_frames: allocator.free_frames,
    };
    *ALLOCATOR.lock() = Some(allocator);
    Ok(stats)
}

/// Allocates one 4 KiB physical frame and returns its physical address.
pub fn alloc_frame() -> Option<u64> {
    ALLOCATOR.lock().as_mut()?.allocate()
}

/// Returns a previously allocated frame to the allocator.
pub fn free_frame(addr: u64) -> Result<(), FrameError> {
    ALLOCATOR
        .lock()
        .as_mut()
        .ok_or(FrameError::Uninitialized)?
        .deallocate(addr)
}

/// Current allocator statistics.
pub fn stats() -> Option<FrameStats> {
    ALLOCATOR.lock().as_ref().map(|a| FrameStats {
        total_frames: a.total_frames,
        free_frames: a.free_frames,
    })
}

/// Boot-time self-test: allocate, verify uniqueness/alignment, free, detect double free.
pub fn self_test() -> Result<(), &'static str> {
    let before = stats().ok_or("allocator not initialized")?.free_frames;

    let a = alloc_frame().ok_or("alloc a failed")?;
    let b = alloc_frame().ok_or("alloc b failed")?;
    let c = alloc_frame().ok_or("alloc c failed")?;

    if a == b || b == c || a == c {
        return Err("allocator returned duplicate frames");
    }
    if [a, b, c]
        .iter()
        .any(|f| f % FRAME_SIZE != 0 || *f < MIN_PHYS_ADDR)
    {
        return Err("allocator returned unaligned or low frame");
    }
    if stats().ok_or("stats")?.free_frames != before - 3 {
        return Err("free count wrong after alloc");
    }

    free_frame(b).map_err(|_| "free b failed")?;
    if free_frame(b) != Err(FrameError::DoubleFree) {
        return Err("double free not detected");
    }
    free_frame(a).map_err(|_| "free a failed")?;
    free_frame(c).map_err(|_| "free c failed")?;

    if stats().ok_or("stats")?.free_frames != before {
        return Err("free count wrong after free");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        validate_usable_regions, BitmapFrameAllocator, FrameError, FrameMemoryRegion, FRAME_SIZE,
        MIN_PHYS_ADDR,
    };

    #[derive(Clone, Copy)]
    struct Region {
        start: u64,
        end: u64,
        usable: bool,
    }

    impl FrameMemoryRegion for Region {
        fn start(&self) -> u64 {
            self.start
        }
        fn end(&self) -> u64 {
            self.end
        }
        fn is_usable(&self) -> bool {
            self.usable
        }
    }

    #[test]
    fn rejects_reversed_usable_memory_region() {
        let regions = [Region {
            start: 0x20_0000,
            end: 0x10_0000,
            usable: true,
        }];
        assert_eq!(
            validate_usable_regions(&regions),
            Err(FrameError::InvalidMemoryMap)
        );
    }

    #[test]
    fn rejects_overlapping_usable_memory_regions() {
        let regions = [
            Region {
                start: 0x10_0000,
                end: 0x40_0000,
                usable: true,
            },
            Region {
                start: 0x30_0000,
                end: 0x50_0000,
                usable: true,
            },
        ];
        assert_eq!(
            validate_usable_regions(&regions),
            Err(FrameError::InvalidMemoryMap)
        );
    }

    #[test]
    fn accepts_adjacent_usable_memory_regions() {
        let regions = [
            Region {
                start: 0x10_0000,
                end: 0x20_0000,
                usable: true,
            },
            Region {
                start: 0x20_0000,
                end: 0x30_0000,
                usable: true,
            },
        ];
        assert_eq!(validate_usable_regions(&regions), Ok(()));
    }

    fn allocator_with_free_frames(frames: &[usize]) -> BitmapFrameAllocator {
        let total_frames = 512;
        let words = total_frames / 64;
        let mut used = vec![u64::MAX; words];
        let owned = vec![0u64; words];

        for &frame in frames {
            used[frame / 64] &= !(1u64 << (frame % 64));
        }

        BitmapFrameAllocator {
            bitmap: Box::leak(used.into_boxed_slice()),
            allocated: Box::leak(owned.into_boxed_slice()),
            total_frames,
            free_frames: frames.len(),
            next_hint: 0,
        }
    }

    #[test]
    fn reserved_used_frame_cannot_be_freed() {
        let mut allocator = allocator_with_free_frames(&[]);
        let reserved = 300 * FRAME_SIZE;

        assert!(reserved >= MIN_PHYS_ADDR);
        assert!(allocator.is_used(300));
        assert!(!allocator.is_allocated(300));
        assert_eq!(
            allocator.deallocate(reserved),
            Err(FrameError::NotAllocated)
        );
        assert!(allocator.is_used(300));
        assert_eq!(allocator.free_frames, 0);
    }

    #[test]
    fn exhausted_allocation_is_a_no_op() {
        let mut allocator = allocator_with_free_frames(&[]);
        let bitmap_before = allocator.bitmap.to_vec();
        let allocated_before = allocator.allocated.to_vec();
        let hint_before = allocator.next_hint;

        assert_eq!(allocator.allocate(), None);
        assert_eq!(allocator.bitmap, bitmap_before);
        assert_eq!(allocator.allocated, allocated_before);
        assert_eq!(allocator.next_hint, hint_before);
        assert_eq!(allocator.free_frames, 0);
    }

    #[test]
    fn allocator_owned_frame_can_be_freed_once() {
        let mut allocator = allocator_with_free_frames(&[300]);
        let address = allocator.allocate().expect("one free frame should exist");

        assert_eq!(address, 300 * FRAME_SIZE);
        assert!(allocator.is_used(300));
        assert!(allocator.is_allocated(300));
        assert_eq!(allocator.free_frames, 0);

        allocator
            .deallocate(address)
            .expect("owned frame should be freed");
        assert!(!allocator.is_used(300));
        assert!(!allocator.is_allocated(300));
        assert_eq!(allocator.free_frames, 1);
        assert_eq!(allocator.deallocate(address), Err(FrameError::DoubleFree));
    }

    #[test]
    fn invalid_free_does_not_change_allocator_state() {
        let mut allocator = allocator_with_free_frames(&[300]);
        let before = allocator.free_frames;

        assert_eq!(
            allocator.deallocate(300 * FRAME_SIZE + 1),
            Err(FrameError::InvalidAddress)
        );
        assert_eq!(
            allocator.deallocate(100 * FRAME_SIZE),
            Err(FrameError::InvalidAddress)
        );
        assert_eq!(allocator.free_frames, before);
        assert!(!allocator.is_used(300));
    }
}
