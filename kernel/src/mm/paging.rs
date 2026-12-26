//! x86_64 four-level page-table primitives for 4 KiB pages.
//!
//! The bootloader already enables paging. This module edits the active CR3 tree;
//! it never replaces CR3 or assumes that a fresh address space is safe to install.
//! Physical page-table frames are accessed through the bootloader's physical-memory map.

use crate::arch;
use crate::mm::frame::{self, FRAME_SIZE};

const ENTRY_COUNT: usize = 512;
const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const WRITE_THROUGH: u64 = 1 << 3;
const CACHE_DISABLE: u64 = 1 << 4;
const HUGE_PAGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;
const CR3_ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageFlags {
    pub writable: bool,
    pub user: bool,
    /// Set NX to prevent instruction fetches from this page.
    pub no_execute: bool,
}

impl PageFlags {
    pub const KERNEL_DATA: Self = Self {
        writable: true,
        user: false,
        no_execute: true,
    };
    pub const KERNEL_CODE: Self = Self {
        writable: false,
        user: false,
        no_execute: false,
    };
    pub const USER_DATA: Self = Self {
        writable: true,
        user: true,
        no_execute: true,
    };
    pub const USER_CODE: Self = Self {
        writable: false,
        user: true,
        no_execute: false,
    };

    fn bits(self) -> u64 {
        PRESENT
            | if self.writable { WRITABLE } else { 0 }
            | if self.user { USER } else { 0 }
            | if self.no_execute { NO_EXECUTE } else { 0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PagingError {
    UnalignedAddress,
    NonCanonicalAddress,
    PhysicalAddressOutOfRange,
    AddressOverflow,
    OutOfFrames,
    AlreadyMapped,
    NotMapped,
    HugePageConflict,
    InvalidPageTable,
    NxNotEnabled,
    ReservedUserAddress,
}

/// Handle to the currently active four-level x86_64 page tables.
///
/// The caller must supply the physical-memory offset reported by the bootloader.
pub struct ActivePageTable {
    root_phys: u64,
    phys_offset: u64,
}

impl ActivePageTable {
    /// Opens the active page-table hierarchy without changing CR3.
    ///
    /// # Safety
    /// phys_offset must be a valid writable mapping for all physical addresses used
    /// by the active page tables and physical frame allocator.
    pub unsafe fn current(phys_offset: u64) -> Self {
        Self {
            root_phys: arch::current_address_space_root() & CR3_ADDRESS_MASK,
            phys_offset,
        }
    }

    /// Returns the physical address backing a virtual address, including the page offset.
    /// Supports 4 KiB, 2 MiB, and 1 GiB leaves.
    pub fn translate(&self, virtual_addr: u64) -> Result<Option<u64>, PagingError> {
        if !is_canonical(virtual_addr) {
            return Err(PagingError::NonCanonicalAddress);
        }

        let idx = indices(virtual_addr);
        let pml4 = unsafe { self.table(self.root_phys)? };
        let e4 = unsafe { read_volatile(&(*pml4)[idx[0]]) };
        if e4 & PRESENT == 0 {
            return Ok(None);
        }

        let pdpt = unsafe { self.table(e4 & ADDRESS_MASK)? };
        let e3 = unsafe { read_volatile(&(*pdpt)[idx[1]]) };
        if e3 & PRESENT == 0 {
            return Ok(None);
        }
        if e3 & HUGE_PAGE != 0 {
            return Ok(Some(
                (e3 & 0x000f_ffff_c000_0000) | (virtual_addr & 0x3fff_ffff),
            ));
        }

        let pd = unsafe { self.table(e3 & ADDRESS_MASK)? };
        let e2 = unsafe { read_volatile(&(*pd)[idx[2]]) };
        if e2 & PRESENT == 0 {
            return Ok(None);
        }
        if e2 & HUGE_PAGE != 0 {
            return Ok(Some(
                (e2 & 0x000f_ffff_ffe0_0000) | (virtual_addr & 0x1f_ffff),
            ));
        }

        let pt = unsafe { self.table(e2 & ADDRESS_MASK)? };
        let e1 = unsafe { read_volatile(&(*pt)[idx[3]]) };
        if e1 & PRESENT == 0 {
            return Ok(None);
        }
        Ok(Some(
            (e1 & ADDRESS_MASK) | (virtual_addr & (FRAME_SIZE - 1)),
        ))
    }

    /// Maps one aligned 4 KiB virtual page to an aligned physical frame.
    /// Existing mappings are never overwritten; the caller retains ownership of the frame.
    pub fn map_4k(
        &mut self,
        virtual_addr: u64,
        physical_addr: u64,
        flags: PageFlags,
    ) -> Result<(), PagingError> {
        self.map_4k_with_leaf_flags(virtual_addr, physical_addr, flags, 0)
    }

    /// Maps a device register page with cache-disable/write-through attributes.
    pub fn map_4k_device(
        &mut self,
        virtual_addr: u64,
        physical_addr: u64,
    ) -> Result<(), PagingError> {
        self.map_4k_with_leaf_flags(
            virtual_addr,
            physical_addr,
            PageFlags::KERNEL_DATA,
            WRITE_THROUGH | CACHE_DISABLE,
        )
    }

    fn map_4k_with_leaf_flags(
        &mut self,
        virtual_addr: u64,
        physical_addr: u64,
        flags: PageFlags,
        extra_leaf_flags: u64,
    ) -> Result<(), PagingError> {
        if virtual_addr % FRAME_SIZE != 0 || physical_addr % FRAME_SIZE != 0 {
            return Err(PagingError::UnalignedAddress);
        }
        if !is_canonical(virtual_addr) {
            return Err(PagingError::NonCanonicalAddress);
        }
        if physical_addr & !ADDRESS_MASK != 0 {
            return Err(PagingError::PhysicalAddressOutOfRange);
        }
        // Setting bit 63 in a PTE is reserved unless EFER.NXE is enabled.
        // Fail safely rather than turning an ordinary mapping into a reserved-bit fault.
        if flags.no_execute && !arch::nx_enabled() {
            return Err(PagingError::NxNotEnabled);
        }

        let idx = indices(virtual_addr);
        let mut table_phys = self.root_phys;
        let mut created_tables = [(0u64, 0usize, 0u64); 3];
        let mut created_count = 0usize;
        let mut modified_entries = [(0u64, 0usize, 0u64); 3];
        let mut modified_count = 0usize;

        for level in 0..3 {
            let table = match unsafe { self.table(table_phys) } {
                Ok(table) => table,
                Err(error) => {
                    self.rollback_mapping_changes(
                        &created_tables,
                        created_count,
                        &modified_entries,
                        modified_count,
                        virtual_addr,
                    );
                    return Err(error);
                }
            };
            let entry = unsafe { &mut (*table)[idx[level]] };
            let current = unsafe { read_volatile(entry) };

            if current & PRESENT == 0 {
                let Some(next) = frame::alloc_frame() else {
                    self.rollback_mapping_changes(
                        &created_tables,
                        created_count,
                        &modified_entries,
                        modified_count,
                        virtual_addr,
                    );
                    return Err(PagingError::OutOfFrames);
                };
                let next_ptr = match self.phys_ptr(next) {
                    Ok(pointer) => pointer,
                    Err(error) => {
                        let _ = frame::free_frame(next);
                        self.rollback_mapping_changes(
                            &created_tables,
                            created_count,
                            &modified_entries,
                            modified_count,
                            virtual_addr,
                        );
                        return Err(error);
                    }
                };
                unsafe {
                    core::ptr::write_bytes(next_ptr, 0, FRAME_SIZE as usize);
                    write_volatile(
                        entry,
                        (next & ADDRESS_MASK)
                            | PRESENT
                            | WRITABLE
                            | if flags.user { USER } else { 0 },
                    );
                }
                created_tables[created_count] = (table_phys, idx[level], next);
                created_count += 1;
                table_phys = next;
            } else {
                if (level == 1 || level == 2) && current & HUGE_PAGE != 0 {
                    self.rollback_mapping_changes(
                        &created_tables,
                        created_count,
                        &modified_entries,
                        modified_count,
                        virtual_addr,
                    );
                    return Err(PagingError::HugePageConflict);
                }
                // Intermediate entries participate in effective permissions. A writable or
                // user leaf cannot override restrictive parent bits, and a parent NX bit
                // would make an executable leaf unusable. Relax only the parent bits required
                // by this mapping; the leaf continues to enforce its own permissions.
                let updated = merge_parent_flags(current, flags);
                if updated != current {
                    modified_entries[modified_count] = (table_phys, idx[level], current);
                    modified_count += 1;
                    unsafe {
                        write_volatile(entry, updated);
                    }
                }
                table_phys = current & ADDRESS_MASK;
            }
        }

        let pt = match unsafe { self.table(table_phys) } {
            Ok(table) => table,
            Err(error) => {
                self.rollback_mapping_changes(
                    &created_tables,
                    created_count,
                    &modified_entries,
                    modified_count,
                    virtual_addr,
                );
                return Err(error);
            }
        };
        let leaf = unsafe { &mut (*pt)[idx[3]] };
        if unsafe { read_volatile(leaf) } & PRESENT != 0 {
            self.rollback_mapping_changes(
                &created_tables,
                created_count,
                &modified_entries,
                modified_count,
                virtual_addr,
            );
            return Err(PagingError::AlreadyMapped);
        }
        unsafe {
            write_volatile(
                leaf,
                (physical_addr & ADDRESS_MASK) | flags.bits() | extra_leaf_flags,
            );
        }
        flush_tlb_page(virtual_addr);
        Ok(())
    }

    /// Restores parent permissions and releases page-table frames after a failed map.
    fn rollback_mapping_changes(
        &mut self,
        created: &[(u64, usize, u64); 3],
        created_count: usize,
        modified: &[(u64, usize, u64); 3],
        modified_count: usize,
        virtual_addr: u64,
    ) {
        for &(table_phys, index, original_entry) in modified[..modified_count].iter().rev() {
            if let Ok(table) = unsafe { self.table(table_phys) } {
                unsafe {
                    write_volatile(&mut (*table)[index], original_entry);
                }
            }
        }
        for &(parent_phys, index, child_phys) in created[..created_count].iter().rev() {
            if let Ok(parent) = unsafe { self.table(parent_phys) } {
                unsafe {
                    write_volatile(&mut (*parent)[index], 0);
                }
                let _ = frame::free_frame(child_phys);
            }
        }
        if modified_count != 0 || created_count != 0 {
            flush_tlb_page(virtual_addr);
        }
    }

    /// Maps a batch of physical frames into consecutive virtual pages.
    ///
    /// If any mapping fails, mappings created by this call are removed before returning
    /// the original error. Physical frames remain owned by the caller. Intermediate page
    /// tables created during a failed attempt are currently retained for later reuse.
    pub fn map_4k_range(
        &mut self,
        virtual_start: u64,
        physical_frames: &[u64],
        flags: PageFlags,
    ) -> Result<(), PagingError> {
        if virtual_start % FRAME_SIZE != 0 {
            return Err(PagingError::UnalignedAddress);
        }
        if !is_canonical(virtual_start) {
            return Err(PagingError::NonCanonicalAddress);
        }
        if physical_frames.is_empty() {
            return Ok(());
        }

        let span = u64::try_from(physical_frames.len())
            .ok()
            .and_then(|count| count.checked_mul(FRAME_SIZE))
            .ok_or(PagingError::AddressOverflow)?;
        let last = virtual_start
            .checked_add(span - FRAME_SIZE)
            .ok_or(PagingError::AddressOverflow)?;
        if !is_canonical(last) || ((virtual_start >> 47) & 1) != ((last >> 47) & 1) {
            return Err(PagingError::NonCanonicalAddress);
        }

        // Validate every physical frame before changing any page-table entry.
        // This keeps malformed batches side-effect-free (no map/rollback cycle needed).
        for physical in physical_frames.iter().copied() {
            if physical % FRAME_SIZE != 0 {
                return Err(PagingError::UnalignedAddress);
            }
            if physical & !ADDRESS_MASK != 0 {
                return Err(PagingError::PhysicalAddressOutOfRange);
            }
        }

        for (index, physical) in physical_frames.iter().copied().enumerate() {
            let offset = u64::try_from(index)
                .ok()
                .and_then(|i| i.checked_mul(FRAME_SIZE))
                .ok_or(PagingError::AddressOverflow)?;
            let virtual_addr = virtual_start
                .checked_add(offset)
                .ok_or(PagingError::AddressOverflow)?;
            if let Err(error) = self.map_4k(virtual_addr, physical, flags) {
                for rollback_index in 0..index {
                    let rollback_offset = (rollback_index as u64) * FRAME_SIZE;
                    // Best-effort rollback: preserve the mapping error that caused failure.
                    let _ = self.unmap_4k(virtual_start + rollback_offset);
                }
                return Err(error);
            }
        }
        Ok(())
    }

    /// Removes a 4 KiB mapping and returns its physical frame; does not free that frame.
    pub fn unmap_4k(&mut self, virtual_addr: u64) -> Result<u64, PagingError> {
        if virtual_addr % FRAME_SIZE != 0 {
            return Err(PagingError::UnalignedAddress);
        }
        if !is_canonical(virtual_addr) {
            return Err(PagingError::NonCanonicalAddress);
        }

        let idx = indices(virtual_addr);
        let mut table_phys = self.root_phys;
        for level in 0..3 {
            let table = unsafe { self.table(table_phys)? };
            let entry = unsafe { read_volatile(&(*table)[idx[level]]) };
            if entry & PRESENT == 0 {
                return Err(PagingError::NotMapped);
            }
            if (level == 1 || level == 2) && entry & HUGE_PAGE != 0 {
                return Err(PagingError::HugePageConflict);
            }
            table_phys = entry & ADDRESS_MASK;
        }

        let pt = unsafe { self.table(table_phys)? };
        let leaf = unsafe { &mut (*pt)[idx[3]] };
        let old = unsafe { read_volatile(leaf) };
        if old & PRESENT == 0 {
            return Err(PagingError::NotMapped);
        }
        unsafe {
            write_volatile(leaf, 0);
        }
        flush_tlb_page(virtual_addr);
        Ok(old & ADDRESS_MASK)
    }

    unsafe fn table(&self, physical_addr: u64) -> Result<*mut [u64; ENTRY_COUNT], PagingError> {
        if physical_addr & (FRAME_SIZE - 1) != 0 {
            return Err(PagingError::InvalidPageTable);
        }
        Ok(self.phys_ptr(physical_addr)?.cast::<[u64; ENTRY_COUNT]>())
    }

    fn phys_ptr(&self, physical_addr: u64) -> Result<*mut u8, PagingError> {
        let virtual_addr = self
            .phys_offset
            .checked_add(physical_addr)
            .ok_or(PagingError::AddressOverflow)?;
        if !is_canonical(virtual_addr) {
            return Err(PagingError::NonCanonicalAddress);
        }
        Ok(virtual_addr as *mut u8)
    }
}

/// Maximum number of simultaneously mapped user pages tracked by one address space.
pub const MAX_USER_PAGES: usize = 256;
const USER_MIN_ADDRESS: u64 = 0x1_0000;
const USER_ADDRESS_LIMIT: u64 = 0x0000_8000_0000_0000;

/// Independent x86_64 page-table root with shared supervisor mappings in the upper half.
///
/// User mappings are created only through this type, which allocates and owns each data frame.
/// The upper PML4 half is copied from the active kernel page tables so kernel code, stack,
/// physical-memory mapping, and device mappings remain available after CR3 switches.
pub struct AddressSpace {
    root_phys: u64,
    phys_offset: u64,
    /// PML4 slots inherited from or reserved by the kernel must never host user mappings.
    reserved_user_slots: [u64; ENTRY_COUNT / 64],
    mapped_pages: [u64; MAX_USER_PAGES],
    mapped_count: usize,
}

impl AddressSpace {
    /// Creates a fresh address space with an empty user half and shared kernel mappings.
    ///
    /// # Safety
    /// phys_offset must be the valid writable physical-memory mapping supplied by the bootloader.
    pub unsafe fn new(phys_offset: u64) -> Result<Self, PagingError> {
        // SAFETY: forwarded contract guarantees the physical-memory mapping is valid.
        let active = unsafe { ActivePageTable::current(phys_offset) };
        let root_phys = frame::alloc_frame().ok_or(PagingError::OutOfFrames)?;
        let root_ptr = match active.phys_ptr(root_phys) {
            Ok(pointer) => pointer.cast::<[u64; ENTRY_COUNT]>(),
            Err(error) => {
                let _ = frame::free_frame(root_phys);
                return Err(error);
            }
        };
        // SAFETY: root_phys is a newly allocated frame mapped by phys_offset.
        unsafe {
            core::ptr::write_bytes(root_ptr.cast::<u8>(), 0, FRAME_SIZE as usize);
        }

        let source = match unsafe { active.table(active.root_phys) } {
            Ok(table) => table,
            Err(error) => {
                let _ = frame::free_frame(root_phys);
                return Err(error);
            }
        };
        // Preserve the kernel image mapping (PML4 index 2) and the physical-memory map.
        // The latter is not guaranteed to live in the upper canonical half: this bootloader
        // uses phys_offset=0x18000000000 (PML4 index 3), so omitting that slot faults as soon
        // as page-table/frame access uses phys_offset + physical_address after the CR3 switch.
        // Keep all upper-half mappings too, but leave user code (index 0) and the user stack
        // (index 255) private instead of inheriting the bootloader's lower-half mappings.
        // Clear USER on every inherited root entry so kernel mappings remain supervisor-only.
        let phys_map_index = indices(phys_offset)[0];
        let mut reserved_user_slots = [0u64; ENTRY_COUNT / 64];
        // These slots are also excluded when absent: teardown treats them as kernel-owned.
        for index in [2usize, phys_map_index] {
            reserved_user_slots[index / 64] |= 1u64 << (index % 64);
        }
        for index in 0..ENTRY_COUNT {
            if index < ENTRY_COUNT / 2 && index != 2 && index != phys_map_index {
                continue;
            }
            let entry = unsafe { read_volatile(&(*source)[index]) };
            if entry & PRESENT != 0 {
                unsafe {
                    write_volatile(&mut (*root_ptr)[index], entry & !USER);
                }
                reserved_user_slots[index / 64] |= 1u64 << (index % 64);
            }
        }

        // Verify the newly constructed root can still reach its own page through the
        // inherited physical-memory mapping. This is the first physical access performed
        // after CR3 changes, so fail during preparation rather than faulting in Ring 3.
        let probe_virtual = match phys_offset.checked_add(root_phys) {
            Some(address) => address,
            None => {
                let _ = frame::free_frame(root_phys);
                return Err(PagingError::AddressOverflow);
            }
        };
        let candidate = ActivePageTable {
            root_phys,
            phys_offset,
        };
        match candidate.translate(probe_virtual) {
            Ok(Some(mapped)) if mapped == root_phys => {}
            Ok(Some(_)) => {
                let _ = frame::free_frame(root_phys);
                return Err(PagingError::InvalidPageTable);
            }
            Ok(None) => {
                let _ = frame::free_frame(root_phys);
                return Err(PagingError::NotMapped);
            }
            Err(error) => {
                let _ = frame::free_frame(root_phys);
                return Err(error);
            }
        }

        Ok(Self {
            root_phys,
            phys_offset,
            reserved_user_slots,
            mapped_pages: [0; MAX_USER_PAGES],
            mapped_count: 0,
        })
    }

    /// Ensures a supervisor-only kernel virtual page is present in this address space.
    ///
    /// Resolve the physical frame through the active boot/kernel page tables before CR3 is
    /// switched. This protects statically allocated kernel stacks across address-space changes.
    pub fn ensure_kernel_mapping(&mut self, virtual_addr: u64) -> Result<(), PagingError> {
        if virtual_addr % FRAME_SIZE != 0 {
            return Err(PagingError::UnalignedAddress);
        }
        if !is_canonical(virtual_addr) {
            return Err(PagingError::NonCanonicalAddress);
        }

        // SAFETY: called while the boot/kernel address space is active and phys_offset is valid.
        let active = unsafe { ActivePageTable::current(self.phys_offset) };
        let physical = active
            .translate(virtual_addr)?
            .ok_or(PagingError::NotMapped)?;
        let mut target = ActivePageTable {
            root_phys: self.root_phys,
            phys_offset: self.phys_offset,
        };
        match target.translate(virtual_addr)? {
            Some(existing) if existing == (physical & !(FRAME_SIZE - 1)) => Ok(()),
            Some(_) => Err(PagingError::AlreadyMapped),
            None => target.map_4k(
                virtual_addr,
                physical & !(FRAME_SIZE - 1),
                PageFlags::KERNEL_DATA,
            ),
        }
    }

    pub fn root_physical_address(&self) -> u64 {
        self.root_phys
    }

    /// Returns the bootloader-provided physical-memory mapping offset.
    pub const fn physical_memory_offset(&self) -> u64 {
        self.phys_offset
    }

    pub fn mapped_user_pages(&self) -> usize {
        self.mapped_count
    }

    fn validate_user_page(&self, virtual_addr: u64) -> Result<(), PagingError> {
        validate_user_page_in_space(virtual_addr, &self.reserved_user_slots)
    }

    /// Allocates a zero-filled physical frame mapped as writable, non-executable user data.
    pub fn map_zeroed_user_page(&mut self, virtual_addr: u64) -> Result<(), PagingError> {
        self.map_zeroed_user_page_with_flags(virtual_addr, PageFlags::USER_DATA)
    }

    /// Allocates a zero-filled physical frame mapped as read-only, executable user code.
    pub fn map_zeroed_user_code_page(&mut self, virtual_addr: u64) -> Result<(), PagingError> {
        self.map_zeroed_user_page_with_flags(virtual_addr, PageFlags::USER_CODE)
    }

    pub fn map_zeroed_user_page_with_flags(
        &mut self,
        virtual_addr: u64,
        flags: PageFlags,
    ) -> Result<(), PagingError> {
        self.validate_user_page(virtual_addr)?;
        if !flags.user || (flags.writable && !flags.no_execute) {
            return Err(PagingError::InvalidPageTable);
        }
        if self.mapped_count == MAX_USER_PAGES {
            return Err(PagingError::OutOfFrames);
        }
        if self.mapped_pages[..self.mapped_count].contains(&virtual_addr) {
            return Err(PagingError::AlreadyMapped);
        }

        // SAFETY: phys_offset is validated by AddressSpace::new and remains valid.
        let mut table = ActivePageTable {
            root_phys: self.root_phys,
            phys_offset: self.phys_offset,
        };
        if table.translate(virtual_addr)?.is_some() {
            return Err(PagingError::AlreadyMapped);
        }

        let physical = frame::alloc_frame().ok_or(PagingError::OutOfFrames)?;
        let physical_ptr = match table.phys_ptr(physical) {
            Ok(pointer) => pointer,
            Err(error) => {
                let _ = frame::free_frame(physical);
                return Err(error);
            }
        };
        // SAFETY: physical is a newly allocated, exclusively owned frame.
        unsafe {
            core::ptr::write_bytes(physical_ptr, 0, FRAME_SIZE as usize);
        }

        if let Err(error) = table.map_4k(virtual_addr, physical, flags) {
            let _ = frame::free_frame(physical);
            return Err(error);
        }
        self.mapped_pages[self.mapped_count] = virtual_addr;
        self.mapped_count += 1;
        Ok(())
    }

    /// Removes a user page and returns its data frame to the physical allocator.
    pub fn unmap_user_page(&mut self, virtual_addr: u64) -> Result<(), PagingError> {
        self.validate_user_page(virtual_addr)?;
        let Some(index) = self.mapped_pages[..self.mapped_count]
            .iter()
            .position(|address| *address == virtual_addr)
        else {
            return Err(PagingError::NotMapped);
        };

        let mut table = ActivePageTable {
            root_phys: self.root_phys,
            phys_offset: self.phys_offset,
        };
        let physical = table.unmap_4k(virtual_addr)?;
        frame::free_frame(physical).map_err(|_| PagingError::InvalidPageTable)?;
        self.mapped_count -= 1;
        self.mapped_pages[index] = self.mapped_pages[self.mapped_count];
        self.mapped_pages[self.mapped_count] = 0;
        Ok(())
    }

    /// Copies bytes into already-mapped user pages through the physical-memory mapping.
    /// This deliberately bypasses user page write permissions only from kernel context.
    pub fn write_user_bytes(
        &mut self,
        virtual_addr: u64,
        source: &[u8],
    ) -> Result<(), PagingError> {
        if source.is_empty() {
            return Ok(());
        }
        let end = virtual_addr
            .checked_add(source.len() as u64)
            .ok_or(PagingError::AddressOverflow)?;
        if virtual_addr < USER_MIN_ADDRESS || end > USER_ADDRESS_LIMIT || end <= virtual_addr {
            return Err(PagingError::NonCanonicalAddress);
        }
        // Validate the entire destination before copying so a gap or reserved page cannot
        // leave a partially modified user image behind.
        self.validate_user_range(virtual_addr, source.len())?;
        let table = ActivePageTable {
            root_phys: self.root_phys,
            phys_offset: self.phys_offset,
        };
        let mut copied = 0usize;
        while copied < source.len() {
            let current = virtual_addr
                .checked_add(copied as u64)
                .ok_or(PagingError::AddressOverflow)?;
            let physical = table.translate(current)?.ok_or(PagingError::NotMapped)?;
            let physical_page_remaining = (FRAME_SIZE - (physical & (FRAME_SIZE - 1))) as usize;
            let count = core::cmp::min(physical_page_remaining, source.len() - copied);
            let destination = table.phys_ptr(physical)?;
            // SAFETY: destination is a mapped physical frame owned by this address space;
            // source and destination are valid for count bytes and may not overlap.
            unsafe {
                core::ptr::copy_nonoverlapping(source.as_ptr().add(copied), destination, count);
            }
            copied += count;
        }
        Ok(())
    }

    /// Validates that every page touched by a user range belongs to this address space.
    ///
    /// Empty ranges are accepted without dereferencing the address. Non-empty ranges must stay
    /// entirely within the canonical lower-half user range and every page must be mapped by this
    /// AddressSpace instance.
    pub fn validate_user_range(&self, virtual_addr: u64, length: usize) -> Result<(), PagingError> {
        if length == 0 {
            return Ok(());
        }
        let length_u64 = u64::try_from(length).map_err(|_| PagingError::AddressOverflow)?;
        let end = virtual_addr
            .checked_add(length_u64)
            .ok_or(PagingError::AddressOverflow)?;
        if virtual_addr < USER_MIN_ADDRESS || end > USER_ADDRESS_LIMIT || end <= virtual_addr {
            return Err(PagingError::NonCanonicalAddress);
        }

        let first_page = virtual_addr & !(FRAME_SIZE - 1);
        let last_page = (end - 1) & !(FRAME_SIZE - 1);
        let mut page = first_page;
        loop {
            self.validate_user_page(page)?;
            if !self.mapped_pages[..self.mapped_count].contains(&page) {
                return Err(PagingError::NotMapped);
            }
            if page == last_page {
                break;
            }
            page = page
                .checked_add(FRAME_SIZE)
                .ok_or(PagingError::AddressOverflow)?;
        }
        Ok(())
    }

    /// Copies bytes from mapped user memory into a kernel-owned destination buffer.
    ///
    /// This reads through the physical-memory mapping, so a user-controlled pointer is never
    /// directly dereferenced by the kernel. The destination must be a valid writable kernel slice.
    pub fn read_user_bytes(
        &self,
        virtual_addr: u64,
        destination: &mut [u8],
    ) -> Result<(), PagingError> {
        if destination.is_empty() {
            return Ok(());
        }
        self.validate_user_range(virtual_addr, destination.len())?;
        let table = ActivePageTable {
            root_phys: self.root_phys,
            phys_offset: self.phys_offset,
        };
        let mut copied = 0usize;
        while copied < destination.len() {
            let current = virtual_addr
                .checked_add(copied as u64)
                .ok_or(PagingError::AddressOverflow)?;
            let physical = table.translate(current)?.ok_or(PagingError::NotMapped)?;
            let remaining_in_page = (FRAME_SIZE - (physical & (FRAME_SIZE - 1))) as usize;
            let count = core::cmp::min(remaining_in_page, destination.len() - copied);
            let source = table.phys_ptr(physical)?;
            // SAFETY: validate_user_range checked ownership of every user page, translation
            // resolves through this address space, and destination is a valid mutable slice.
            // copy (not copy_nonoverlapping) also tolerates an unusual aliasing destination.
            unsafe {
                core::ptr::copy(source, destination.as_mut_ptr().add(copied), count);
            }
            copied += count;
        }
        Ok(())
    }

    /// Switches CR3 to this address space.
    ///
    /// # Safety
    /// Caller must ensure kernel execution state is valid under the shared upper-half mappings,
    /// and must not switch away while holding locks whose data could be unmapped in this space.
    pub unsafe fn activate(&self) {
        // SAFETY: the root frame is page-aligned and populated by AddressSpace::new.
        unsafe {
            arch::activate_address_space(self.root_phys);
        }
    }

    /// Destroys this address space and frees its user data frames and private page-table frames.
    ///
    /// # Safety
    /// This address space must not be active on any CPU. No pointers into its user mappings may
    /// be in use. Kernel upper-half tables are shared and are never traversed or freed.
    pub unsafe fn destroy(self) -> Result<(), PagingError> {
        // SAFETY: the caller guarantees this root is inactive and no user mapping is in use.
        unsafe {
            free_user_subtree(self.root_phys, self.phys_offset)?;
        }
        frame::free_frame(self.root_phys).map_err(|_| PagingError::InvalidPageTable)?;
        Ok(())
    }
}

fn validate_user_page_address(address: u64) -> Result<(), PagingError> {
    if address % FRAME_SIZE != 0 {
        return Err(PagingError::UnalignedAddress);
    }
    if address < USER_MIN_ADDRESS || address >= USER_ADDRESS_LIMIT || !is_canonical(address) {
        return Err(PagingError::NonCanonicalAddress);
    }
    Ok(())
}

fn validate_user_page_in_space(
    address: u64,
    reserved_slots: &[u64; ENTRY_COUNT / 64],
) -> Result<(), PagingError> {
    validate_user_page_address(address)?;
    let pml4_index = indices(address)[0];
    if reserved_slots[pml4_index / 64] & (1u64 << (pml4_index % 64)) != 0 {
        return Err(PagingError::ReservedUserAddress);
    }
    Ok(())
}

/// Recursively releases a private user-half page-table subtree (including its mapped data pages).
unsafe fn free_user_subtree(table_phys: u64, phys_offset: u64) -> Result<(), PagingError> {
    // SAFETY: callers pass page-table frames allocated for this address space.
    let table_ptr = phys_offset
        .checked_add(table_phys)
        .ok_or(PagingError::AddressOverflow)? as *mut [u64; ENTRY_COUNT];
    let phys_map_index = indices(phys_offset)[0];
    for index in 0..(ENTRY_COUNT / 2) {
        // These lower-half slots are inherited supervisor mappings, not owned user trees.
        // Never recurse into or free the shared kernel image or physical-memory map.
        if index == 2 || index == phys_map_index {
            continue;
        }
        let entry = unsafe { read_volatile(&(*table_ptr)[index]) };
        if entry & PRESENT == 0 {
            continue;
        }
        if entry & HUGE_PAGE != 0 {
            return Err(PagingError::HugePageConflict);
        }
        let child_phys = entry & ADDRESS_MASK;
        // At the leaf level the entry references user data, not another page table.
        // This helper is called for the PML4 root; infer level through the recursive helper.
        unsafe {
            free_user_table_level(child_phys, phys_offset, 3)?;
        }
        unsafe {
            write_volatile(&mut (*table_ptr)[index], 0);
        }
    }
    Ok(())
}

unsafe fn free_user_table_level(
    table_phys: u64,
    phys_offset: u64,
    level: usize,
) -> Result<(), PagingError> {
    let virtual_addr = phys_offset
        .checked_add(table_phys)
        .ok_or(PagingError::AddressOverflow)?;
    if !is_canonical(virtual_addr) {
        return Err(PagingError::NonCanonicalAddress);
    }
    let table_ptr = virtual_addr as *mut [u64; ENTRY_COUNT];
    for index in 0..ENTRY_COUNT {
        let entry = unsafe { read_volatile(&(*table_ptr)[index]) };
        if entry & PRESENT == 0 {
            continue;
        }
        if entry & HUGE_PAGE != 0 {
            return Err(PagingError::HugePageConflict);
        }
        let child_phys = entry & ADDRESS_MASK;
        if level == 1 {
            frame::free_frame(child_phys).map_err(|_| PagingError::InvalidPageTable)?;
        } else {
            unsafe {
                free_user_table_level(child_phys, phys_offset, level - 1)?;
            }
            frame::free_frame(child_phys).map_err(|_| PagingError::InvalidPageTable)?;
        }
        unsafe {
            write_volatile(&mut (*table_ptr)[index], 0);
        }
    }
    Ok(())
}

#[inline]
fn merge_parent_flags(entry: u64, flags: PageFlags) -> u64 {
    let mut updated = entry;
    if flags.writable {
        updated |= WRITABLE;
    }
    if flags.user {
        updated |= USER;
    }
    if !flags.no_execute {
        updated &= !NO_EXECUTE;
    }
    updated
}

#[inline]
fn indices(address: u64) -> [usize; 4] {
    [
        ((address >> 39) & 0x1ff) as usize,
        ((address >> 30) & 0x1ff) as usize,
        ((address >> 21) & 0x1ff) as usize,
        ((address >> 12) & 0x1ff) as usize,
    ]
}

#[inline]
fn is_canonical(address: u64) -> bool {
    let upper = address >> 48;
    let sign = (address >> 47) & 1;
    if sign == 0 {
        upper == 0
    } else {
        upper == 0xffff
    }
}

#[inline]
unsafe fn read_volatile<T: Copy>(ptr: *const T) -> T {
    core::ptr::read_volatile(ptr)
}

#[inline]
unsafe fn write_volatile<T>(ptr: *mut T, value: T) {
    core::ptr::write_volatile(ptr, value);
}

#[inline]
fn flush_tlb_page(address: u64) {
    // SAFETY: The active x86_64 page-table mutation path owns this address and flushes locally.
    unsafe {
        arch::invalidate_tlb_page(address);
    }
}

#[cfg(test)]
mod tests {
    use super::{indices, is_canonical, merge_parent_flags, PageFlags, NO_EXECUTE, USER, WRITABLE};

    #[test]
    fn failed_map_restores_parent_permissions() {
        use super::{ActivePageTable, PagingError, HUGE_PAGE, PRESENT};
        use crate::mm::frame::{self, FrameMemoryRegion};
        use crate::mm::mapper::PhysicalMemoryMapper;
        use core::ptr::NonNull;

        const BASE: u64 = 0x10_0000;
        const BACKING_BYTES: usize = 8 * 1024 * 1024;

        #[repr(align(4096))]
        struct Backing([u8; BACKING_BYTES]);

        #[derive(Clone, Copy)]
        struct Region;
        impl FrameMemoryRegion for Region {
            fn start(&self) -> u64 {
                BASE
            }
            fn end(&self) -> u64 {
                BASE + BACKING_BYTES as u64
            }
            fn is_usable(&self) -> bool {
                true
            }
        }

        struct Mapper {
            base: u64,
            length: usize,
            pointer: NonNull<u8>,
        }
        unsafe impl PhysicalMemoryMapper for Mapper {
            unsafe fn map_physical(&self, address: u64, size: usize) -> Option<NonNull<u8>> {
                let offset = usize::try_from(address.checked_sub(self.base)?).ok()?;
                if offset.checked_add(size)? > self.length {
                    return None;
                }
                // SAFETY: the checked range lies within this test's leaked backing buffer.
                NonNull::new(unsafe { self.pointer.as_ptr().add(offset) })
            }
        }

        // SAFETY: Backing contains only bytes; zero is a valid initial page-table image.
        let layout = std::alloc::Layout::new::<Backing>();
        let pointer = unsafe { std::alloc::alloc_zeroed(layout).cast::<Backing>() };
        assert!(!pointer.is_null());
        // SAFETY: the backing is intentionally leaked for the 'static mappings held by tests.
        let backing = unsafe { &mut *pointer };
        let backing_pointer = NonNull::new(backing.0.as_mut_ptr()).unwrap();
        let mapper = Mapper {
            base: BASE,
            length: BACKING_BYTES,
            pointer: backing_pointer,
        };
        // SAFETY: mapper and memory region cover the same dedicated test buffer.
        unsafe { frame::init(&[Region], &mapper) }.unwrap();

        let root_phys = frame::alloc_frame().unwrap();
        let pdpt_phys = frame::alloc_frame().unwrap();
        let phys_offset = backing_pointer.as_ptr() as u64 - BASE;
        let mut page_table = ActivePageTable {
            root_phys,
            phys_offset,
        };
        let root = unsafe { page_table.table(root_phys).unwrap() };
        let pdpt = unsafe { page_table.table(pdpt_phys).unwrap() };
        let original_parent = pdpt_phys | PRESENT | WRITABLE | NO_EXECUTE;
        unsafe {
            (*root)[0] = original_parent;
            (*pdpt)[1] = PRESENT | HUGE_PAGE | NO_EXECUTE;
        }

        assert_eq!(
            page_table.map_4k(0x4000_0000, BASE, PageFlags::USER_CODE),
            Err(PagingError::HugePageConflict),
        );
        assert_eq!(unsafe { (*root)[0] }, original_parent);
        assert_eq!(unsafe { (*pdpt)[1] }, PRESENT | HUGE_PAGE | NO_EXECUTE);
    }

    #[test]
    fn splits_virtual_address_into_four_indices() {
        assert_eq!(indices(0), [0, 0, 0, 0]);
        assert_eq!(indices(0x0000_7fff_ffff_f000), [255, 511, 511, 511]);
        assert_eq!(indices(0x0000_0180_0000_0000), [3, 0, 0, 0]);
        assert_eq!(indices(0xffff_8000_0000_0000), [256, 0, 0, 0]);
    }

    #[test]
    fn parent_permissions_allow_requested_leaf_access() {
        let restrictive = NO_EXECUTE;
        let flags = PageFlags {
            writable: true,
            user: true,
            no_execute: false,
        };
        let updated = merge_parent_flags(restrictive, flags);
        assert_ne!(updated & WRITABLE, 0);
        assert_ne!(updated & USER, 0);
        assert_eq!(updated & NO_EXECUTE, 0);
    }

    #[test]
    fn data_mapping_does_not_weaken_execute_permission() {
        let flags = PageFlags::KERNEL_DATA;
        let updated = merge_parent_flags(WRITABLE | NO_EXECUTE, flags);
        assert_ne!(updated & NO_EXECUTE, 0);
    }

    #[test]
    fn validates_user_page_address_range_and_alignment() {
        use super::{validate_user_page_address, PagingError};
        assert_eq!(validate_user_page_address(0x4000_0000), Ok(()));
        assert_eq!(
            validate_user_page_address(0x4000_0001),
            Err(PagingError::UnalignedAddress)
        );
        assert_eq!(
            validate_user_page_address(0x1000),
            Err(PagingError::NonCanonicalAddress)
        );
        assert_eq!(
            validate_user_page_address(0x0000_8000_0000_0000),
            Err(PagingError::NonCanonicalAddress)
        );
    }

    #[test]
    fn rejects_user_mappings_in_inherited_kernel_pml4_slots() {
        use super::{validate_user_page_in_space, PagingError};
        let mut reserved = [0u64; 8];
        for index in [2usize, 5] {
            reserved[index / 64] |= 1u64 << (index % 64);
        }

        assert_eq!(
            validate_user_page_in_space(0x0000_0100_0000_0000, &reserved),
            Err(PagingError::ReservedUserAddress)
        );
        assert_eq!(
            validate_user_page_in_space(0x0000_0280_0000_0000, &reserved),
            Err(PagingError::ReservedUserAddress)
        );
        assert_eq!(validate_user_page_in_space(0x4000_0000, &reserved), Ok(()));
        assert_eq!(
            validate_user_page_in_space(0x0000_7fff_ffff_f000, &reserved),
            Ok(())
        );
    }

    #[test]
    fn validates_full_user_ranges_before_copying() {
        use super::{AddressSpace, PagingError, MAX_USER_PAGES};
        let mut mapped_pages = [0u64; MAX_USER_PAGES];
        mapped_pages[0] = 0x400000;
        mapped_pages[1] = 0x401000;
        let mut reserved_user_slots = [0u64; 8];
        reserved_user_slots[2 / 64] |= 1u64 << (2 % 64);
        let space = AddressSpace {
            root_phys: 0,
            phys_offset: 0,
            reserved_user_slots,
            mapped_pages,
            mapped_count: 2,
        };

        assert_eq!(space.validate_user_range(0x400ff0, 32), Ok(()));
        assert_eq!(
            space.validate_user_range(0x400ff0, 0x2020),
            Err(PagingError::NotMapped)
        );
        assert_eq!(
            space.validate_user_range(0x10000000000, 1),
            Err(PagingError::ReservedUserAddress)
        );
        assert_eq!(space.validate_user_range(0xffff_ffff_ffff_ffff, 0), Ok(()));
    }

    #[test]
    fn checks_48_bit_canonical_addresses() {
        assert!(is_canonical(0x0000_7fff_ffff_ffff));
        assert!(is_canonical(0xffff_8000_0000_0000));
        assert!(!is_canonical(0x0000_8000_0000_0000));
        assert!(!is_canonical(0xffff_7fff_ffff_ffff));
    }
}
