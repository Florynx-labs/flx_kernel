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
    unsafe { asm!("mrs {v}, id_aa64mmfr0_el1", v = out(reg) value, options(nomem, nostack, preserves_flags)); }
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
    unsafe { asm!("mrs {v}, id_aa64mmfr0_el1", v = out(reg) value, options(nomem, nostack, preserves_flags)); }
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
        32 => 0, 36 => 1, 40 => 2, 42 => 3, 44 => 4, 48 => 5, 52 => 6,
        other => return Err(MmuError::UnsupportedPhysicalAddressSize(other)),
    };
    // T0SZ/T1SZ=16; TG0=4K; SH0/SH1=Inner; ORGN/IRGN=WB RA/WA.
    Ok(16
        | (1 << 8) | (1 << 10) | (3 << 12)
        | (16 << 16) | (1 << 24) | (1 << 26) | (3 << 28)
        | (2 << 30) | ((ips as u64) << 32))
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
    unsafe { asm!("dsb ishst", "tlbi vmalle1is", "dsb ish", "isb", options(nostack, preserves_flags)); }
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
            let occupied = if word_index == 0 { current | 1 } else { current };
            if occupied == u64::MAX { break; }
            let bit = (!occupied).trailing_zeros() as usize;
            let candidate = word_index * 64 + bit;
            if candidate >= limit { break; }
            match word.compare_exchange_weak(
                current, current | (1u64 << bit), Ordering::AcqRel, Ordering::Relaxed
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
    if asid == 0 { return; }
    // SAFETY: the caller guarantees the address space is no longer in use on any CPU.
    unsafe { invalidate_asid(asid); }
    let index = asid as usize;
    ASID_BITMAP[index / 64].fetch_and(!(1u64 << (index % 64)), Ordering::AcqRel);
}
