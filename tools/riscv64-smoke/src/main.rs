#![no_std]
#![no_main]

//! Runtime S-mode smoke image for QEMU `virt` with OpenSBI.
//! This validates boot handoff and SBI calls; it is not the full FLX kernel.

use core::arch::asm;
use core::arch::global_asm;
use core::panic::PanicInfo;
use core::slice;

#[path = "../../../kernel/src/arch/riscv64/mod.rs"]
#[allow(dead_code)] // This runtime smoke exercises only the boot and SBI timer subset.
mod riscv64;

#[path = "../../../kernel/src/boot/dtb.rs"]
#[allow(dead_code)] // This smoke exercises the validated memory-node reader only.
mod dtb;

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
    unsafe {
        asm!("rdtime {value}", value = out(reg) value, options(nomem, nostack));
    }
    value
}

/// Parses the firmware-provided DTB and checks that it describes non-empty root memory.
///
/// This validates the firmware description only; these ranges are not passed to an allocator.
///
/// # Safety
/// `address` must be the readable DTB pointer supplied by OpenSBI for this boot.
unsafe fn dtb_describes_memory(address: usize) -> bool {
    if address == 0 || address & 7 != 0 {
        return false;
    }
    // SAFETY: OpenSBI supplies a readable FDT pointer in a1; read only the fixed FDT header.
    let header = unsafe { slice::from_raw_parts(address as *const u8, 8) };
    let total_size = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if !(40..=16 * 1024 * 1024).contains(&total_size) {
        return false;
    }
    // SAFETY: the FDT header's bounded total size is validated again by DeviceTree::parse.
    let blob = unsafe { slice::from_raw_parts(address as *const u8, total_size) };
    let Ok(tree) = dtb::DeviceTree::parse(blob) else {
        return false;
    };
    let Ok(ranges) = tree.memory_register_ranges() else {
        return false;
    };
    let mut count = 0usize;
    let mut total_bytes = 0u64;
    for range in ranges {
        if range.size == 0 || range.address.checked_add(range.size).is_none() {
            return false;
        }
        count = count.saturating_add(1);
        let Some(next_total) = total_bytes.checked_add(range.size) else {
            return false;
        };
        total_bytes = next_total;
    }
    count != 0 && total_bytes != 0
}

#[no_mangle]
extern "C" fn flx_riscv64_qemu_main(hart_id: usize, dtb_address: usize) -> ! {
    riscv64::disable_interrupts();
    console_write(b"FLX RISCV64 QEMU SMOKE: S-MODE ENTRY PASS\r\n");

    // OpenSBI's a1 handoff is the active platform description. Validate the DTB memory
    // node, but do not expose it to the frame allocator until reservations are subtracted.
    let memory_description_ok = unsafe { dtb_describes_memory(dtb_address) };
    if memory_description_ok {
        console_write(b"FLX RISCV64 DTB MEMORY: PASS\r\n");
    } else {
        console_write(b"FLX RISCV64 DTB MEMORY: FAIL\r\n");
    }

    let time_supported =
        unsafe { riscv64::supports_sbi_extension(riscv64::SBI_EXT_TIME) }.unwrap_or(false);
    let deadline = read_time().saturating_add(10_000_000);
    let timer_result = unsafe { riscv64::set_timer(deadline) };
    let timer_ok = time_supported && timer_result.is_ok() && memory_description_ok;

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
        unsafe {
            asm!("wfi", options(nomem, nostack));
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    console_write(b"FLX RISCV64 QEMU SMOKE: PANIC\r\n");
    loop {
        unsafe {
            asm!("wfi", options(nomem, nostack));
        }
    }
}
