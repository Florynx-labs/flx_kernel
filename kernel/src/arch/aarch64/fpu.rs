//! AArch64 FP/SIMD register context for user threads.
//!
//! The kernel must be built with a soft-float policy if this lazy-save design is used:
//! kernel code must not borrow user FP/SIMD registers. The scheduler owns migration tracking.
//! Ported and adapted from vibeOS.
//! Copyright (c) 2026 Dimitri Fourny — SPDX-License-Identifier: MIT.
//! Upstream: https://github.com/DimitriFourny/vibeOS

use core::arch::global_asm;

/// V0..V31, FPCR and FPSR.
#[repr(C, align(16))]
#[derive(Clone)]
pub struct FpState {
    pub vectors: [u128; 32],
    pub fpcr: u64,
    pub fpsr: u64,
}

impl FpState {
    pub const fn zeroed() -> Self {
        Self {
            vectors: [0; 32],
            fpcr: 0,
            fpsr: 0,
        }
    }
}
/// Enable EL1 access to FP/ASIMD when the CPU implements the feature.
#[cfg(target_arch = "aarch64")]
pub fn enable_access() -> bool {
    let features: u64;
    // SAFETY: ID_AA64PFR0_EL1 is a read-only feature register.
    unsafe {
        core::arch::asm!("mrs {v}, id_aa64pfr0_el1", v = out(reg) features, options(nomem, nostack, preserves_flags));
    }
    let fp_field = (features >> 16) & 0xf;
    let simd_field = (features >> 20) & 0xf;
    if fp_field == 0xf || simd_field == 0xf {
        return false;
    }
    let cpacr: u64;
    // SAFETY: CPACR_EL1 is writable at EL1; FPEN=0b11 grants EL0/EL1 access.
    unsafe {
        core::arch::asm!("mrs {v}, cpacr_el1", v = out(reg) cpacr, options(nomem, nostack, preserves_flags));
        let enabled = cpacr | (3 << 20);
        core::arch::asm!("msr cpacr_el1, {v}", "isb", v = in(reg) enabled, options(nostack, preserves_flags));
    }
    true
}

impl Default for FpState {
    fn default() -> Self {
        Self::zeroed()
    }
}
const _: () = assert!(core::mem::size_of::<FpState>() == 528);

#[cfg(target_arch = "aarch64")]
global_asm!(
    r#"
    .arch_extension fp
    .arch_extension simd
    .section .text
    .balign 4
    .global __flx_aarch64_fpu_save
__flx_aarch64_fpu_save:
    stp q0, q1, [x0, #0]
    stp q2, q3, [x0, #32]
    stp q4, q5, [x0, #64]
    stp q6, q7, [x0, #96]
    stp q8, q9, [x0, #128]
    stp q10, q11, [x0, #160]
    stp q12, q13, [x0, #192]
    stp q14, q15, [x0, #224]
    stp q16, q17, [x0, #256]
    stp q18, q19, [x0, #288]
    stp q20, q21, [x0, #320]
    stp q22, q23, [x0, #352]
    stp q24, q25, [x0, #384]
    stp q26, q27, [x0, #416]
    stp q28, q29, [x0, #448]
    stp q30, q31, [x0, #480]
    mrs x1, fpcr
    mrs x2, fpsr
    str x1, [x0, #512]
    str x2, [x0, #520]
    ret
    .global __flx_aarch64_fpu_restore
__flx_aarch64_fpu_restore:
    ldp q0, q1, [x0, #0]
    ldp q2, q3, [x0, #32]
    ldp q4, q5, [x0, #64]
    ldp q6, q7, [x0, #96]
    ldp q8, q9, [x0, #128]
    ldp q10, q11, [x0, #160]
    ldp q12, q13, [x0, #192]
    ldp q14, q15, [x0, #224]
    ldp q16, q17, [x0, #256]
    ldp q18, q19, [x0, #288]
    ldp q20, q21, [x0, #320]
    ldp q22, q23, [x0, #352]
    ldp q24, q25, [x0, #384]
    ldp q26, q27, [x0, #416]
    ldp q28, q29, [x0, #448]
    ldp q30, q31, [x0, #480]
    ldr x1, [x0, #512]
    ldr x2, [x0, #520]
    msr fpcr, x1
    msr fpsr, x2
    ret
"#
);

#[cfg(target_arch = "aarch64")]
extern "C" {
    fn __flx_aarch64_fpu_save(state: *mut FpState);
    fn __flx_aarch64_fpu_restore(state: *const FpState);
}

/// Save this CPU's user FP/SIMD register file.
///
/// # Safety
/// state must be writable, aligned, and exclusively owned by the calling CPU.
#[cfg(target_arch = "aarch64")]
pub unsafe fn save(state: *mut FpState) {
    // SAFETY: caller provides the valid state buffer and excludes concurrent access.
    unsafe {
        __flx_aarch64_fpu_save(state);
    }
}

/// Restore this CPU's user FP/SIMD register file.
///
/// # Safety
/// state must be readable, aligned, and exclusively owned by the calling CPU.
#[cfg(target_arch = "aarch64")]
pub unsafe fn restore(state: *const FpState) {
    // SAFETY: caller provides the valid state buffer and excludes concurrent mutation.
    unsafe {
        __flx_aarch64_fpu_restore(state);
    }
}
