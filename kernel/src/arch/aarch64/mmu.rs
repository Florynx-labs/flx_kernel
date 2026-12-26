//! AArch64 stage-1 translation-regime controls and TLB/ASID primitives.
//!
//! This module deliberately does not pretend that x86 page-table structures are portable.
//! The allocator and page-table tree are integrated only when the AArch64 boot path supplies
//! valid table pages and a direct physical mapping.
//!
//! Adapted from the architecture contracts and register handling in vibeOS.
//! Copyright (c) 2026 Dimitri Fourny — SPDX-License-Identifier: MIT.
//! Upstream: https://github.com/DimitriFourny/vibeOS

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

pub const PAGE_SHIFT: u64 = 12;
pub const PAGE_SIZE: u64 = 1 << PAGE_SHIFT;
const ASID_BITS_SHIFT: u64 = 4;
const ASID_BITS_MASK: u64 = 0xf;
const ASID_BITMAP_WORDS: usize = 1024; // 65,536 ASIDs; ASID 0 is reserved.
static ASID_BITMAP: [AtomicU64; ASID_BITMAP_WORDS] =
    [const { AtomicU64::new(0) }; ASID_BITMAP_WORDS];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MmuError {
    UnsupportedPhysicalAddressSize(u8),
    InvalidRootAlignment,
    InvalidAsidWidth(u8),
    AsidExhausted,
}

/// Physical address size advertised by ID_AA64MMFR0_EL1.PARange, in bits.
pub fn physical_address_bits() -> Result<u8, MmuError> {
    let value: u64;
    // SAFETY: ID_AA64MMFR0_EL1 is a read-only architectural feature register.
    unsafe {
        asm!("mrs {v}, id_aa64mmfr0_el1", v = out(reg) value, options(nomem, nostack, preserves_flags));
    }
    let encoding = (value & 0xf) as u8;
    match encoding {
        0 => Ok(32),
        1 => Ok(36),
        2 => Ok(40),
        3 => Ok(42),
        4 => Ok(44),
        5 => Ok(48),
        // 52-bit output addresses require LPA2 descriptor and TCR.DS handling, not yet enabled.
        6 => Err(MmuError::UnsupportedPhysicalAddressSize(52)),
        other => Err(MmuError::UnsupportedPhysicalAddressSize(other)),
    }
}

/// Number of implemented ASID bits (8 or 16 on supported ARMv8 systems).
pub fn asid_bits() -> Result<u8, MmuError> {
    let value: u64;
    // SAFETY: ID_AA64MMFR0_EL1 is a read-only architectural feature register.
    unsafe {
        asm!("mrs {v}, id_aa64mmfr0_el1", v = out(reg) value, options(nomem, nostack, preserves_flags));
    }
    let encoding = ((value >> ASID_BITS_SHIFT) & ASID_BITS_MASK) as u8;
    match encoding {
        0 => Ok(8),
        2 => Ok(16),
        other => Err(MmuError::InvalidAsidWidth(other)),
    }
}

/// MAIR layout: Device-nGnRnE, Normal WB RA/WA, Device-nGnRE, Normal non-cacheable.
pub const MAIR_VALUE: u64 = 0x44_04_ff_00;

/// Build TCR_EL1 for 4 KiB granules, 48-bit VA, inner-shareable WB page-table walks.
/// IPS is selected from the CPU's advertised physical-address range.
pub fn tcr_value() -> Result<u64, MmuError> {
    let ips = match physical_address_bits()? {
        32 => 0,
        36 => 1,
        40 => 2,
        42 => 3,
        44 => 4,
        48 => 5,
        52 => 6,
        other => return Err(MmuError::UnsupportedPhysicalAddressSize(other)),
    };
    // T0SZ/T1SZ=16; TG0=4K; SH0/SH1=Inner; ORGN/IRGN=WB RA/WA.
    Ok(16
        | (1 << 8)
        | (1 << 10)
        | (3 << 12)
        | (16 << 16)
        | (1 << 24)
        | (1 << 26)
        | (3 << 28)
        | (2 << 30)
        | ((ips as u64) << 32))
}

/// Install translation-table roots and configure MAIR/TCR. This does not enable the MMU.
///
/// # Safety
/// Both roots must be 4 KiB aligned physical addresses of valid translation-table trees.
/// The tables must map the currently executing code, stack, vectors and required devices.
pub unsafe fn install_roots(ttbr0_phys: u64, ttbr1_phys: u64) -> Result<(), MmuError> {
    if ttbr0_phys & (PAGE_SIZE - 1) != 0 || ttbr1_phys & (PAGE_SIZE - 1) != 0 {
        return Err(MmuError::InvalidRootAlignment);
    }
    let tcr = tcr_value()?;
    // SAFETY: root validity and the currently executing mappings are caller invariants.
    unsafe {
        asm!(
            "dsb ishst",
            "msr mair_el1, {mair}",
            "msr tcr_el1, {tcr}",
            "msr ttbr0_el1, {ttbr0}",
            "msr ttbr1_el1, {ttbr1}",
            "isb",
            mair = in(reg) MAIR_VALUE,
            tcr = in(reg) tcr,
            ttbr0 = in(reg) ttbr0_phys,
            ttbr1 = in(reg) ttbr1_phys,
            options(nostack, preserves_flags)
        );
    }
    Ok(())
}

/// Enable stage-1 translation and data/instruction caches after valid roots are installed.
///
/// # Safety
/// Caller must have installed valid TTBR0/TTBR1 roots and ensured the current PC, stack,
/// vectors and all immediate data accesses are mapped identically across the transition.
pub unsafe fn enable_mmu_and_caches() {
    let sctlr: u64;
    // SAFETY: SCTLR_EL1 is accessible at EL1; preserve implementation-defined and RES1 bits.
    unsafe {
        asm!("mrs {v}, sctlr_el1", v = out(reg) sctlr, options(nomem, nostack, preserves_flags));
        let enabled = sctlr | 1 | (1 << 2) | (1 << 12) | (1 << 19); // M, C, I, WXN
        asm!("msr sctlr_el1, {v}", "isb", v = in(reg) enabled, options(nostack, preserves_flags));
    }
}

/// Invalidate one 4 KiB virtual page for all EL1 translation regimes in the inner-shareable domain.
///
/// # Safety
/// Mapping changes must be serialized and remote CPUs must participate in the shootdown protocol.
pub unsafe fn invalidate_page(virtual_address: u64) {
    let operand = (virtual_address >> PAGE_SHIFT) & 0x0000_0fff_ffff_ffff;
    // SAFETY: caller coordinates concurrent page-table mutation and remote shootdowns.
    unsafe {
        asm!("dsb ishst", "tlbi vaae1is, {va}", "dsb ish", "isb",
            va = in(reg) operand, options(nostack, preserves_flags));
    }
}

/// Invalidate all EL1 stage-1 translations on the current CPU.
///
/// # Safety
/// Caller must coordinate all CPUs using the affected address spaces.
pub unsafe fn invalidate_all() {
    // SAFETY: caller coordinates global address-space mutation.
    unsafe {
        asm!(
            "dsb ishst",
            "tlbi vmalle1is",
            "dsb ish",
            "isb",
            options(nostack, preserves_flags)
        );
    }
}

/// Invalidate every EL1 translation tagged with an ASID.
///
/// # Safety
/// The ASID must not be concurrently reused and remote CPUs must be included in the shootdown.
pub unsafe fn invalidate_asid(asid: u16) {
    let operand = (asid as u64) << 48;
    // SAFETY: caller guarantees ASID lifetime and shootdown coordination.
    unsafe {
        asm!("dsb ishst", "tlbi aside1is, {id}", "dsb ish", "isb",
            id = in(reg) operand, options(nostack, preserves_flags));
    }
}

/// Allocate a nonzero hardware ASID. Call free_asid only after the address space is quiescent.
pub fn allocate_asid() -> Result<u16, MmuError> {
    let bits = asid_bits()?;
    let limit = 1usize << bits;
    for (word_index, word) in ASID_BITMAP.iter().enumerate().take(limit.div_ceil(64)) {
        let mut current = word.load(Ordering::Relaxed);
        loop {
            let occupied = if word_index == 0 {
                current | 1
            } else {
                current
            };
            if occupied == u64::MAX {
                break;
            }
            let bit = (!occupied).trailing_zeros() as usize;
            let candidate = word_index * 64 + bit;
            if candidate >= limit {
                break;
            }
            match word.compare_exchange_weak(
                current,
                current | (1u64 << bit),
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(candidate as u16),
                Err(actual) => current = actual,
            }
        }
    }
    Err(MmuError::AsidExhausted)
}

/// Release a nonzero ASID after invalidating its translations on all CPUs.
///
/// # Safety
/// No CPU may still execute or access an address space carrying this ASID.
pub unsafe fn free_asid(asid: u16) {
    if asid == 0 {
        return;
    }
    // SAFETY: the caller guarantees the address space is no longer in use on any CPU.
    unsafe {
        invalidate_asid(asid);
    }
    let index = asid as usize;
    ASID_BITMAP[index / 64].fetch_and(!(1u64 << (index % 64)), Ordering::AcqRel);
}

// -----------------------------------------------------------------------------
// FLX-owned page-table tree. The register-level setup above is architecture-specific;
// allocation and ownership are delegated to the common physical-frame allocator.
// -----------------------------------------------------------------------------

const ENTRY_COUNT: usize = 512;
const DESC_VALID: u64 = 1;
const DESC_TABLE_OR_PAGE: u64 = 0b11;
const ATTR_INDEX_SHIFT: u64 = 2;
const AP_SHIFT: u64 = 6;
const SH_INNER: u64 = 0b11 << 8;
const ACCESS_FLAG: u64 = 1 << 10;
const NOT_GLOBAL: u64 = 1 << 11;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;
const OUTPUT_ADDRESS_MASK: u64 = 0x0000_ffff_ffff_f000;
const USER_LIMIT: u64 = 1 << 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageFlags {
    pub writable: bool,
    pub executable: bool,
    pub user: bool,
    pub device: bool,
}

impl PageFlags {
    pub const KERNEL_RW: Self = Self {
        writable: true,
        executable: false,
        user: false,
        device: false,
    };
    pub const KERNEL_RX: Self = Self {
        writable: false,
        executable: true,
        user: false,
        device: false,
    };
    pub const USER_RW: Self = Self {
        writable: true,
        executable: false,
        user: true,
        device: false,
    };
    pub const USER_RX: Self = Self {
        writable: false,
        executable: true,
        user: true,
        device: false,
    };
    pub const DEVICE: Self = Self {
        writable: true,
        executable: false,
        user: false,
        device: true,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageTableError {
    OutOfFrames,
    AddressOverflow,
    UnalignedAddress,
    PhysicalAddressOutOfRange,
    AddressOutsideTtbr0,
    WritableExecutable,
    DeviceExecutable,
    InvalidFlags,
    AlreadyMapped,
    NotMapped,
    BlockConflict,
    InvalidTable,
    InvalidAsid,
    Mmu(MmuError),
}

/// An owned lower-half TTBR0 page-table tree.
///
/// Physical frames backing mapped leaves remain owned by the caller. Intermediate translation
/// tables and the root are owned by this object. It supports 4 KiB pages and deliberately rejects
/// block descriptors until explicit huge-page ownership and splitting are implemented.
pub struct PageTable {
    root_phys: u64,
    physical_offset: u64,
    asid: u16,
    owns_asid: bool,
}

impl PageTable {
    /// Allocate an empty 4-level translation tree.
    ///
    /// # Safety
    /// The common frame allocator must be initialized. physical_offset must provide a permanent,
    /// writable, contiguous direct-map alias for every allocated physical page-table frame.
    pub unsafe fn new(physical_offset: u64, asid: u16) -> Result<Self, PageTableError> {
        let implemented_asid_bits = asid_bits().map_err(PageTableError::Mmu)?;
        if asid == 0 || (asid as u32) >= (1u32 << implemented_asid_bits) {
            return Err(PageTableError::InvalidAsid);
        }
        let root = crate::mm::frame::alloc_frame().ok_or(PageTableError::OutOfFrames)?;
        let table = Self {
            root_phys: root,
            physical_offset,
            asid,
            owns_asid: false,
        };
        let pointer = match table.table_pointer(root) {
            Ok(pointer) => pointer,
            Err(error) => {
                let _ = crate::mm::frame::free_frame(root);
                return Err(error);
            }
        };
        // SAFETY: the direct-map contract guarantees a writable 4 KiB page for this frame.
        unsafe {
            core::ptr::write_bytes(pointer, 0, PAGE_SIZE as usize);
        }
        Ok(table)
    }

    /// Allocate an ASID and root frame as one owned address-space object.
    ///
    /// # Safety
    /// The common frame allocator must be initialized. `physical_offset` must permanently map
    /// every allocated physical page-table frame to writable kernel memory.
    pub unsafe fn new_auto(physical_offset: u64) -> Result<Self, PageTableError> {
        let asid = allocate_asid().map_err(PageTableError::Mmu)?;
        match unsafe { Self::new(physical_offset, asid) } {
            Ok(mut table) => {
                table.owns_asid = true;
                Ok(table)
            }
            Err(error) => {
                // SAFETY: the newly allocated ASID has not been installed in TTBR0.
                unsafe { free_asid(asid) };
                Err(error)
            }
        }
    }

    pub const fn root_physical(&self) -> u64 {
        self.root_phys
    }
    pub const fn asid(&self) -> u16 {
        self.asid
    }

    fn table_pointer(&self, physical: u64) -> Result<*mut u64, PageTableError> {
        if physical & (PAGE_SIZE - 1) != 0 || physical & !OUTPUT_ADDRESS_MASK != 0 {
            return Err(PageTableError::InvalidTable);
        }
        let virtual_address = self
            .physical_offset
            .checked_add(physical)
            .ok_or(PageTableError::AddressOverflow)?;
        Ok(virtual_address as *mut u64)
    }

    #[inline]
    fn index(virtual_address: u64, level: usize) -> usize {
        ((virtual_address >> (39 - 9 * level)) & 0x1ff) as usize
    }

    fn leaf_descriptor(flags: PageFlags) -> Result<u64, PageTableError> {
        if flags.device && flags.executable {
            return Err(PageTableError::DeviceExecutable);
        }
        if flags.device && flags.user {
            return Err(PageTableError::InvalidFlags);
        }
        let attr_index = if flags.device { 0 } else { 1 };
        let mut descriptor = DESC_VALID
            | DESC_TABLE_OR_PAGE
            | ((attr_index as u64) << ATTR_INDEX_SHIFT)
            | ACCESS_FLAG;
        if !flags.device {
            descriptor |= SH_INNER;
        }
        let mut ap = 0u64;
        if flags.user {
            ap |= 1;
        }
        if !flags.writable {
            ap |= 2;
        }
        descriptor |= ap << AP_SHIFT;
        if flags.user {
            descriptor |= NOT_GLOBAL;
        }
        // Enforce W^X at the descriptor level for both privilege domains.
        if !flags.executable || flags.user {
            descriptor |= PXN;
        }
        if !flags.executable || !flags.user {
            descriptor |= UXN;
        }
        Ok(descriptor)
    }

    /// Map one 4 KiB leaf. The physical frame remains owned by the caller.
    ///
    /// # Safety
    /// The physical frame must be RAM or a correctly mapped device page matching flags. The caller
    /// must serialize page-table mutations and perform remote TLB shootdowns for active users.
    pub unsafe fn map_page(
        &mut self,
        virtual_address: u64,
        physical_address: u64,
        flags: PageFlags,
    ) -> Result<(), PageTableError> {
        if virtual_address & (PAGE_SIZE - 1) != 0 || physical_address & (PAGE_SIZE - 1) != 0 {
            return Err(PageTableError::UnalignedAddress);
        }
        if virtual_address >= USER_LIMIT {
            return Err(PageTableError::AddressOutsideTtbr0);
        }
        if physical_address & !OUTPUT_ADDRESS_MASK != 0 {
            return Err(PageTableError::PhysicalAddressOutOfRange);
        }
        if flags.writable && flags.executable {
            return Err(PageTableError::WritableExecutable);
        }
        let leaf_bits = Self::leaf_descriptor(flags)?;
        let mut current_table = self.root_phys;
        let mut created: [(u64, usize, u64); 3] = [(0, 0, 0); 3];
        let mut created_count = 0usize;

        for level in 0..3 {
            let table = match self.table_pointer(current_table) {
                Ok(pointer) => pointer,
                Err(error) => {
                    self.rollback_created_tables(&created, created_count);
                    return Err(error);
                }
            };
            let slot = Self::index(virtual_address, level);
            // SAFETY: current_table is an owned, aligned table page in the direct map.
            let entry = unsafe { core::ptr::read_volatile(table.add(slot)) };
            if entry & DESC_VALID == 0 {
                let child = match crate::mm::frame::alloc_frame() {
                    Some(frame) => frame,
                    None => {
                        self.rollback_created_tables(&created, created_count);
                        return Err(PageTableError::OutOfFrames);
                    }
                };
                let child_pointer = match self.table_pointer(child) {
                    Ok(pointer) => pointer,
                    Err(error) => {
                        let _ = crate::mm::frame::free_frame(child);
                        self.rollback_created_tables(&created, created_count);
                        return Err(error);
                    }
                };
                // SAFETY: this newly allocated frame is owned by this page-table tree.
                unsafe {
                    core::ptr::write_bytes(child_pointer, 0, PAGE_SIZE as usize);
                }
                // SAFETY: slot belongs to the current owned table.
                unsafe {
                    core::ptr::write_volatile(table.add(slot), child | DESC_TABLE_OR_PAGE);
                }
                created[created_count] = (current_table, slot, child);
                created_count += 1;
                current_table = child;
            } else {
                if entry & 0b11 != DESC_TABLE_OR_PAGE {
                    self.rollback_created_tables(&created, created_count);
                    return Err(PageTableError::BlockConflict);
                }
                current_table = entry & OUTPUT_ADDRESS_MASK;
            }
        }

        let leaf_table = match self.table_pointer(current_table) {
            Ok(pointer) => pointer,
            Err(error) => {
                self.rollback_created_tables(&created, created_count);
                return Err(error);
            }
        };
        let leaf_slot = Self::index(virtual_address, 3);
        // SAFETY: leaf_table is the owned final-level table.
        let existing = unsafe { core::ptr::read_volatile(leaf_table.add(leaf_slot)) };
        if existing & DESC_VALID != 0 {
            self.rollback_created_tables(&created, created_count);
            return Err(PageTableError::AlreadyMapped);
        }
        // SAFETY: leaf slot is exclusively mutated under the caller's page-table lock.
        unsafe {
            core::ptr::write_volatile(
                leaf_table.add(leaf_slot),
                (physical_address & OUTPUT_ADDRESS_MASK) | leaf_bits,
            );
            invalidate_page(virtual_address);
        }
        Ok(())
    }

    fn rollback_created_tables(&self, created: &[(u64, usize, u64); 3], count: usize) {
        for (parent_phys, slot, child_phys) in created[..count].iter().rev().copied() {
            if let Ok(parent) = self.table_pointer(parent_phys) {
                // SAFETY: rollback is called while the page-table mutation lock is held.
                unsafe {
                    core::ptr::write_volatile(parent.add(slot), 0);
                }
            }
            let _ = crate::mm::frame::free_frame(child_phys);
        }
    }

    /// Translate a lower-half virtual address through this table.
    pub fn translate(&self, virtual_address: u64) -> Result<Option<u64>, PageTableError> {
        if virtual_address >= USER_LIMIT {
            return Err(PageTableError::AddressOutsideTtbr0);
        }
        let mut table_phys = self.root_phys;
        for level in 0..4 {
            let table = self.table_pointer(table_phys)?;
            let slot = Self::index(virtual_address, level);
            // SAFETY: table_phys is a validated page-table frame in this owned tree.
            let entry = unsafe { core::ptr::read_volatile(table.add(slot)) };
            if entry & DESC_VALID == 0 {
                return Ok(None);
            }
            if level == 3 {
                if entry & 0b11 != DESC_TABLE_OR_PAGE {
                    return Err(PageTableError::InvalidTable);
                }
                return Ok(Some(
                    (entry & OUTPUT_ADDRESS_MASK) | (virtual_address & (PAGE_SIZE - 1)),
                ));
            }
            if entry & 0b11 != DESC_TABLE_OR_PAGE {
                return Err(PageTableError::BlockConflict);
            }
            table_phys = entry & OUTPUT_ADDRESS_MASK;
        }
        Err(PageTableError::InvalidTable)
    }

    /// Unmap one leaf and reclaim empty intermediate tables.
    ///
    /// # Safety
    /// The caller must ensure no remote CPU can use the old translation before table pages are
    /// reclaimed. The mapped data frame is returned to the caller and is not freed here.
    pub unsafe fn unmap_page(&mut self, virtual_address: u64) -> Result<u64, PageTableError> {
        if virtual_address & (PAGE_SIZE - 1) != 0 {
            return Err(PageTableError::UnalignedAddress);
        }
        if virtual_address >= USER_LIMIT {
            return Err(PageTableError::AddressOutsideTtbr0);
        }
        let mut tables = [0u64; 4];
        let mut slots = [0usize; 4];
        tables[0] = self.root_phys;
        let mut current = self.root_phys;
        for level in 0..4 {
            let table = self.table_pointer(current)?;
            let slot = Self::index(virtual_address, level);
            slots[level] = slot;
            tables[level] = current;
            // SAFETY: current is a table in the owned tree.
            let entry = unsafe { core::ptr::read_volatile(table.add(slot)) };
            if entry & DESC_VALID == 0 {
                return Err(PageTableError::NotMapped);
            }
            if level < 3 {
                if entry & 0b11 != DESC_TABLE_OR_PAGE {
                    return Err(PageTableError::BlockConflict);
                }
                current = entry & OUTPUT_ADDRESS_MASK;
            } else {
                if entry & 0b11 != DESC_TABLE_OR_PAGE {
                    return Err(PageTableError::InvalidTable);
                }
                let physical = entry & OUTPUT_ADDRESS_MASK;
                // SAFETY: leaf belongs to this owned tree.
                unsafe {
                    core::ptr::write_volatile(table.add(slot), 0);
                }
                // Complete local invalidation before reclaiming any now-empty table page.
                unsafe {
                    invalidate_page(virtual_address);
                }
                for child_level in (1..=3).rev() {
                    let child_phys = tables[child_level];
                    let child = self.table_pointer(child_phys)?;
                    let mut empty = true;
                    for index in 0..ENTRY_COUNT {
                        // SAFETY: scan of an owned table page while mutation is serialized.
                        if unsafe { core::ptr::read_volatile(child.add(index)) } & DESC_VALID != 0 {
                            empty = false;
                            break;
                        }
                    }
                    if !empty {
                        break;
                    }
                    let parent = self.table_pointer(tables[child_level - 1])?;
                    // SAFETY: parent slot points at the now-empty child table.
                    unsafe {
                        core::ptr::write_volatile(parent.add(slots[child_level - 1]), 0);
                    }
                    crate::mm::frame::free_frame(child_phys)
                        .map_err(|_| PageTableError::InvalidTable)?;
                }
                return Ok(physical | (virtual_address & (PAGE_SIZE - 1)));
            }
        }
        Err(PageTableError::InvalidTable)
    }

    /// Activate this table in TTBR0 while preserving the current TTBR1 kernel mapping.
    ///
    /// # Safety
    /// This table must map the executing code, stack and required kernel data. The caller must
    /// ensure the TTBR1 mapping is valid and coordinate TLB shootdowns across all CPUs.
    pub unsafe fn activate(&self) {
        let ttbr0 = ((self.asid as u64) << 48) | self.root_phys;
        // Invalidate stale translations before reusing this ASID, then switch only TTBR0.
        // MAIR/TCR/TTBR1 are global kernel translation-regime state and must not be rewritten
        // on every process switch.
        unsafe {
            invalidate_asid(self.asid);
            asm!(
                "dsb ishst",
                "msr ttbr0_el1, {root}",
                "isb",
                root = in(reg) ttbr0,
                options(nostack, preserves_flags)
            );
        }
    }

    /// Destroy all owned translation-table pages. Leaf frames remain caller-owned.
    ///
    /// # Safety
    /// No CPU may have this address space active and no page-table reader may be concurrent.
    pub unsafe fn destroy(self) -> Result<(), PageTableError> {
        unsafe fn free_tree(
            table: &PageTable,
            physical: u64,
            level: usize,
        ) -> Result<(), PageTableError> {
            let pointer = table.table_pointer(physical)?;
            if level < 3 {
                for index in 0..ENTRY_COUNT {
                    // SAFETY: this page belongs to the page-table tree being destroyed.
                    let entry = unsafe { core::ptr::read_volatile(pointer.add(index)) };
                    if entry & DESC_VALID != 0 && entry & 0b11 == DESC_TABLE_OR_PAGE {
                        unsafe {
                            free_tree(table, entry & OUTPUT_ADDRESS_MASK, level + 1)?;
                        }
                    }
                }
            }
            crate::mm::frame::free_frame(physical).map_err(|_| PageTableError::InvalidTable)
        }
        // SAFETY: caller guarantees the entire address space is quiescent.
        unsafe { free_tree(&self, self.root_phys, 0)? };
        if self.owns_asid {
            // SAFETY: destroy's contract ensures this address space is no longer active.
            unsafe { free_asid(self.asid) };
        }
        Ok(())
    }
}
