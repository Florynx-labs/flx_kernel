//! Additional AArch64 CPU primitives ported and adapted from vibeOS.
//!
//! Copyright (c) 2026 Dimitri Fourny
//! SPDX-License-Identifier: MIT
//! Upstream: https://github.com/DimitriFourny/vibeOS
//! Adaptation: Florynx Labs, for FLX Kernel.
//!
//! These wrappers stay inside the AArch64 backend. Common kernel services must use the
//! architecture interface instead of depending on these register-level operations.

use core::arch::asm;

const DAIF_IRQ_MASK: u64 = 1 << 7;
const PSTATE_DIT: u64 = 1 << 24;

/// Save DAIF and mask IRQ exceptions. The assembly is a compiler memory barrier.
#[inline(always)]
pub fn irq_save() -> u64 {
    let daif: u64;
    // SAFETY: DAIF is readable and writable by privileged EL1 kernel code.
    unsafe {
        asm!("mrs {saved}, daif", "msr daifset, #2",
            saved = out(reg) daif, options(nostack, preserves_flags));
    }
    daif
}

/// Restore a DAIF snapshot previously returned by irq_save.
///
/// # Safety
/// The value must be a DAIF snapshot taken on this same CPU. Arbitrary values can enable
/// exceptions before their handlers and interrupt controller are ready.
#[inline(always)]
pub unsafe fn irq_restore(saved_daif: u64) {
    // SAFETY: the caller guarantees a same-CPU snapshot from irq_save.
    unsafe {
        asm!("msr daif, {saved}", saved = in(reg) saved_daif, options(nostack, preserves_flags));
    }
}

/// Returns whether IRQ exceptions are currently unmasked.
#[inline(always)]
pub fn irqs_enabled() -> bool {
    let daif: u64;
    // SAFETY: DAIF is readable from privileged EL1 code.
    unsafe {
        asm!("mrs {value}, daif", value = out(reg) daif, options(nomem, nostack, preserves_flags));
    }
    daif & DAIF_IRQ_MASK == 0
}

/// Read this CPU's TPIDR_EL1 register.
#[inline(always)]
pub fn tpidr_el1() -> usize {
    let value: usize;
    // SAFETY: TPIDR_EL1 is readable at EL1.
    unsafe {
        asm!("mrs {value}, tpidr_el1", value = out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Set TPIDR_EL1, commonly used for the per-CPU data pointer.
///
/// # Safety
/// value must point to initialized per-CPU data for this CPU and remain valid while used.
#[inline(always)]
pub unsafe fn set_tpidr_el1(value: usize) {
    // SAFETY: pointer lifetime and CPU ownership are guaranteed by the caller.
    unsafe {
        asm!("msr tpidr_el1, {value}", value = in(reg) value, options(nostack, preserves_flags));
    }
}

/// Whether FEAT_DIT is implemented by this CPU.
pub fn has_dit() -> bool {
    let value: u64;
    // SAFETY: ID_AA64PFR0_EL1 is a read-only architectural feature register.
    unsafe {
        asm!("mrs {value}, id_aa64pfr0_el1", value = out(reg) value, options(nomem, nostack, preserves_flags));
    }
    (value >> 48) & 0xf != 0
}

/// Enable PSTATE.DIT when supported. This does not replace constant-time code review.
pub fn enable_dit() -> bool {
    if !has_dit() {
        return false;
    }
    // SAFETY: the feature check confirms that the DIT system register is implemented.
    unsafe {
        asm!("msr s3_3_c4_c2_5, {value}", value = in(reg) PSTATE_DIT,
            options(nomem, nostack, preserves_flags));
    }
    true
}

/// Whether FEAT_PAN is implemented by this CPU.
pub fn has_pan() -> bool {
    let value: u64;
    // SAFETY: ID_AA64MMFR1_EL1 is a read-only architectural feature register.
    unsafe {
        asm!("mrs {value}, id_aa64mmfr1_el1", value = out(reg) value, options(nomem, nostack, preserves_flags));
    }
    (value >> 20) & 0xf != 0
}

/// Smallest data-cache line size in bytes (CTR_EL0.DminLine).
pub fn dcache_line_size() -> usize {
    let ctr: u64;
    // SAFETY: CTR_EL0 is a read-only architectural identification register.
    unsafe {
        asm!("mrs {ctr}, ctr_el0", ctr = out(reg) ctr, options(nomem, nostack, preserves_flags));
    }
    4usize << ((ctr >> 16) & 0xf)
}

/// Complete prior explicit memory accesses in the inner-shareable domain.
#[inline(always)]
pub fn dsb_ish() {
    // SAFETY: DSB is a privileged ordering instruction.
    unsafe {
        asm!("dsb ish", options(nostack, preserves_flags));
    }
}

/// Synchronize the instruction stream after system-register changes.
#[inline(always)]
pub fn isb() {
    // SAFETY: ISB is a privileged instruction-stream synchronization barrier.
    unsafe {
        asm!("isb", options(nostack, preserves_flags));
    }
}

/// Wait for an interrupt/event after completing prior explicit memory accesses.
#[inline(always)]
pub fn wfi() {
    // SAFETY: WFI is available at EL1 and resumes when an event/interrupt is signalled.
    unsafe {
        asm!("dsb sy", "wfi", options(nostack, preserves_flags));
    }
}

/// Whether IRQ exceptions were masked in a DAIF snapshot.
#[inline(always)]
pub const fn irqs_masked(saved_daif: u64) -> bool {
    saved_daif & DAIF_IRQ_MASK != 0
}
