//! FLX Kernel — Core Entry Point (Milestone v0.2.0)
//!
//! Developed by Florynx Labs.
//! High-performance, modular, secure general-purpose operating system kernel in Rust no_std.

#![no_std]
#![no_main]

extern crate alloc;

pub mod arch;
pub mod boot;
pub mod drivers;
pub mod framebuffer;
pub mod logging;
pub mod mm;

#[global_allocator]
pub(crate) static GLOBAL_ALLOCATOR: mm::heap::KernelHeap = mm::heap::KernelHeap::new();
pub mod sync;
pub mod task;

#[cfg(feature = "userspace-smoke")]
mod user_smoke;

// panic handler is in its own file and auto-linked as #[panic_handler]
mod panic;

use bootloader_api::config::Mapping;
use bootloader_api::{entry_point, BootInfo, BootloaderConfig};
use log::LevelFilter;

pub const KERNEL_VERSION: &str = "0.2.0";

/// Bootloader configuration requesting dynamic physical memory mapping.
pub static BOOTLOADER_CONFIG: BootloaderConfig = {
    let mut config = BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    config
};

entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

/// Kernel entry point called by the UEFI bootloader.
fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    // 0. Keep local interrupts masked until this kernel has installed its own
    //    exception environment and initialized the matching interrupt controller.
    //    Firmware interrupt state is not part of the kernel's runtime contract.
    arch::disable_local_interrupts();

    match arch::x86_64::cpu::init_fpu() {
        Ok(()) => {}
        Err(error) => {
            drivers::serial::SERIAL1.lock().init();
            crate::serial_println!("[ERROR] Required x86_64 FPU/SSE state unavailable: {:?}", error);
            arch::halt_forever();
        }
    }

    // 1. Initialize COM1 Serial port before any normal output.
    drivers::serial::SERIAL1.lock().init();

    // Initialize the fixed kernel heap before the remaining subsystems. It is backed by a
    // page-aligned, statically mapped 1 MiB BSS arena for this milestone.
    let heap_init = mm::heap::init(&GLOBAL_ALLOCATOR);

    // 2. Identify CPU — pure register read, no memory borrow.
    let cpu_vendor = arch::x86_64::cpu::get_cpu_vendor();

    // 3. Parse Boot Information & Memory Map before taking mutable framebuffer reference.
    //    We extract what we need from boot_info while it is still immutably accessible.
    let mem = {
        let summary = boot::KernelBootInfo::parse(boot_info);
        summary.memory_summary
    };
    let phys_offset = boot_info.physical_memory_offset.into_option();

    // 4. Initialize Framebuffer console (requires mutable borrow of boot_info.framebuffer).
    if let Some(framebuffer_raw) = boot_info.framebuffer.as_mut() {
        let info = framebuffer_raw.info();
        // SAFETY: 'static lifetime is guaranteed by the bootloader — the framebuffer
        // region is mapped for the full kernel lifetime and never reclaimed.
        let buffer: &'static mut [u8] = unsafe {
            core::slice::from_raw_parts_mut(
                framebuffer_raw.buffer_mut().as_mut_ptr(),
                framebuffer_raw.buffer_mut().len(),
            )
        };
        framebuffer::init(buffer, info);
    }

    // 5. Initialize Logger (dual-output: Serial COM1 + Framebuffer).
    logging::init(LevelFilter::Info);
    kok!("x86_64 FPU/SSE state (FXSAVE/FXRSTOR enabled)");

    // The allocator must be usable before any subsystem can rely on heap allocations.
    match heap_init {
        Ok(()) => match mm::heap::self_test(&GLOBAL_ALLOCATOR) {
            Ok(()) => kok!("Kernel heap (1 MiB early arena)"),
            Err(error) => {
                kerror!("Kernel heap self-test failed: {}", error);
                arch::halt_forever();
            }
        },
        Err(error) => {
            kerror!("Kernel heap initialization failed: {:?}", error);
            arch::halt_forever();
        }
    }

    // 6. Welcome Banner — Framebuffer
    framebuffer::set_color(framebuffer::Color::CYAN);
    crate::fb_println!("FLX KERNEL");
    crate::fb_println!("-------------------------");
    framebuffer::set_color(framebuffer::Color::WHITE);
    crate::fb_println!("Version:      {}", KERNEL_VERSION);
    crate::fb_println!("Architecture: x86_64 ({})", cpu_vendor.as_str());
    crate::fb_println!("Boot:         UEFI");
    crate::fb_println!("Runtime:      Rust no_std");
    crate::fb_println!();

    // 6b. Welcome Banner — Serial
    crate::serial_println!("==================================================");
    crate::serial_println!("FLX KERNEL v{} (Florynx Labs)", KERNEL_VERSION);
    crate::serial_println!("Architecture: x86_64 ({})", cpu_vendor.as_str());
    crate::serial_println!("Boot:         UEFI");
    crate::serial_println!("Runtime:      Rust no_std");
    crate::serial_println!("==================================================");

    // 7. Subsystem Status
    kok!("Boot");
    kok!("CPU ({})", cpu_vendor.as_str());
    kok!(
        "Memory map ({} regions, {} MB usable / {} MB total)",
        mem.region_count,
        mem.usable_bytes / (1024 * 1024),
        mem.total_bytes / (1024 * 1024)
    );
    kok!("Framebuffer");

    // 8. Install the target's exception environment through the HAL. On x86_64
    //    this loads GDT/TSS + IDT and runs the breakpoint self-test; on AArch64
    //    it publishes the EL1 vector table while interrupts remain masked.
    match arch::initialize_cpu_tables() {
        Ok(()) => kok!("Architecture CPU tables / exception vectors"),
        Err(error) => {
            kerror!("Architecture CPU initialization failed: {:?}", error);
            arch::halt_forever();
        }
    }

    // 9. Physical memory: frame allocator + self-test.
    match phys_offset {
        Some(offset) => {
            // SAFETY: Mapping::Dynamic provides the permanent writable linear map used by
            // this UEFI boot path. The adapter keeps that bootloader detail out of the allocator.
            let mapper = unsafe { boot::info::LinearPhysicalMemoryMapper::new(offset) };
            // SAFETY: the mapper covers the bootloader's physical map, and Usable regions
            // are the only ranges eligible for allocator metadata and frame allocation.
            match unsafe { mm::frame::init(&boot_info.memory_regions, &mapper) } {
                Ok(stats) => {
                    kok!(
                        "Frame allocator ({} frames tracked, {} MB free)",
                        stats.total_frames,
                        stats.free_frames as u64 * mm::frame::FRAME_SIZE / (1024 * 1024)
                    );
                    match mm::frame::self_test() {
                        Ok(()) => kok!("Frame allocator self-test"),
                        Err(e) => kerror!("Frame allocator self-test FAILED: {}", e),
                    }
                    match GLOBAL_ALLOCATOR.enable_growth(offset) {
                        Ok(()) => {
                            kok!(
                                "Heap growth ({} arenas max, {} KiB initial growth arena)",
                                mm::heap::MAX_GROWTH_ARENAS,
                                mm::heap::GROWTH_ARENA_MIN_SIZE / 1024
                            );
                            match mm::heap::growth_self_test(&GLOBAL_ALLOCATOR) {
                                Ok(()) => kok!(
                                    "Heap growth self-test ({} arena(s) mapped)",
                                    GLOBAL_ALLOCATOR.growth_arena_count()
                                ),
                                Err(e) => kerror!("Heap growth self-test FAILED: {}", e),
                            }
                            #[cfg(feature = "userspace-smoke")]
                            match mm::heap::growth_reclaim_self_test(&GLOBAL_ALLOCATOR) {
                                Ok(()) => kok!("Heap growth reclaimed an empty arena at capacity"),
                                Err(e) => kerror!("Heap growth reclaim self-test FAILED: {}", e),
                            }
                        }
                        Err(e) => kerror!("Heap growth unavailable: {:?}", e),
                    }
                }
                Err(e) => kerror!("Frame allocator init failed: {:?}", e),
            }
        }
        None => kerror!("Frame allocator: no physical memory mapping from bootloader"),
    }

    // 9b. Paging smoke test: inspect the bootloader's active CR3 without replacing it.
    // This deliberately translates existing kernel text and does not modify live mappings.
    if let Some(offset) = phys_offset {
        let active_table = unsafe { mm::paging::ActivePageTable::current(offset) };
        let probe = kernel_main as *const () as usize as u64;
        match active_table.translate(probe) {
            Ok(Some(physical)) => kok!(
                "Paging (active CR3, kernel VA {:#x} -> PA {:#x})",
                probe,
                physical
            ),
            Ok(None) => kerror!("Paging self-test: kernel entry is not mapped"),
            Err(e) => kerror!("Paging self-test failed: {:?}", e),
        }
    }

    // 10. x86_64 legacy device path: PIC, PIT (100 Hz), and PS/2 keyboard.
    //     These drivers remain target-specific until their device interfaces are split.
    drivers::pic::init();
    drivers::pit::init();
    drivers::keyboard::init();
    arch::enable_local_interrupts();

    // Bounded wait: prove the timer IRQ fires without risking a hang if it does not.
    let mut spins: u64 = 0;
    while drivers::pit::ticks() < 10 && spins < 200_000_000 {
        core::hint::spin_loop();
        spins += 1;
    }
    if drivers::pit::ticks() >= 10 {
        kok!(
            "Timer IRQ (PIT {} Hz, {} ticks, uptime {} ms)",
            drivers::pit::TICK_HZ,
            drivers::pit::ticks(),
            drivers::pit::uptime_ms()
        );
    } else {
        kerror!("Timer IRQ: no ticks received");
    }

    // Exercise the architecture-neutral round-robin policy before wiring it to PIT preemption.
    let mut scheduler = task::Scheduler::default();
    let first_task = scheduler.add_task().expect("scheduler capacity");
    let second_task = scheduler.add_task().expect("scheduler capacity");
    let first_selected = scheduler.schedule_next();
    let yielded_to = scheduler.yield_current().unwrap_or(None);
    if first_selected == Some(first_task) && yielded_to == Some(second_task) {
        kok!("Scheduler policy (round-robin yield dispatched next task)");
    } else {
        kerror!("Scheduler policy self-test failed");
    }
    if let Some(offset) = phys_offset {
        if arch::x86_64::context::start_preemptive_demo(offset) {
            kok!("PIT scheduler armed (boot + two kernel workers with guarded stacks)");
        }
    } else {
        kerror!("PIT scheduler not started: task stacks require the physical-memory mapping");
    }
    kok!("Keyboard IRQ (PS/2, press a key to test)");

    crate::fb_println!();
    framebuffer::set_color(framebuffer::Color::GREEN);
    crate::fb_println!("Kernel initialized.");
    framebuffer::set_color(framebuffer::Color::WHITE);

    crate::serial_println!();
    crate::serial_println!("[OK] Kernel initialized.");
    crate::serial_println!("[INFO] Entering safe kernel idle loop...");

    #[cfg(feature = "userspace-smoke")]
    {
        let offset = match phys_offset {
            Some(value) => value,
            None => {
                kerror!("Userspace smoke test requires the physical-memory mapping");
                arch::halt_forever();
            }
        };
        kok!("Preparing Ring 3 ELF smoke test");
        // SAFETY: bootloader physical mapping and frame allocator were initialized above;
        // the process is prepared inactive and entered only after GDT/IDT/syscalls are ready.
        let process = match unsafe { mm::process::UserProcess::prepare(user_smoke::ELF, offset) } {
            Ok(process) => process,
            Err(error) => {
                kerror!("Ring 3 ELF smoke preparation failed: {:?}", error);
                arch::halt_forever();
            }
        };
        // One-way transition: the test ELF writes a marker to COM1 and then spins.
        unsafe { process.enter() }
    }

    // 11. Idle loop: the HAL supplies the architecture-specific low-power wait.
    //     Keyboard polling remains part of the current x86_64 bring-up path.
    #[cfg(not(feature = "userspace-smoke"))]
    {
    let mut preemption_round_trip_reported = false;
    loop {
        while let Some(c) = drivers::keyboard::read_char() {
            crate::serial_print!("{}", c as char);
            crate::fb_print!("{}", c as char);
        }
        if arch::x86_64::context::reap_exited_test_worker() {
            kok!("Exited task reaped after context switch");
            match arch::x86_64::context::spawn_replacement_worker() {
                Ok(_) => kok!("Reaped context slot reused for a new task"),
                Err(error) => {
                    kerror!("Could not reuse reaped context slot: {:?}", error);
                    arch::halt_forever();
                }
            }
        }
        if !preemption_round_trip_reported && arch::x86_64::context::workers_fpu_validated() {
            let (samples, min_cycles, average_cycles, max_cycles) =
                arch::x86_64::context::switch_cycle_metrics();
            if samples >= 30 {
                if !arch::x86_64::context::boot_mxcsr_is_valid() {
                    kerror!("Boot task MXCSR was not preserved across timer preemption");
                    arch::halt_forever();
                }
                preemption_round_trip_reported = true;
                crate::serial_println!(
                    "[PERF] PIT task-switch dispatch: min/avg/max {}/{}/{} TSC ticks over {} switches",
                    min_cycles, average_cycles, max_cycles, samples
                );
                kok!("Timer preemption round trip and FPU state passed");
            }
        }
        arch::wait_for_interrupt();
    }
    }
}
