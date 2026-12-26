//! AArch64 EL1 exception vector table and controlled exception diagnostics.
//!
//! The installer masks all exception classes before publishing VBAR_EL1. IRQs remain
//! masked until the caller explicitly enables them after its interrupt controller is ready.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const VECTOR_TABLE_ALIGNMENT: usize = 2048;
const CONTROLLED_BRK_IMMEDIATE: u64 = 0x0f00;
const ESR_EC_BRK64: u64 = 0x3c;

static CONTROLLED_EXCEPTION_SEEN: AtomicBool = AtomicBool::new(false);
static LAST_ESR: AtomicU64 = AtomicU64::new(0);
static LAST_ELR: AtomicU64 = AtomicU64::new(0);
static LAST_FAR: AtomicU64 = AtomicU64::new(0);
static LAST_UNHANDLED_KIND: AtomicU64 = AtomicU64::new(u64::MAX);

core::arch::global_asm!(
    r#"
    .section .text
    .balign 2048
    .global __flx_aarch64_el1_vectors
__flx_aarch64_el1_vectors:
    .macro vector_entry handler
        b \handler
        .space 124
    .endm

    // Current EL using SP0.
    vector_entry __flx_aarch64_sync_entry
    vector_entry __flx_aarch64_irq_entry
    vector_entry __flx_aarch64_fiq_entry
    vector_entry __flx_aarch64_serror_entry
    // Current EL using SPx.
    vector_entry __flx_aarch64_sync_entry
    vector_entry __flx_aarch64_irq_entry
    vector_entry __flx_aarch64_fiq_entry
    vector_entry __flx_aarch64_serror_entry
    // Lower EL using AArch64.
    vector_entry __flx_aarch64_sync_entry
    vector_entry __flx_aarch64_irq_entry
    vector_entry __flx_aarch64_fiq_entry
    vector_entry __flx_aarch64_serror_entry
    // Lower EL using AArch32 is unsupported by this AArch64 backend.
    vector_entry __flx_aarch64_unsupported_entry
    vector_entry __flx_aarch64_unsupported_entry
    vector_entry __flx_aarch64_unsupported_entry
    vector_entry __flx_aarch64_unsupported_entry

    // TrapFrame ABI (288 bytes):
    // x0..x30 @ 0..240, SP_EL0 @ 248, ELR @ 256, SPSR @ 264,
    // ESR @ 272, FAR @ 280. Keep in sync with arch/aarch64/trap.rs.
    .macro save_trap_frame
    stp x0,  x1,  [sp, #0]
    stp x2,  x3,  [sp, #16]
    stp x4,  x5,  [sp, #32]
    stp x6,  x7,  [sp, #48]
    stp x8,  x9,  [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    // SP_EL0 is also the active stack when the vector came from EL1t (SP0).
    // In that case it was decremented by the frame allocation; recover its pre-entry value.
    mrs x9, SPSR_EL1
    and x9, x9, #0xf
    cmp x9, #4
    mrs x9, SP_EL0
    b.ne 1f
    add x9, x9, #288
1:
    stp x30, x9, [sp, #240]
    mrs x10, ELR_EL1
    mrs x11, SPSR_EL1
    stp x10, x11, [sp, #256]
    mrs x12, ESR_EL1
    mrs x13, FAR_EL1
    stp x12, x13, [sp, #272]
    .endm

    .macro restore_trap_frame
    ldp x10, x11, [sp, #256]
    msr ELR_EL1, x10
    msr SPSR_EL1, x11
    // SP0 uses SP_EL0 as the active stack: defer its restoration to add sp, #288.
    // For EL0t/EL1h, SP_EL1 is active and SP_EL0 can be restored independently.
    and x11, x11, #0xf
    cmp x11, #4
    b.eq 1f
    ldr x0, [sp, #248]
    msr SP_EL0, x0
1:
    ldr x30, [sp, #240]
    ldr x1, [sp, #8]
    ldp x2,  x3,  [sp, #16]
    ldp x4,  x5,  [sp, #32]
    ldp x6,  x7,  [sp, #48]
    ldp x8,  x9,  [sp, #64]
    ldp x10, x11, [sp, #80]
    ldp x12, x13, [sp, #96]
    ldp x14, x15, [sp, #112]
    ldp x16, x17, [sp, #128]
    ldp x18, x19, [sp, #144]
    ldp x20, x21, [sp, #160]
    ldp x22, x23, [sp, #176]
    ldp x24, x25, [sp, #192]
    ldp x26, x27, [sp, #208]
    ldp x28, x29, [sp, #224]
    ldr x0, [sp, #0]
    .endm

    .global __flx_aarch64_sync_entry
__flx_aarch64_sync_entry:
    sub sp, sp, #288
    save_trap_frame
    mov x0, sp
    bl __flx_aarch64_sync_dispatch
    restore_trap_frame
    add sp, sp, #288
    eret

    .global __flx_aarch64_irq_entry
__flx_aarch64_irq_entry:
    sub sp, sp, #288
    save_trap_frame
    mov x0, sp
    bl __flx_aarch64_irq_dispatch
    restore_trap_frame
    add sp, sp, #288
    eret

    // AArch32 lower-EL entries are unsupported; stop without touching an untrusted frame.
    .global __flx_aarch64_unsupported_entry
__flx_aarch64_unsupported_entry:
2:
    wfe
    b 2b

    // FIQ and SError remain fatal until their independent policies are implemented.
    .global __flx_aarch64_fiq_entry
__flx_aarch64_fiq_entry:
    mov x0, #2
    b __flx_aarch64_unhandled_dispatch_entry
    .global __flx_aarch64_serror_entry
__flx_aarch64_serror_entry:
    mov x0, #3
    b __flx_aarch64_unhandled_dispatch_entry
__flx_aarch64_unhandled_dispatch_entry:
    bl __flx_aarch64_unhandled_dispatch
1:
    wfe
    b 1b
    "#
);

extern "C" {
    static __flx_aarch64_el1_vectors: u8;
}

/// Why EL1 vector installation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorInstallError {
    /// The caller is not running at the exception level required by this vector table.
    WrongExceptionLevel(u8),
    /// The linker did not place the vector table on its architectural 2 KiB boundary.
    MisalignedVectorTable { address: u64 },
}

/// Installs the aligned EL1 vector table and leaves IRQ/FIQ/SError/debug masked.
///
/// # Safety
/// Must be called from EL1 with a valid writable kernel stack. The vector table must remain
/// mapped and executable for the lifetime of the kernel.
pub unsafe fn install_el1_vectors() -> Result<(), VectorInstallError> {
    let level = super::current_exception_level();
    if level != 1 {
        return Err(VectorInstallError::WrongExceptionLevel(level));
    }

    // Mask all exception classes before publishing the vector table.
    unsafe {
        core::arch::asm!(
            "msr daifset, #0xf",
            options(nomem, nostack, preserves_flags)
        );
    }

    let address = core::ptr::addr_of!(__flx_aarch64_el1_vectors) as u64;
    if address as usize % VECTOR_TABLE_ALIGNMENT != 0 {
        return Err(VectorInstallError::MisalignedVectorTable { address });
    }

    // SAFETY: the linked vector table is 2 KiB aligned and remains in the image.
    unsafe {
        core::arch::asm!(
            "msr VBAR_EL1, {address}",
            "isb",
            address = in(reg) address,
            options(nostack, preserves_flags)
        );
    }
    Ok(())
}

/// Enables only IRQ exceptions after the GIC and IRQ handler are ready.
pub unsafe fn enable_irq() {
    // SAFETY: caller guarantees an installed vector table and initialized interrupt controller.
    unsafe {
        core::arch::asm!("msr daifclr, #2", options(nomem, nostack, preserves_flags));
    }
}

/// Triggers a controlled BRK exception; the sync handler advances ELR_EL1 and resumes here.
pub fn trigger_controlled_breakpoint() {
    // SAFETY: the exception vector table must have been installed before this call.
    unsafe {
        core::arch::asm!("brk #0xf00", options(nostack));
    }
}

/// Whether the controlled BRK was received and returned from successfully.
pub fn controlled_exception_seen() -> bool {
    CONTROLLED_EXCEPTION_SEEN.load(Ordering::Acquire)
}

pub fn last_exception_diagnostics() -> (u64, u64, u64, u64) {
    (
        LAST_ESR.load(Ordering::Relaxed),
        LAST_ELR.load(Ordering::Relaxed),
        LAST_FAR.load(Ordering::Relaxed),
        LAST_UNHANDLED_KIND.load(Ordering::Relaxed),
    )
}

#[no_mangle]
extern "C" fn __flx_aarch64_sync_dispatch(frame: *mut super::trap::TrapFrame) {
    // SAFETY: the vector entry allocates and initializes the complete 288-byte frame.
    let frame = unsafe { &mut *frame };
    let esr = frame.esr;
    let elr = frame.elr;
    let far = frame.far;
    LAST_ESR.store(esr, Ordering::Relaxed);
    LAST_ELR.store(elr, Ordering::Relaxed);
    LAST_FAR.store(far, Ordering::Relaxed);

    let exception_class = (esr >> 26) & 0x3f;
    let immediate = esr & 0xffff;
    if exception_class == ESR_EC_BRK64 && immediate == CONTROLLED_BRK_IMMEDIATE {
        // Update the saved frame; assembly restores ELR_EL1 from this field before ERET.
        if let Some(next_elr) = frame.elr.checked_add(4) {
            frame.elr = next_elr;
            CONTROLLED_EXCEPTION_SEEN.store(true, Ordering::Release);
            return;
        }
    }

    // Only an EL0-originated SVC64 is allowed to enter the minimal scalar syscall ABI.
    // Other user exceptions remain fatal until process termination and fault isolation exist.
    if exception_class == super::trap::ec::SVC64 as u64 && super::syscall::dispatch(frame) {
        return;
    }

    loop {
        unsafe {
            core::arch::asm!("wfe", options(nomem, nostack));
        }
    }
}

#[no_mangle]
extern "C" fn __flx_aarch64_irq_dispatch(frame: *mut super::trap::TrapFrame) {
    // SAFETY: the vector entry allocates and initializes the complete 288-byte frame.
    let frame = unsafe { &mut *frame };
    let raw_iar = super::gic::acknowledge_group1();
    let interrupt_id = super::gic::interrupt_id(raw_iar);
    if interrupt_id == 1023 {
        // A spurious IAR must not cause an immediate exception-return/re-entry loop.
        super::timer::handle_interrupt(interrupt_id);
        mask_irq_on_exception_return(frame);
        return;
    }

    super::timer::handle_interrupt(interrupt_id);
    super::gic::end_group1(raw_iar);

    if interrupt_id != super::gic::physical_timer_ppi() {
        // Keep early bring-up diagnosable: EOI the unexpected source and mask IRQ
        // in the saved PSTATE so the smoke test can report the offending INTID.
        LAST_UNHANDLED_KIND.store(interrupt_id as u64, Ordering::Relaxed);
        mask_irq_on_exception_return(frame);
    }
}

#[inline]
fn mask_irq_on_exception_return(frame: &mut super::trap::TrapFrame) {
    // SPSR_EL1 is restored from the frame by the common assembly epilogue.
    frame.spsr |= 1 << 7;
}

#[no_mangle]
extern "C" fn __flx_aarch64_unhandled_dispatch(kind: u64) -> ! {
    let esr: u64;
    let elr: u64;
    let far: u64;
    unsafe {
        core::arch::asm!("mrs {value}, ESR_EL1", value = out(reg) esr, options(nomem, nostack, preserves_flags));
        core::arch::asm!("mrs {value}, ELR_EL1", value = out(reg) elr, options(nomem, nostack, preserves_flags));
        core::arch::asm!("mrs {value}, FAR_EL1", value = out(reg) far, options(nomem, nostack, preserves_flags));
    }
    LAST_ESR.store(esr, Ordering::Relaxed);
    LAST_ELR.store(elr, Ordering::Relaxed);
    LAST_FAR.store(far, Ordering::Relaxed);
    LAST_UNHANDLED_KIND.store(kind, Ordering::Relaxed);
    loop {
        unsafe {
            core::arch::asm!("wfe", options(nomem, nostack));
        }
    }
}
