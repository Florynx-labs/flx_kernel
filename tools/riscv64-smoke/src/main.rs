#![no_std]
#![no_main]

//! Runtime S-mode smoke image for QEMU `virt` with OpenSBI.
//! This validates boot handoff and SBI calls; it is not the full FLX kernel.

use core::arch::global_asm;
use core::arch::asm;
use core::panic::PanicInfo;

#[path = "../../../kernel/src/arch/riscv64/mod.rs"]
#[allow(dead_code)] // This runtime smoke exercises only the boot and SBI timer subset.
mod riscv64;

const SBI_EXT_BASE: usize = 0x10;
const SBI_BASE_PROBE_EXTENSION: usize = 3;
const SBI_EXT_TIME: usize = 0x5449_4d45;
const SBI_LEGACY_CONSOLE_PUTCHAR: usize = 1;

global_asm!(
    ".section .text.entry",
    ".globl _start",
    "_start:",
    "la sp, __flx_smoke_stack_top",
    "andi sp, sp, -16",
    "call flx_riscv64_qemu_main",
    "1: wfi",
    "j 1b",
    ".section .bss.stack,\"aw\",@nobits",
    ".balign 16",
    "__flx_smoke_stack_bottom:",
    ".skip 16384",
    "__flx_smoke_stack_top:",
    ".section .text"
);

fn console_write(bytes: &[u8]) {
    for byte in bytes {
        // SBI legacy console putchar is retained by OpenSBI for early S-mode diagnostics.
        let _ = unsafe {
            riscv64::sbi_call(
                SBI_LEGACY_CONSOLE_PUTCHAR,
                0,
                [*byte as usize, 0, 0, 0, 0, 0],
            )
        };
    }
}

fn read_time() -> u64 {
    let value: u64;
    // `rdtime` is exposed to S-mode by QEMU virt's OpenSBI environment.
    unsafe { asm!("rdtime {value}", value = out(reg) value, options(nomem, nostack)); }
    value
}

#[no_mangle]
extern "C" fn flx_riscv64_qemu_main(hart_id: usize, dtb_address: usize) -> ! {
    riscv64::disable_interrupts();
    console_write(b"FLX RISCV64 QEMU SMOKE: S-MODE ENTRY PASS\r\n");

    let time_probe = unsafe {
        riscv64::sbi_call(SBI_EXT_BASE, SBI_BASE_PROBE_EXTENSION, [SBI_EXT_TIME, 0, 0, 0, 0, 0])
    };
    let deadline = read_time().saturating_add(10_000_000);
    let timer_result = unsafe { riscv64::set_timer(deadline) };
    let timer_ok = time_probe.is_success()
        && time_probe.value == 1
        && timer_result.is_ok()
        && dtb_address != 0;

    if timer_ok {
        console_write(b"FLX RISCV64 SBI TIME: PASS\r\n");
    } else {
        console_write(b"FLX RISCV64 SBI TIME: FAIL\r\n");
    }

    if hart_id == 0 && timer_ok {
        console_write(b"FLX RISCV64 QEMU SMOKE: PASS\r\n");
    } else {
        console_write(b"FLX RISCV64 QEMU SMOKE: FAIL\r\n");
    }

    // Keep interrupts masked: this first runtime milestone validates SBI TIME programming,
    // not timer interrupt dispatch or PLIC/trap integration.
    let _ = unsafe { riscv64::set_timer(u64::MAX) };
    loop {
        unsafe { asm!("wfi", options(nomem, nostack)); }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    console_write(b"FLX RISCV64 QEMU SMOKE: PANIC\r\n");
    loop {
        unsafe { asm!("wfi", options(nomem, nostack)); }
    }
}
