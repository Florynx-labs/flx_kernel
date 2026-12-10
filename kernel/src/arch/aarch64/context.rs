//! AArch64 kernel-thread context switching.
//!
//! Ported and adapted from vibeOS. The switch preserves the AAPCS64 callee-saved state;
//! exception/trap frames remain owned by the exception-entry path.
//! Copyright (c) 2026 Dimitri Fourny — SPDX-License-Identifier: MIT.
//! Upstream: https://github.com/DimitriFourny/vibeOS

use core::arch::global_asm;

/// Callee-saved state switched by cpu_switch_to. Layout must match the assembly offsets.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Context {
    /// x19..x28
    pub x19_x28: [u64; 10],
    pub frame_pointer: u64,
    pub link_register: u64,
    pub stack_pointer: u64,
    pub tpidr_el0: u64,
}

const _: () = assert!(core::mem::size_of::<Context>() == 112);

impl Context {
    /// Construct an initial context that returns to entry with x0=arg0 and x1=arg1.
    #[cfg(target_arch = "aarch64")]
    pub fn new(stack_top: usize, entry: usize, arg0: usize, arg1: usize) -> Self {
        let mut context = Self::default();
        context.x19_x28[0] = arg0 as u64;
        context.x19_x28[1] = arg1 as u64;
        context.x19_x28[2] = entry as u64; // x21: entry function for the trampoline
        context.link_register = __flx_aarch64_thread_trampoline as *const () as u64;
        context.stack_pointer = (stack_top & !0xf) as u64;
        context
    }
}

#[cfg(target_arch = "aarch64")]
global_asm!(
    r#"
    .section .text
    .balign 4
    .global __flx_aarch64_context_switch
__flx_aarch64_context_switch:
    mov x9, sp
    mrs x10, tpidr_el0
    stp x19, x20, [x0, #0]
    stp x21, x22, [x0, #16]
    stp x23, x24, [x0, #32]
    stp x25, x26, [x0, #48]
    stp x27, x28, [x0, #64]
    stp x29, x30, [x0, #80]
    stp x9, x10, [x0, #96]
    ldp x19, x20, [x1, #0]
    ldp x21, x22, [x1, #16]
    ldp x23, x24, [x1, #32]
    ldp x25, x26, [x1, #48]
    ldp x27, x28, [x1, #64]
    ldp x29, x30, [x1, #80]
    ldp x9, x10, [x1, #96]
    mov sp, x9
    msr tpidr_el0, x10
    ret

    .global __flx_aarch64_thread_trampoline
__flx_aarch64_thread_trampoline:
    mov x0, x19
    mov x1, x20
    mov x29, xzr
    mov x30, xzr
    blr x21
    brk #0
"#
);

#[cfg(target_arch = "aarch64")]
extern "C" {
    fn __flx_aarch64_context_switch(previous: *mut Context, next: *const Context);
    fn __flx_aarch64_thread_trampoline();
}

/// Switch from previous to next. The run-queue lock and IRQ mask must cover the switch.
///
/// # Safety
/// Both pointers must be valid; previous must be the current context, next must be initialized,
/// and the caller must prevent migration/preemption until the switch has completed.
#[cfg(target_arch = "aarch64")]
#[inline]
pub unsafe fn switch(previous: *mut Context, next: *const Context) {
    // SAFETY: upheld by the scheduler's context-switch critical section.
    unsafe {
        __flx_aarch64_context_switch(previous, next);
    }
}
