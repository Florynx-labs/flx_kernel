#![no_std]
#![no_main]

// First-stage AArch64 UEFI kernel bring-up image for QEMU virt.
// This deliberately does not claim to initialize the full FLX kernel subsystems.

use core::ffi::c_void;
use core::mem::size_of;
use core::panic::PanicInfo;
use core::ptr::{read_volatile, write_volatile};

// Compile the production AArch64 CPU contract and primitives into the firmware image.
#[path = "../../../kernel/src/arch/interface.rs"]
pub mod arch_interface;

// This UEFI-only smoke binary validates privileged AArch64 code before the production
// frame allocator is wired into the ARM64 kernel entry. These stubs are compile-only and
// are never called by the smoke path.
pub mod mm {
    pub mod frame {
        pub fn alloc_frame() -> Option<u64> {
            None
        }
        pub fn free_frame(_physical: u64) -> Result<(), ()> {
            Err(())
        }
    }
}

#[path = "../../../kernel/src/arch/aarch64/mod.rs"]
pub mod arch_aarch64;

#[path = "../../../kernel/src/boot/aarch64.rs"]
pub mod boot_aarch64;
#[path = "../../../kernel/src/boot/dtb.rs"]
pub mod dtb;

pub mod arch {
    pub use crate::arch_aarch64 as aarch64;
    pub use crate::arch_interface as interface;
}

pub mod boot {
    pub use crate::boot_aarch64 as aarch64;
    pub use crate::dtb;
}

use arch::interface::CpuArchitecture;

const PL011_BASE: usize = 0x0900_0000;
const UARTDR: usize = PL011_BASE;
const UARTFR: usize = PL011_BASE + 0x18;
const UARTIBRD: usize = PL011_BASE + 0x24;
const UARTFBRD: usize = PL011_BASE + 0x28;
const UARTLCR_H: usize = PL011_BASE + 0x2c;
const UARTCR: usize = PL011_BASE + 0x30;
const UARTICR: usize = PL011_BASE + 0x44;

const EFI_DTB_TABLE_GUID: EfiGuid = EfiGuid {
    data1: 0xb1b6_21d5,
    data2: 0xf19c,
    data3: 0x41a5,
    data4: [0x83, 0x0b, 0xd9, 0x15, 0x2c, 0x69, 0xaa, 0xe0],
};

#[repr(C)]
struct EfiTableHeader {
    signature: u64,
    revision: u32,
    header_size: u32,
    crc32: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct EfiGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct EfiConfigurationTable {
    vendor_guid: EfiGuid,
    vendor_table: *const c_void,
}

#[repr(C)]
struct EfiSystemTable {
    header: EfiTableHeader,
    firmware_vendor: *const u16,
    firmware_revision: u32,
    _alignment_padding: u32,
    console_in_handle: *mut c_void,
    console_in: *mut c_void,
    console_out_handle: *mut c_void,
    console_out: *mut c_void,
    standard_error_handle: *mut c_void,
    standard_error: *mut c_void,
    runtime_services: *mut c_void,
    boot_services: *mut c_void,
    number_of_table_entries: usize,
    configuration_table: *const EfiConfigurationTable,
}

/// Finds the UEFI Device Tree configuration-table entry and returns its bounded FDT blob.
///
/// # Safety
/// `system_table` and all firmware configuration-table pointers must be valid for this call.
unsafe fn firmware_device_tree(system_table: *mut c_void) -> Option<&'static [u8]> {
    if system_table.is_null() {
        return None;
    }
    // SAFETY: guaranteed by the UEFI entry-point contract and the caller's safety contract.
    let table = unsafe { &*system_table.cast::<EfiSystemTable>() };
    if (table.header.header_size as usize) < size_of::<EfiSystemTable>()
        || table.number_of_table_entries == 0
        || table.number_of_table_entries > 4096
        || table.configuration_table.is_null()
    {
        return None;
    }
    // SAFETY: the firmware table advertises this bounded array and its storage remains valid
    // while the UEFI application is running.
    let entries = unsafe {
        core::slice::from_raw_parts(table.configuration_table, table.number_of_table_entries)
    };
    let Some(entry) = entries
        .iter()
        .find(|entry| entry.vendor_guid == EFI_DTB_TABLE_GUID)
    else {
        return None;
    };
    let blob = entry.vendor_table.cast::<u8>();
    if blob.is_null() {
        return None;
    }
    // The FDT header's total-size field is the second big-endian u32.
    // SAFETY: the UEFI configuration-table entry points to an FDT header of at least 8 bytes.
    let header = unsafe { core::slice::from_raw_parts(blob, 8) };
    let total_size = u32::from_be_bytes(header[4..8].try_into().ok()?) as usize;
    if !(40..=16 * 1024 * 1024).contains(&total_size) {
        return None;
    }
    // SAFETY: the validated FDT header advertises this bounded blob size; DeviceTree::parse
    // validates every internal offset before any property access.
    Some(unsafe { core::slice::from_raw_parts(blob, total_size) })
}

#[inline]
unsafe fn mmio_write(address: usize, value: u32) {
    // SAFETY: The caller supplies a valid QEMU virt PL011 MMIO register address.
    unsafe { write_volatile(address as *mut u32, value) };
}

#[inline]
unsafe fn mmio_read(address: usize) -> u32 {
    // SAFETY: The caller supplies a valid QEMU virt PL011 MMIO register address.
    unsafe { read_volatile(address as *const u32) }
}

fn serial_init() {
    // QEMU virt exposes a PL011 UART at 0x0900_0000 with a 24 MHz reference clock.
    // Divisor 13 + fraction 1 gives approximately 115200 baud.
    unsafe {
        mmio_write(UARTCR, 0);
        mmio_write(UARTICR, 0x7ff);
        mmio_write(UARTIBRD, 13);
        mmio_write(UARTFBRD, 1);
        mmio_write(UARTLCR_H, 0x70); // 8-bit words, FIFO enabled.
        mmio_write(UARTCR, 0x301); // UART enabled, TX enabled, RX enabled.
    }
}

fn serial_write_hex(label: &[u8], value: u64) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    serial_write(label);
    for shift in (0..16).rev() {
        let digit = ((value >> (shift * 4)) & 0xf) as usize;
        serial_write(&[HEX[digit]]);
    }
    serial_write(b"\r\n");
}

fn serial_write(bytes: &[u8]) {
    for byte in bytes {
        unsafe {
            while mmio_read(UARTFR) & (1 << 5) != 0 {
                core::hint::spin_loop();
            }
            mmio_write(UARTDR, *byte as u32);
        }
    }
}

#[no_mangle]
pub extern "efiapi" fn efi_main(_image_handle: usize, system_table: *mut c_void) -> usize {
    serial_init();
    serial_write(b"FLX AARCH64 UEFI BOOT: PASS\r\n");

    // Prefer firmware DTB discovery. This QEMU UEFI build does not expose a DTB
    // configuration-table entry, so the isolated smoke uses the documented virt map.
    // Physical RAM still needs a reserved-memory-aware UEFI handoff before allocator use.
    let gic_bases = match unsafe { firmware_device_tree(system_table) } {
        Some(blob) => {
            let device_tree = match dtb::DeviceTree::parse(blob) {
                Ok(tree) => tree,
                Err(_) => {
                    serial_write(b"FLX AARCH64 DTB: INVALID\r\n");
                    <arch::aarch64::AArch64 as CpuArchitecture>::halt_forever();
                }
            };
            let ranges = match boot::aarch64::discover_gicv3_ranges(&device_tree) {
                Ok(ranges) => ranges,
                Err(_) => {
                    serial_write(b"FLX AARCH64 DTB GIC: DISCOVERY FAIL\r\n");
                    <arch::aarch64::AArch64 as CpuArchitecture>::halt_forever();
                }
            };
            match (
                usize::try_from(ranges.distributor.address),
                usize::try_from(ranges.redistributor.address),
            ) {
                (Ok(distributor), Ok(redistributor)) => {
                    serial_write(b"FLX AARCH64 DTB GIC: PASS\r\n");
                    arch::aarch64::gic::GicV3MmioBases {
                        distributor,
                        redistributor,
                    }
                }
                _ => {
                    serial_write(b"FLX AARCH64 DTB GIC: ADDRESS OVERFLOW\r\n");
                    <arch::aarch64::AArch64 as CpuArchitecture>::halt_forever();
                }
            }
        }
        None => {
            serial_write(b"FLX AARCH64 DTB: NOT PROVIDED; QEMU virt GIC profile\r\n");
            arch::aarch64::gic::QEMU_VIRT_GIC_BASES
        }
    };

    // Install the production EL1 vector table while all exception classes remain masked.
    if let Err(_error) = unsafe { arch::aarch64::exceptions::install_el1_vectors() } {
        serial_write(b"FLX AARCH64 EXCEPTION: VECTOR INSTALL FAIL\r\n");
        <arch::aarch64::AArch64 as CpuArchitecture>::halt_forever();
    }

    arch::aarch64::exceptions::trigger_controlled_breakpoint();
    let (esr, elr, far, unhandled_kind) = arch::aarch64::exceptions::last_exception_diagnostics();
    serial_write_hex(b"ESR_EL1=0x", esr);
    serial_write_hex(b"ELR_EL1=0x", elr);
    serial_write_hex(b"FAR_EL1=0x", far);
    let expected_brk = ((esr >> 26) & 0x3f) == 0x3c && (esr & 0xffff) == 0x0f00;
    if arch::aarch64::exceptions::controlled_exception_seen()
        && expected_brk
        && elr != 0
        && unhandled_kind == u64::MAX
    {
        serial_write(b"FLX AARCH64 EXCEPTION: PASS\r\n");
    } else {
        serial_write(b"FLX AARCH64 EXCEPTION: FAIL\r\n");
        <arch::aarch64::AArch64 as CpuArchitecture>::halt_forever();
    }

    // Exercise the production hardware-ASID allocator and the local ASID invalidation path.
    match arch::aarch64::mmu::allocate_asid() {
        Ok(asid) if asid != 0 => {
            // SAFETY: this smoke has not installed the freshly allocated ASID in TTBR0.
            unsafe { arch::aarch64::mmu::free_asid(asid) };
            serial_write(b"FLX AARCH64 ASID: PASS\r\n");
        }
        _ => {
            serial_write(b"FLX AARCH64 ASID: FAIL\r\n");
            <arch::aarch64::AArch64 as CpuArchitecture>::halt_forever();
        }
    }

    serial_write(b"FLX AARCH64 TIMER: INIT\r\n");
    if unsafe { arch::aarch64::timer::init_periodic_with_gic_bases(10, gic_bases) }.is_err() {
        serial_write(b"FLX AARCH64 TIMER: INIT FAIL\r\n");
        <arch::aarch64::AArch64 as CpuArchitecture>::halt_forever();
    }
    serial_write(b"FLX AARCH64 TIMER: READY\r\n");
    // Capture the programmed hardware state before unmasked IRQ delivery can
    // monopolize the CPU; this distinguishes timer programming from IRQ dispatch.
    let gic_before_wait = arch::aarch64::gic::timer_diagnostics();
    let timer_before_wait = arch::aarch64::timer::hardware_diagnostics();
    serial_write_hex(b"PRE_GICD_CTLR=0x", gic_before_wait[0]);
    serial_write_hex(b"PRE_GICR_WAKER=0x", gic_before_wait[2]);
    serial_write_hex(b"PRE_GICR_IGROUPR0=0x", gic_before_wait[3]);
    serial_write_hex(b"PRE_GICR_ISENABLER0=0x", gic_before_wait[4]);
    serial_write_hex(b"PRE_GICR_ISPENDR0=0x", gic_before_wait[5]);
    serial_write_hex(b"PRE_ICC_SRE_EL1=0x", gic_before_wait[6]);
    serial_write_hex(b"PRE_ICC_PMR_IGRPEN1=0x", gic_before_wait[7]);
    serial_write_hex(b"PRE_CNTFRQ_EL0=0x", timer_before_wait[0]);
    serial_write_hex(b"PRE_CNTVCT_EL0=0x", timer_before_wait[1]);
    serial_write_hex(b"PRE_CNTP_CTL_EL0=0x", timer_before_wait[2]);
    serial_write_hex(b"PRE_CNTV_CTL_EL0=0x", timer_before_wait[3]);
    // CNTVCT_EL0 was verified readable and advancing in the pre-wait snapshot.
    // Bound the smoke test to one architectural second, not an instruction count:
    // QEMU TCG speed varies and a short spin loop can finish before a 10 ms tick.
    let wait_start = arch::aarch64::timer::counter();
    let wait_budget = arch::aarch64::timer::frequency();
    while arch::aarch64::timer::ticks() < 3
        && arch::aarch64::timer::counter().wrapping_sub(wait_start) < wait_budget
    {
        core::hint::spin_loop();
    }
    let ticks = arch::aarch64::timer::ticks();
    let elapsed = arch::aarch64::timer::counter().wrapping_sub(wait_start);
    serial_write_hex(
        b"TIMER_LAST_IRQ=0x",
        arch::aarch64::timer::last_interrupt_id(),
    );
    serial_write_hex(
        b"TIMER_UNEXPECTED_IRQS=0x",
        arch::aarch64::timer::unexpected_interrupts(),
    );
    serial_write_hex(b"TIMER_ELAPSED_COUNTER_TICKS=0x", elapsed);
    serial_write_hex(b"TIMER_TICKS=0x", ticks);
    if ticks < 3 {
        let gic = arch::aarch64::gic::timer_diagnostics();
        let timer = arch::aarch64::timer::hardware_diagnostics();
        serial_write_hex(b"GICD_CTLR=0x", gic[0]);
        serial_write_hex(b"GICR_CTLR=0x", gic[1]);
        serial_write_hex(b"GICR_WAKER=0x", gic[2]);
        serial_write_hex(b"GICR_IGROUPR0=0x", gic[3]);
        serial_write_hex(b"GICR_ISENABLER0=0x", gic[4]);
        serial_write_hex(b"GICR_ISPENDR0=0x", gic[5]);
        serial_write_hex(b"ICC_SRE_EL1=0x", gic[6]);
        serial_write_hex(b"ICC_PMR_IGRPEN1=0x", gic[7]);
        serial_write_hex(b"CNTFRQ_EL0=0x", timer[0]);
        serial_write_hex(b"CNTVCT_EL0=0x", timer[1]);
        serial_write_hex(b"CNTP_CTL_EL0=0x", timer[2]);
        serial_write_hex(b"CNTV_CTL_EL0=0x", timer[3]);
    }
    arch::aarch64::timer::stop();
    if ticks >= 3 {
        serial_write(b"FLX AARCH64 TIMER: PASS\r\n");
    } else {
        serial_write(b"FLX AARCH64 TIMER: FAIL\r\n");
    }
    <arch::aarch64::AArch64 as CpuArchitecture>::halt_forever()
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    serial_write(b"FLX AARCH64 UEFI BOOT: PANIC\r\n");
    loop {
        unsafe {
            core::arch::asm!("wfe", options(nomem, nostack));
        }
    }
}
