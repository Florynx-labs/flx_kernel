//! Interrupt and exception entry/dispatch for x86_64.
//!
//! Stable Rust has no `extern "x86-interrupt"` ABI, so every vector gets a tiny assembly
//! stub that normalizes the stack (pushes a dummy error code when the CPU does not),
//! pushes the vector number and all general-purpose registers, then calls
//! [`flx_interrupt_dispatch`] with a pointer to an [`InterruptFrame`]. The dispatcher returns
//! the frame to resume, allowing timer preemption between single-core kernel tasks.

use core::arch::global_asm;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::cpu;
use crate::drivers::pic;

/// Saved CPU state at interrupt entry. Field order matches the push order in the stubs
/// (lowest address first); the last five fields are pushed by the CPU itself.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct InterruptFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rbp: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    /// Hardware error code, or 0 for vectors that do not push one.
    pub error_code: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
}

impl InterruptFrame {
    /// Returns the interrupted stack pointer and stack selector.
    pub fn interrupted_stack(&self) -> (u64, u64) {
        let has_hardware_stack = self.cs & 3 != 0 || matches!(self.vector, 2 | 8 | 14);
        if has_hardware_stack {
            // SAFETY: Ring transitions and the three configured IST vectors push both words
            // directly after the 160-byte register/vector/iret frame.
            let words = unsafe { (self as *const Self).cast::<u64>().add(20) };
            // SAFETY: The hardware stack frame contains valid RSP and SS words here.
            unsafe { (words.read(), words.add(1).read()) }
        } else {
            let rsp = (self as *const Self as usize + core::mem::size_of::<Self>()) as u64;
            let ss: u16;
            // SAFETY: Reading SS is a side-effect-free selector read at CPL0.
            unsafe {
                core::arch::asm!("mov {0:x}, ss", out(reg) ss, options(nomem, nostack, preserves_flags));
            }
            (rsp, ss as u64)
        }
    }
}

/// Handler signature for registered vectors.
pub type Handler = fn(&mut InterruptFrame);

/// First vector used for hardware IRQs (remapped 8259 PIC).
pub const IRQ_BASE: u8 = 32;

static HANDLERS: [AtomicUsize; 256] = [const { AtomicUsize::new(0) }; 256];

/// Registers a handler for `vector`. Handlers run with interrupts disabled.
pub fn register_handler(vector: u8, handler: Handler) {
    HANDLERS[vector as usize].store(handler as usize, Ordering::Release);
}

fn handler_for(vector: usize) -> Option<Handler> {
    match HANDLERS[vector].load(Ordering::Acquire) {
        0 => None,
        // SAFETY: Only values stored by `register_handler` (valid `Handler` pointers) are non-zero.
        ptr => Some(unsafe { core::mem::transmute::<usize, Handler>(ptr) }),
    }
}

// ---------------------------------------------------------------------------------------
// Assembly stubs (Intel syntax, the Rust default for x86).
//
// Vectors that push an error code: 8, 10, 11, 12, 13, 14, 17, 21, 29, 30.
// ---------------------------------------------------------------------------------------
global_asm!(
    r#"
    .altmacro

    .macro FLX_STUB n
    .balign 16
    flx_isr_\n:
    .if (\n == 8) || (\n == 10) || (\n == 11) || (\n == 12) || (\n == 13) || (\n == 14) || (\n == 17) || (\n == 21) || (\n == 29) || (\n == 30)
    .else
        push 0
    .endif
        push \n
        jmp flx_isr_common
    .endm

    .macro FLX_TABLE_ENTRY n
        .long flx_isr_\n - .
    .endm

    .text
    .set flx_vec, 0
    .rept 256
        FLX_STUB %flx_vec
        .set flx_vec, flx_vec + 1
    .endr

    .balign 16
    flx_isr_common:
        cmp qword ptr [rsp], 2
        je .Lflx_nmi_fpu_save
        fxsave64 [rip + {irq_fpu_scratch}]
        jmp .Lflx_fpu_saved
    .Lflx_nmi_fpu_save:
        fxsave64 [rip + {nmi_fpu_scratch}]
    .Lflx_fpu_saved:
        push rax
        push rbx
        push rcx
        push rdx
        push rbp
        push rsi
        push rdi
        push r8
        push r9
        push r10
        push r11
        push r12
        push r13
        push r14
        push r15
        mov rdi, rsp
        mov r12, rsp
        and rsp, -16
        cld
        call {dispatch}
        mov rsp, rax
        cmp qword ptr [rsp + 120], 2
        jne .Lflx_restore_irq_fpu
        lea rcx, [rip + {nmi_fpu_scratch}]
        jmp .Lflx_restore_fpu
    .Lflx_restore_irq_fpu:
        mov rcx, qword ptr [rip + {irq_fpu_restore}]
    .Lflx_restore_fpu:
        fxrstor64 [rcx]
        pop r15
        pop r14
        pop r13
        pop r12
        pop r11
        pop r10
        pop r9
        pop r8
        pop rdi
        pop rsi
        pop rbp
        pop rdx
        pop rcx
        pop rbx
        pop rax
        add rsp, 16
        iretq

    .section .rodata.flx_isr_table,"a"
    .balign 4
    .global flx_isr_table
    flx_isr_table:
    .set flx_vec, 0
    .rept 256
        FLX_TABLE_ENTRY %flx_vec
        .set flx_vec, flx_vec + 1
    .endr

    .text
    .noaltmacro
    "#,
    dispatch = sym flx_interrupt_dispatch,
    irq_fpu_scratch = sym super::context::IRQ_FPU_SCRATCH,
    nmi_fpu_scratch = sym super::context::NMI_FPU_SCRATCH,
    irq_fpu_restore = sym super::context::IRQ_FPU_RESTORE,
);

extern "C" {
    /// 256 self-relative offsets: `stub_address = &table[i] + table[i]`.
    ///
    /// Offsets (not absolute addresses) keep the kernel position-independent: the target is
    /// linked as PIE and absolute 64-bit relocations against local symbols are rejected.
    static flx_isr_table: [i32; 256];
}

/// Address of the assembly stub for `vector` (used by the IDT).
pub fn isr_stub_address(vector: usize) -> u64 {
    assert!(vector < 256);
    // SAFETY: `flx_isr_table` is a read-only table of 256 entries emitted above, and
    // `vector` is in range, so the entry pointer is valid for reads.
    unsafe {
        let entry = core::ptr::addr_of!(flx_isr_table).cast::<i32>().add(vector);
        (entry as i64 + entry.read() as i64) as u64
    }
}

// ---------------------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------------------

const EXCEPTION_NAMES: [&str; 32] = [
    "Divide Error (#DE)",
    "Debug (#DB)",
    "Non-Maskable Interrupt",
    "Breakpoint (#BP)",
    "Overflow (#OF)",
    "Bound Range Exceeded (#BR)",
    "Invalid Opcode (#UD)",
    "Device Not Available (#NM)",
    "Double Fault (#DF)",
    "Coprocessor Segment Overrun",
    "Invalid TSS (#TS)",
    "Segment Not Present (#NP)",
    "Stack-Segment Fault (#SS)",
    "General Protection Fault (#GP)",
    "Page Fault (#PF)",
    "Reserved",
    "x87 Floating-Point (#MF)",
    "Alignment Check (#AC)",
    "Machine Check (#MC)",
    "SIMD Floating-Point (#XM)",
    "Virtualization (#VE)",
    "Control Protection (#CP)",
    "Reserved",
    "Reserved",
    "Reserved",
    "Reserved",
    "Reserved",
    "Reserved",
    "Hypervisor Injection (#HV)",
    "VMM Communication (#VC)",
    "Security (#SX)",
    "Reserved",
];

/// Single Rust entry point for every interrupt and exception.
extern "C" fn flx_interrupt_dispatch(frame: *mut InterruptFrame) -> *mut InterruptFrame {
    // SAFETY: The stub passes a pointer to the frame it just built on the current stack.
    let frame = unsafe { &mut *frame };
    let vector = frame.vector as usize;
    let current_frame = frame as *mut InterruptFrame;
    crate::arch::x86_64::context::select_fpu_scratch(vector);

    let resume_frame = if vector < 32 {
        handle_exception(frame);
        current_frame
    } else if (IRQ_BASE as usize..IRQ_BASE as usize + 16).contains(&vector) {
        let irq = (vector - IRQ_BASE as usize) as u8;
        // Spurious IRQ 7 / 15: acknowledge nothing (except the master for IRQ 15).
        if pic::is_spurious(irq) {
            current_frame
        } else {
            if let Some(handler) = handler_for(vector) {
                handler(frame);
            }
            pic::end_of_interrupt(irq);
            if irq == 0 {
                crate::arch::x86_64::context::on_timer_interrupt(frame)
            } else {
                current_frame
            }
        }
    } else if vector == crate::arch::x86_64::context::TASK_EXIT_VECTOR as usize {
        crate::arch::x86_64::context::on_task_exit_interrupt(frame)
    } else if let Some(handler) = handler_for(vector) {
        handler(frame);
        if vector == crate::drivers::io_apic::PIT_TIMER_VECTOR as usize {
            crate::arch::x86_64::context::on_timer_interrupt(frame)
        } else {
            current_frame
        }
    } else {
        crate::kwarn!("Unhandled interrupt vector {}", vector);
        current_frame
    };

    // An NMI may have run during this dispatcher and changed the shared restore selector.
    // Re-select this interrupt's scratch state unless the timer explicitly chose another task.
    if resume_frame == current_frame {
        crate::arch::x86_64::context::select_fpu_scratch(vector);
    }
    resume_frame
}

fn handle_exception(frame: &mut InterruptFrame) {
    // A registered handler takes precedence (used by tests and, later, by the VM subsystem).
    if let Some(handler) = handler_for(frame.vector as usize) {
        handler(frame);
        return;
    }

    match frame.vector {
        3 => {
            crate::kwarn!("Breakpoint at RIP={:#018x}", frame.rip);
        }
        _ => {
            dump_frame(frame);
            let name = EXCEPTION_NAMES[frame.vector as usize];
            panic!("unrecoverable CPU exception: {}", name);
        }
    }
}

fn dump_frame(f: &InterruptFrame) {
    let name = EXCEPTION_NAMES[f.vector as usize];
    // CR2 is overwritten by any nested page fault. Capture it before logging, because the
    // logger may touch a mapping that is missing in the newly activated address space.
    let fault_address = if f.vector == 14 {
        Some(cpu::read_cr2())
    } else {
        None
    };
    let (interrupted_rsp, interrupted_ss) = f.interrupted_stack();
    crate::kerror!(
        "EXCEPTION {} (vector {}), error={:#x}, CR2={:#018x}, RIP={:#018x}, CS={:#06x}, RSP={:#018x}, SS={:#06x}, RFLAGS={:#x}",
        name,
        f.vector,
        f.error_code,
        fault_address.unwrap_or(0),
        f.rip,
        f.cs,
        interrupted_rsp,
        interrupted_ss,
        f.rflags
    );
    if f.vector == 14 {
        let e = f.error_code;
        crate::kerror!(
            "  access [{}{}{}{}]",
            if e & 1 != 0 {
                "protection "
            } else {
                "not-present "
            },
            if e & 2 != 0 { "write " } else { "read " },
            if e & 4 != 0 { "user " } else { "kernel " },
            if e & 16 != 0 { "ifetch" } else { "" },
        );
    }
    crate::kerror!(
        "  RAX={:#018x} RBX={:#018x} RCX={:#018x}",
        f.rax,
        f.rbx,
        f.rcx
    );
    crate::kerror!(
        "  RDX={:#018x} RSI={:#018x} RDI={:#018x}",
        f.rdx,
        f.rsi,
        f.rdi
    );
    crate::kerror!(
        "  RBP={:#018x} R8 ={:#018x} R9 ={:#018x}",
        f.rbp,
        f.r8,
        f.r9
    );
}

/// Triggers a breakpoint exception (`int3`); used as a boot-time IDT self-test.
pub fn trigger_breakpoint() {
    // SAFETY: `int3` raises #BP, which our handler logs and resumes from.
    unsafe {
        core::arch::asm!("int3", options(nomem, nostack));
    }
}
