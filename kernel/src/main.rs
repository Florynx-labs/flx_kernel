//! FLX Kernel — Core Entry Point (Milestone v0.3.0)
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
pub mod fs;
pub mod logging;
pub mod mm;
pub mod net;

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

pub const KERNEL_VERSION: &str = "0.3.0";

/// Bootloader configuration requesting dynamic physical memory mapping.
pub static BOOTLOADER_CONFIG: BootloaderConfig = {
    let mut config = BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    config
};

entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

/// Kernel entry point called by the UEFI bootloader.
fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    #[cfg(not(feature = "userspace-smoke"))]
    let boot_start_tsc = arch::x86_64::cpu::read_tsc();
    #[cfg(not(feature = "userspace-smoke"))]
    let mut tsc_frequency_hz = arch::x86_64::cpu::tsc_frequency_hz();
    #[cfg(not(feature = "userspace-smoke"))]
    let mut tsc_frequency_source = "CPUID";
    // 0. Keep local interrupts masked until this kernel has installed its own
    //    exception environment and initialized the matching interrupt controller.
    //    Firmware interrupt state is not part of the kernel's runtime contract.
    arch::disable_local_interrupts();

    match arch::x86_64::cpu::init_fpu() {
        Ok(()) => {}
        Err(error) => {
            drivers::serial::SERIAL1.lock().init();
            crate::serial_println!(
                "[ERROR] Required x86_64 FPU/SSE state unavailable: {:?}",
                error
            );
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

    // 3. Normalize firmware data through the architecture-neutral handoff before borrowing
    //    the framebuffer mutably. The memory map adapter is zero-copy and needs no heap.
    let phys_offset = boot_info.physical_memory_offset.into_option();
    let rsdp_addr = boot_info.rsdp_addr.into_option();
    let memory_map = boot::info::UefiMemoryMap::new(&boot_info.memory_regions[..]);
    let handoff = match boot::handoff::BootHandoff::new(
        boot::handoff::BootSource::Uefi,
        &memory_map,
        phys_offset,
        boot::handoff::FirmwareTables {
            acpi_rsdp: rsdp_addr,
            device_tree: None,
            device_tree_len: None,
        },
        None,
    ) {
        Ok(handoff) => handoff,
        Err(error) => {
            crate::serial_println!("[ERROR] Invalid firmware boot handoff: {:?}", error);
            arch::halt_forever();
        }
    };
    let mem = boot::KernelBootInfo::summarize_handoff(handoff.memory_map);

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
            match unsafe { mm::frame::init(&handoff, &mapper) } {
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

    #[cfg(target_arch = "x86_64")]
    let acpi_topology: Option<arch::x86_64::acpi::MadtInfo>;
    #[cfg(target_arch = "x86_64")]
    let io_apic_inventory: Option<drivers::io_apic::IoApicInventory>;

    #[cfg(target_arch = "x86_64")]
    {
        acpi_topology = match (
            handoff.firmware_tables.acpi_rsdp,
            handoff.physical_memory_offset,
        ) {
            (Some(rsdp), Some(offset)) => {
                // SAFETY: The UEFI bootloader provides the ACPI RSDP and this kernel requested
                // its physical-memory mapping. The parser bounds every firmware table read.
                match unsafe { arch::x86_64::acpi::discover(rsdp, offset) } {
                    Ok(topology) => {
                        kok!(
                            "ACPI MADT ({} CPU(s), {} I/O APIC(s), {} IRQ override(s))",
                            topology.cpu_count,
                            topology.io_apic_count,
                            topology.irq_override_count
                        );
                        Some(topology)
                    }
                    Err(error) => {
                        kwarn!("ACPI MADT discovery unavailable: {:?}", error);
                        None
                    }
                }
            }
            _ => {
                kwarn!("ACPI MADT discovery unavailable: firmware pointer or physical map missing");
                None
            }
        };
        io_apic_inventory = if let (Some(topology), Some(offset)) =
            (acpi_topology.as_ref(), phys_offset)
        {
            // SAFETY: ACPI supplied the IO-APIC MMIO addresses and the bootloader maps physical
            // memory; the probe maps each register page uncached and performs read-only access.
            match unsafe { drivers::io_apic::probe(topology, offset) } {
                Ok(inventory) if inventory.count > 0 => {
                    kok!(
                        "IO-APIC MMIO probe ({} controller(s), {} redirection entries; PIC routing retained)",
                        inventory.count, inventory.total_redirection_entries
                    );
                    Some(inventory)
                }
                Ok(_) => {
                    kwarn!("IO-APIC MMIO probe found no controllers");
                    None
                }
                Err(error) => {
                    kwarn!("IO-APIC MMIO probe unavailable: {:?}; PIC retained", error);
                    None
                }
            }
        } else {
            None
        };

        // Scan PCI before enabling interrupts. Enumeration itself is read-only; a bound driver
        // may later enable only the resources it has validated for its specific device.
        let (pci_devices, pci_buses, pci_overflow) = drivers::pci::init();
        if pci_devices == 0 {
            kwarn!("PCI scan found no functions across {} bus(es)", pci_buses);
        } else if pci_overflow {
            kwarn!(
                "PCI inventory capped at {} devices across {} buses",
                pci_devices,
                pci_buses
            );
        } else {
            kok!(
                "PCI inventory ({} functions across {} bus(es))",
                pci_devices,
                pci_buses
            );
        }
        let mut decoded_bars = 0usize;
        let mut pci_capabilities = 0usize;
        let mut malformed_capability_lists = 0usize;
        let mut modern_virtio_devices = 0usize;
        let mut modern_virtio_regions = 0usize;
        let mut modern_virtio_pci_config_accesses = 0usize;
        let mut modern_virtio_common_mappings = 0usize;
        let mut modern_virtio_feature_handshakes = 0usize;
        let mut modern_virtio_queues_configured = 0usize;
        let mut malformed_virtio_capabilities = 0usize;
        let mut display_controllers = 0usize;
        let mut first_display_controller = None;
        for device_index in 0..drivers::pci::device_count() {
            if let Some(device) = drivers::pci::device(device_index) {
                if device.class_code == 0x03 {
                    display_controllers += 1;
                    if first_display_controller.is_none() {
                        first_display_controller = Some(device);
                    }
                }
                pci_capabilities = pci_capabilities.saturating_add(device.capabilities.len());
                if device.capability_error.is_some() {
                    malformed_capability_lists = malformed_capability_lists.saturating_add(1);
                }
                match drivers::virtio_pci::VirtioPciRegions::discover(&device) {
                    Ok(Some(regions)) => {
                        modern_virtio_devices = modern_virtio_devices.saturating_add(1);
                        modern_virtio_regions = modern_virtio_regions.saturating_add(
                            [regions.common, regions.notify, regions.isr, regions.device]
                                .iter()
                                .filter(|region| region.is_some())
                                .count(),
                        );
                        if regions.pci_config.is_some() {
                            modern_virtio_pci_config_accesses =
                                modern_virtio_pci_config_accesses.saturating_add(1);
                        }
                        if device.vendor_id == 0x1af4 && device.device_id == 0x1050 {
                            if let (Some(offset), Some(common), Some(notify)) =
                                (phys_offset, regions.common, regions.notify)
                            {
                                // SAFETY: this QEMU GPU function is exclusively owned by the
                                // kernel; its validated DMA buffers stay owned until shutdown.
                                match unsafe {
                                    drivers::virtio_modern::probe_gpu_display_info(
                                        &device, &common, &notify, offset,
                                    )
                                } {
                                    Ok(info) => {
                                        modern_virtio_common_mappings += 1;
                                        modern_virtio_feature_handshakes += 1;
                                        modern_virtio_queues_configured += 1;
                                        match (info.mode, info.scanout_active) {
                                            (Some((width, height)), true) => {
                                                match drivers::virtio_modern::fill_rect(
                                                    16, 16, 96, 64, 0xffd4_af37,
                                                ) {
                                                    Ok(()) => kok!(
                                                        "VirtIO-GPU active ({} queue entries): {}x{} scanout; rectangle API drew 96x64; VERSION_1 {:#018x}",
                                                        info.queue_size, width, height, info.accepted_features
                                                    ),
                                                    Err(error) => {
                                                        kwarn!("VirtIO-GPU rectangle draw failed: {:?}", error);
                                                        if let Err(shutdown_error) = drivers::virtio_modern::shutdown_gpu() {
                                                            kwarn!("VirtIO-GPU shutdown failed: {:?}", shutdown_error);
                                                        }
                                                    }
                                                }
                                                let active_dimensions = match drivers::virtio_modern::set_scanout_region(800, 600) {
                                                    Ok(()) => {
                                                        kok!("VirtIO-GPU scanout region accepted: 800x600");
                                                        match drivers::virtio_modern::fill_rect(
                                                            700, 500, 50, 50, 0xff20_d0a0,
                                                        ) {
                                                            Ok(()) => kok!("VirtIO-GPU resized framebuffer draw passed at 700,500 (50x50)"),
                                                            Err(error) => kwarn!("VirtIO-GPU resized framebuffer draw failed: {:?}", error),
                                                        }
                                                        (800, 600)
                                                    }
                                                    Err(error) => {
                                                        kwarn!("VirtIO-GPU mode switch to 800x600 rejected: {:?}", error);
                                                        (width, height)
                                                    }
                                                };
                                                match drivers::virtio_modern::active_scanouts() {
                                                    Ok(scanouts) => {
                                                        if let Some(display) = scanouts.scanouts.iter().flatten().find(|scanout| scanout.scanout == 0) {
                                                            kok!("VirtIO-GPU display query ({} active scanout(s); display 0: {}x{}, source region: {}x{})", scanouts.count, display.width, display.height, active_dimensions.0, active_dimensions.1);
                                                        } else {
                                                            kwarn!("VirtIO-GPU display 0 is not reported among {} active scanout(s)", scanouts.count);
                                                        }
                                                    }
                                                    Err(error) => kwarn!("VirtIO-GPU mode query failed: {:?}", error),
                                                }
                                            }
                                            (Some((width, height)), false) => kok!(
                                                "VirtIO-GPU display {}x{} discovered; scanout skipped; VERSION_1 {:#018x}; reset passed",
                                                width, height, info.accepted_features
                                            ),
                                            (None, _) => kok!(
                                                "VirtIO-GPU reports no active scanout; VERSION_1 {:#018x}; transport reset passed",
                                                info.accepted_features
                                            ),
                                        }
                                    }
                                    Err(error) => kwarn!(
                                        "VirtIO-GPU control probe failed for {:04x}:{:04x}: {:?}",
                                        device.vendor_id,
                                        device.device_id,
                                        error
                                    ),
                                }
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        malformed_virtio_capabilities =
                            malformed_virtio_capabilities.saturating_add(1);
                        kwarn!(
                            "VirtIO modern PCI capability rejected for {:04x}:{:04x}: {:?}",
                            device.vendor_id,
                            device.device_id,
                            error
                        );
                    }
                }
                for bar_index in 0..6 {
                    if device.bar(bar_index).is_some() {
                        decoded_bars += 1;
                    }
                }
            }
        }
        if malformed_capability_lists == 0 {
            kok!(
                "PCI capabilities ({} conventional entries; malformed lists: 0)",
                pci_capabilities
            );
        } else {
            kwarn!(
                "PCI capability scan rejected {} malformed list(s); retained {} valid entries",
                malformed_capability_lists,
                pci_capabilities
            );
        }
        if malformed_virtio_capabilities == 0 {
            kok!(
                "VirtIO modern PCI regions ({} device(s), {} MMIO region(s), {} PCI-config access path(s), {} common mappings, {} feature handshakes, {} control queues initialized)",
                modern_virtio_devices,
                modern_virtio_regions,
                modern_virtio_pci_config_accesses,
                modern_virtio_common_mappings,
                modern_virtio_feature_handshakes,
                modern_virtio_queues_configured
            );
        } else {
            kwarn!(
                "VirtIO modern PCI discovery rejected {} malformed device(s)",
                malformed_virtio_capabilities
            );
        }
        if decoded_bars == 0 {
            kwarn!("PCI inventory contains no implemented BARs");
        } else {
            kok!("PCI BAR decode ({} implemented resource(s))", decoded_bars);
        }
        if let Some(display) = first_display_controller {
            kok!(
                "PCI display inventory ({} controller(s), first {:04x}:{:04x} class {:02x}/{:02x}; GOP console only)",
                display_controllers,
                display.vendor_id,
                display.device_id,
                display.class_code,
                display.subclass
            );
        } else {
            kwarn!("PCI display controller not found; firmware framebuffer may still be available");
        }
        if let Some(offset) = phys_offset {
            match drivers::virtio_rng::init_all(offset) {
                Ok(instance_count) => {
                    let mut all_instances_passed = true;
                    for instance in 0..instance_count {
                        let mut sample = [0u8; 16];
                        if let Err(error) = drivers::virtio_rng::fill_bytes(
                            drivers::virtio_rng::VirtioRngId(instance),
                            &mut sample,
                        ) {
                            all_instances_passed = false;
                            kwarn!("VirtIO RNG instance {} read failed: {:?}", instance, error);
                        }
                        sample.fill(0);
                    }
                    if all_instances_passed {
                        kok!("VirtIO RNG (legacy PCI, 64-byte probe + 16-byte read)");
                        kok!(
                            "VirtIO RNG instances ({} isolated DMA queues)",
                            instance_count
                        );
                    }
                }
                Err(error) => kwarn!("VirtIO RNG unavailable: {:?}", error),
            }
        } else {
            kwarn!("VirtIO RNG unavailable: physical memory map is missing");
        }
        if let Some(offset) = phys_offset {
            match drivers::virtio_net::init_all(offset) {
                Ok(instance_count) => {
                    if let Some(mac) =
                        drivers::virtio_net::mac_address_for(drivers::virtio_net::VirtioNetId(0))
                    {
                        network_protocol_smoke(mac);
                        if instance_count > 1 {
                            network_secondary_instance_smoke();
                        }
                    } else {
                        kwarn!("VirtIO net primary instance has no MAC address");
                    }
                }
                Err(error) => kwarn!("VirtIO net unavailable: {:?}", error),
            }
        } else {
            kwarn!("VirtIO net unavailable: physical memory map is missing");
        }
        if let Some(offset) = phys_offset {
            let init_result = drivers::virtio_block::init_all(offset).and_then(|count| {
                drivers::virtio_block::capacity(drivers::virtio_block::VirtioBlockId(0))
                    .map(|sectors| (count, sectors))
            });
            match init_result {
                Ok((instance_count, sectors)) if sectors >= 16 => {
                    let mut first = [0u8; 4096];
                    let mut second = [0u8; 4096];
                    let read_result = drivers::virtio_block::read_sectors(0, &mut first)
                        .and_then(|()| drivers::virtio_block::read_sectors(8, &mut second));
                    match read_result {
                        Ok(()) => {
                            let mut all_instances_verified = true;
                            for instance in 1..instance_count {
                                let mut mbr = [0u8; 512];
                                let read = drivers::virtio_block::read_sectors_from(
                                    drivers::virtio_block::VirtioBlockId(instance),
                                    0,
                                    &mut mbr,
                                );
                                if read.is_err()
                                    || mbr[446 + 4] != 0x06
                                    || mbr[510..512] != [0x55, 0xaa]
                                {
                                    all_instances_verified = false;
                                }
                                mbr.fill(0);
                            }
                            let matches_fixture = first[446 + 4] == 0x06
                                && first[446 + 8..446 + 12] == 2048u32.to_le_bytes()
                                && first[446 + 12..446 + 16] == 8192u32.to_le_bytes()
                                && first[510..512] == [0x55, 0xaa]
                                && first[512..].iter().all(|byte| *byte == 0)
                                && second.iter().all(|byte| *byte == 0);
                            if matches_fixture && all_instances_verified {
                                kok!(
                                    "VirtIO block (read-only MBR window verified / {} sectors)",
                                    sectors
                                );
                                kok!(
                                    "VirtIO block instances ({} isolated DMA queues)",
                                    instance_count
                                );
                                match fs::fat16::Fat16::mount(sectors) {
                                    Ok(volume) => {
                                        let mut contents = [0u8; 700];
                                        let greeting = b"FLX FAT16 says hello from QEMU.\n";
                                        match volume.read_root_file(b"HELLO   TXT", &mut contents) {
                                            Ok(length)
                                                if length == contents.len()
                                                    && &contents[..greeting.len()] == greeting
                                                    && contents[greeting.len()..]
                                                        .iter()
                                                        .enumerate()
                                                        .all(|(index, byte)| {
                                                            *byte == b'A' + (index % 26) as u8
                                                        }) =>
                                            {
                                                kok!("FAT16 read-only (HELLO.TXT, {} bytes across two clusters)", length);
                                            }
                                            Ok(_) => kwarn!(
                                                "FAT16 file contents did not match the test image"
                                            ),
                                            Err(error) => {
                                                kwarn!("FAT16 root file read failed: {:?}", error)
                                            }
                                        }
                                        contents.fill(0);
                                    }
                                    Err(error) => kwarn!("FAT16 mount failed: {:?}", error),
                                }
                            } else {
                                kwarn!("VirtIO block read completed with unexpected data");
                            }
                        }
                        Err(error) => kwarn!("VirtIO block multi-sector read failed: {:?}", error),
                    }
                    first.fill(0);
                    second.fill(0);
                }
                Ok((_, sectors)) => {
                    kwarn!("VirtIO block test disk is too small ({} sectors)", sectors)
                }
                Err(error) => kwarn!("VirtIO block unavailable: {:?}", error),
            }
        } else {
            kwarn!("VirtIO block unavailable: physical memory map is missing");
        }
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
    let local_apic_ready = match drivers::local_apic::init_x2apic() {
        Ok(()) => {
            kok!("Local APIC (x2APIC MSR interface enabled; legacy IRQs use PIC fallback until routed)");
            true
        }
        Err(error) => {
            kwarn!("Local APIC x2APIC unavailable: {:?}; retaining PIC", error);
            false
        }
    };
    drivers::pit::init();
    drivers::keyboard::init();
    let mouse_ready = match drivers::ps2_mouse::init() {
        Ok(()) => {
            kok!("PS/2 mouse (IRQ12, bounded packet queue ready)");
            true
        }
        Err(error) => {
            kwarn!("PS/2 mouse unavailable: {:?}", error);
            false
        }
    };
    arch::enable_local_interrupts();

    if local_apic_ready {
        match drivers::local_apic::trigger_self_ipi() {
            Ok(()) => {
                let mut spins = 0usize;
                while drivers::local_apic::self_ipi_count() == 0 && spins < 1_000_000 {
                    core::hint::spin_loop();
                    spins += 1;
                }
                if drivers::local_apic::self_ipi_count() == 1 {
                    kok!("Local APIC self-IPI dispatch and EOI validated");
                } else {
                    kwarn!("Local APIC self-IPI timed out; PIC remains active");
                }
            }
            Err(error) => kwarn!("Local APIC self-IPI skipped: {:?}", error),
        }
    }

    // Bounded wait: prove the timer IRQ fires without risking a hang if it does not.
    let tsc_calibration_start = arch::x86_64::cpu::read_tsc();
    let pit_calibration_start = drivers::pit::ticks();
    let mut spins: u64 = 0;
    while drivers::pit::ticks() < 10 && spins < 200_000_000 {
        core::hint::spin_loop();
        spins += 1;
    }
    if drivers::pit::ticks() >= 10 {
        #[cfg(not(feature = "userspace-smoke"))]
        if tsc_frequency_hz.is_none() {
            let elapsed_pit_ticks = drivers::pit::ticks().saturating_sub(pit_calibration_start);
            if elapsed_pit_ticks != 0 {
                let elapsed_tsc = arch::x86_64::cpu::read_tsc().wrapping_sub(tsc_calibration_start);
                let calibrated_hz =
                    elapsed_tsc.saturating_mul(drivers::pit::TICK_HZ as u64) / elapsed_pit_ticks;
                if calibrated_hz != 0 {
                    tsc_frequency_hz = Some(calibrated_hz);
                    tsc_frequency_source = "PIT calibration";
                }
            }
        }
        kok!(
            "Timer IRQ (PIT {} Hz, {} ticks, uptime {} ms)",
            drivers::pit::TICK_HZ,
            drivers::pit::ticks(),
            drivers::pit::uptime_ms()
        );
    } else {
        kerror!("Timer IRQ: no ticks received");
    }
    if local_apic_ready {
        match drivers::local_apic::calibrate_and_test_timer() {
            Ok(timer_hz) => kok!(
                "Local APIC timer (calibrated {} Hz, periodic delivery validated; PIT remains active)",
                timer_hz
            ),
            Err(error) => kwarn!("Local APIC timer validation failed: {:?}; PIT remains active", error),
        }
    }
    if local_apic_ready {
        if let (Some(topology), Some(inventory)) =
            (acpi_topology.as_ref(), io_apic_inventory.as_ref())
        {
            match drivers::local_apic::io_apic_destination_id() {
                Ok(destination) => {
                    drivers::pit::register_ioapic_handler();
                    match drivers::io_apic::route_legacy_irq(
                        inventory,
                        topology,
                        0,
                        drivers::io_apic::PIT_TIMER_VECTOR,
                        destination,
                    ) {
                        Ok(gsi) => {
                            drivers::pic::mask(0);
                            match drivers::io_apic::unmask_gsi(inventory, gsi) {
                                Ok(()) => {
                                    let start = drivers::pit::ticks();
                                    let target = start.saturating_add(10);
                                    let mut spins = 0u64;
                                    while drivers::pit::ticks() < target && spins < 500_000_000 {
                                        core::hint::spin_loop();
                                        spins += 1;
                                    }
                                    if drivers::pit::ticks() >= target {
                                        kok!(
                                            "PIT IRQ routed via IO-APIC (GSI {}, vector {:#x}; PIC fallback masked)",
                                            gsi, drivers::io_apic::PIT_TIMER_VECTOR
                                        );
                                    } else {
                                        let _ = drivers::io_apic::mask_gsi(inventory, gsi);
                                        drivers::pic::unmask(0);
                                        kwarn!("IO-APIC PIT route timed out; restored PIC timer fallback");
                                    }
                                }
                                Err(error) => {
                                    drivers::pic::unmask(0);
                                    kwarn!("IO-APIC PIT route could not be enabled: {:?}; PIC restored", error);
                                }
                            }
                        }
                        Err(error) => {
                            kwarn!("IO-APIC PIT route setup failed: {:?}; PIC retained", error)
                        }
                    }
                }
                Err(error) => kwarn!("IO-APIC route skipped: {:?}; PIC retained", error),
            }
        }
    }

    // Route PS/2 IRQs only when their devices initialized. Mask the PIC line before enabling
    // the APIC route to avoid duplicate delivery; restore it if IO-APIC activation fails.
    if local_apic_ready {
        if let (Some(topology), Some(inventory)) =
            (acpi_topology.as_ref(), io_apic_inventory.as_ref())
        {
            if let Ok(destination) = drivers::local_apic::io_apic_destination_id() {
                drivers::keyboard::register_ioapic_handler();
                match drivers::io_apic::route_legacy_irq(
                    inventory,
                    topology,
                    1,
                    drivers::io_apic::PS2_KEYBOARD_VECTOR,
                    destination,
                ) {
                    Ok(gsi) => {
                        drivers::pic::mask(1);
                        if drivers::io_apic::unmask_gsi(inventory, gsi).is_ok() {
                            kok!(
                                "PS/2 keyboard IRQ routed via IO-APIC (GSI {}, vector {:#x})",
                                gsi,
                                drivers::io_apic::PS2_KEYBOARD_VECTOR
                            );
                        } else {
                            let _ = drivers::io_apic::mask_gsi(inventory, gsi);
                            drivers::pic::unmask(1);
                            kwarn!("Keyboard IO-APIC route could not be enabled; PIC restored");
                        }
                    }
                    Err(error) => kwarn!(
                        "Keyboard IO-APIC route setup failed: {:?}; PIC retained",
                        error
                    ),
                }

                if mouse_ready {
                    drivers::ps2_mouse::register_ioapic_handler();
                    match drivers::io_apic::route_legacy_irq(
                        inventory,
                        topology,
                        12,
                        drivers::io_apic::PS2_MOUSE_VECTOR,
                        destination,
                    ) {
                        Ok(gsi) => {
                            drivers::pic::mask(12);
                            if drivers::io_apic::unmask_gsi(inventory, gsi).is_ok() {
                                kok!(
                                    "PS/2 mouse IRQ routed via IO-APIC (GSI {}, vector {:#x})",
                                    gsi,
                                    drivers::io_apic::PS2_MOUSE_VECTOR
                                );
                            } else {
                                let _ = drivers::io_apic::mask_gsi(inventory, gsi);
                                drivers::pic::unmask(12);
                                kwarn!("Mouse IO-APIC route could not be enabled; PIC restored");
                            }
                        }
                        Err(error) => kwarn!(
                            "Mouse IO-APIC route setup failed: {:?}; PIC retained",
                            error
                        ),
                    }
                }
            }
        }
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
        let boot_to_idle_tsc = arch::x86_64::cpu::read_tsc().wrapping_sub(boot_start_tsc);
        let boot_to_idle_us = tsc_frequency_hz.and_then(|frequency| {
            arch::x86_64::cpu::tsc_ticks_to_micros(boot_to_idle_tsc, frequency)
        });
        if let Some(stats) = mm::frame::stats() {
            let free_mib = (stats.free_frames as u64 * mm::frame::FRAME_SIZE) / (1024 * 1024);
            if let Some(boot_to_idle_us) = boot_to_idle_us {
                crate::serial_println!(
                "[PERF] boot-to-idle: {} us ({} TSC ticks @ {} Hz, {}); free memory {} MiB ({} / {} frames)",
                boot_to_idle_us, boot_to_idle_tsc, tsc_frequency_hz.unwrap_or(0),
                tsc_frequency_source, free_mib, stats.free_frames, stats.total_frames
            );
            } else {
                crate::serial_println!(
                "[PERF] boot-to-idle: {} TSC ticks (frequency unavailable); free memory {} MiB ({} / {} frames)",
                boot_to_idle_tsc, free_mib, stats.free_frames, stats.total_frames
            );
            }
        } else {
            crate::serial_println!(
                "[PERF] boot-to-idle: {} TSC ticks; frame stats unavailable",
                boot_to_idle_tsc
            );
        }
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

#[cfg(target_arch = "x86_64")]
fn network_protocol_smoke(mac: [u8; 6]) {
    const LOCAL_IP: [u8; 4] = [10, 0, 2, 15];
    const PEER_IP: [u8; 4] = [10, 0, 2, 2];
    const POLL_LIMIT: usize = 2_000_000;
    if let Err(error) = net::interface::init(
        mac,
        net::stack::Ipv4Config {
            address: LOCAL_IP,
            netmask: [255, 255, 255, 0],
            gateway: PEER_IP,
        },
    ) {
        kwarn!("IPv4 interface initialization failed: {:?}", error);
        return;
    }
    if net::interface::send_udp(PEER_IP, 9000, 9001, b"flx-smoke-udp-ping-01")
        != Err(net::interface::InterfaceError::NeighborPending(PEER_IP))
    {
        kwarn!("Initial UDP send did not start ARP resolution");
        return;
    }

    let mut resolved = false;
    for _ in 0..POLL_LIMIT {
        match net::interface::poll() {
            Ok(net::interface::PollOutcome::Idle | net::interface::PollOutcome::Ignored) => {
                match net::interface::neighbor_mac(PEER_IP) {
                    Ok(Some(_)) => {
                        resolved = true;
                        break;
                    }
                    Ok(None) => core::hint::spin_loop(),
                    Err(error) => {
                        kwarn!("ARP neighbor lookup failed: {:?}", error);
                        break;
                    }
                }
            }
            Ok(
                net::interface::PollOutcome::ArpReplied
                | net::interface::PollOutcome::UdpQueued
                | net::interface::PollOutcome::UdpDropped,
            ) => {}
            Err(error) => {
                kwarn!("Network interface poll failed during ARP: {:?}", error);
                break;
            }
        }
    }
    if !resolved {
        match net::interface::stats() {
            Ok(stats) => kwarn!(
                "ARP resolution failed (TX frames {}, RX frames {})",
                stats.tx_frames,
                stats.rx_frames
            ),
            Err(error) => kwarn!(
                "ARP resolution failed; network stats unavailable: {:?}",
                error
            ),
        }
        return;
    }
    let Some(peer_mac) = net::interface::neighbor_mac(PEER_IP).ok().flatten() else {
        kwarn!("ARP peer address disappeared from the neighbor cache");
        return;
    };
    kok!(
        "ARP (peer resolved: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x})",
        peer_mac[0],
        peer_mac[1],
        peer_mac[2],
        peer_mac[3],
        peer_mac[4],
        peer_mac[5]
    );
    let Some(tx_completed_before_probe) = drivers::virtio_net::completed_transmit_frames() else {
        kwarn!("VirtIO TX completion counter unavailable");
        return;
    };

    let request = b"flx-smoke-udp-ping-01";
    for _ in 0..2 {
        if let Err(error) = net::interface::send_udp(PEER_IP, 9000, 9001, request) {
            kwarn!("VirtIO UDP send failed: {:?}", error);
            return;
        }
    }
    // QEMU's local TFTP service provides a deterministic UDP response for RX.
    const TFTP_RRQ: &[u8] = b"\x00\x01flx-probe.bin\x00octet\x00";
    if let Err(error) = net::interface::send_udp(PEER_IP, 9000, 69, TFTP_RRQ) {
        kwarn!("VirtIO TFTP request send failed: {:?}", error);
        return;
    }
    const TFTP_DATA: &[u8] = b"\x00\x03\x00\x01flx-qemu-rx-probe-v1";

    let mut rx_verified = false;
    let mut received = [0u8; 512];
    for _ in 0..POLL_LIMIT {
        match net::interface::poll() {
            Ok(net::interface::PollOutcome::Idle | net::interface::PollOutcome::Ignored) => {
                core::hint::spin_loop();
            }
            Ok(net::interface::PollOutcome::UdpQueued) => {
                match net::interface::receive_udp(&mut received) {
                    Ok(Some(datagram)) => {
                        rx_verified = datagram.source_ip == PEER_IP
                            && datagram.destination_port == 9000
                            && &received[..datagram.payload_length] == TFTP_DATA;
                    }
                    Ok(None) => {}
                    Err(error) => kwarn!("UDP queue read failed: {:?}", error),
                }
                if rx_verified {
                    break;
                }
            }
            Ok(
                net::interface::PollOutcome::ArpReplied | net::interface::PollOutcome::UdpDropped,
            ) => {}
            Err(error) => {
                kwarn!("Network interface poll failed during UDP: {:?}", error);
                break;
            }
        }
    }
    if rx_verified {
        let tx_completed =
            drivers::virtio_net::completed_transmit_frames().unwrap_or(tx_completed_before_probe);
        if tx_completed >= tx_completed_before_probe.saturating_add(3) {
            kok!(
                "VirtIO net (legacy PCI, TX 2 frames completed, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x})",
                mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
            );
            kok!("VirtIO net (IPv4 UDP request/reply validated)");
        } else {
            kwarn!(
                "VirtIO TX completion count incomplete (before {}, after {})",
                tx_completed_before_probe,
                tx_completed
            );
        }
    } else {
        match net::interface::stats() {
            Ok(stats) => kwarn!(
                "VirtIO UDP reply missing/mismatched (RX {}, UDP {}, dropped {})",
                stats.rx_frames,
                stats.udp_received,
                stats.udp_dropped
            ),
            Err(error) => kwarn!("VirtIO UDP stats unavailable: {:?}", error),
        }
    }
    received.fill(0);
}

#[cfg(target_arch = "x86_64")]
fn network_secondary_instance_smoke() {
    use drivers::virtio_net::VirtioNetId;
    use net::interface::{self, InterfaceId, PollOutcome};
    use net::stack::Ipv4Config;

    const INSTANCE: VirtioNetId = VirtioNetId(1);
    const IFACE: InterfaceId = InterfaceId(1);
    const LOCAL_IP: [u8; 4] = [10, 0, 3, 15];
    const PEER_IP: [u8; 4] = [10, 0, 3, 2];
    const POLL_LIMIT: usize = 2_000_000;
    const TFTP_RRQ: &[u8] = b"\x00\x01flx-probe.bin\x00octet\x00";
    const TFTP_DATA: &[u8] = b"\x00\x03\x00\x01flx-qemu-rx-probe-v1";

    let Some(mac) = drivers::virtio_net::mac_address_for(INSTANCE) else {
        kwarn!("Second VirtIO net instance has no MAC address");
        return;
    };
    if let Err(error) = interface::init_for(
        IFACE,
        mac,
        Ipv4Config {
            address: LOCAL_IP,
            netmask: [255, 255, 255, 0],
            gateway: PEER_IP,
        },
    ) {
        kwarn!("Second IPv4 interface initialization failed: {:?}", error);
        return;
    }
    let Some(before) = drivers::virtio_net::completed_transmit_frames_for(INSTANCE) else {
        kwarn!("Second VirtIO net completion counter unavailable");
        return;
    };
    if interface::send_udp_on(IFACE, PEER_IP, 9000, 69, TFTP_RRQ)
        != Err(interface::InterfaceError::NeighborPending(PEER_IP))
    {
        kwarn!("Second IPv4 interface did not start ARP resolution");
        return;
    }
    let mut resolved = false;
    for _ in 0..POLL_LIMIT {
        match interface::poll_for(IFACE) {
            Ok(PollOutcome::Idle | PollOutcome::Ignored) => {
                if interface::neighbor_mac_for(IFACE, PEER_IP)
                    .ok()
                    .flatten()
                    .is_some()
                {
                    resolved = true;
                    break;
                }
            }
            Ok(_) => {}
            Err(error) => {
                kwarn!("Second IPv4 interface ARP poll failed: {:?}", error);
                return;
            }
        }
        core::hint::spin_loop();
    }
    if !resolved {
        kwarn!("Second IPv4 interface ARP resolution timed out");
        return;
    }
    if let Err(error) = interface::send_udp_on(IFACE, PEER_IP, 9000, 69, TFTP_RRQ) {
        kwarn!("Second IPv4 interface TFTP request failed: {:?}", error);
        return;
    }
    let mut response = [0u8; 512];
    for _ in 0..POLL_LIMIT {
        match interface::poll_for(IFACE) {
            Ok(PollOutcome::UdpQueued) => {
                if let Ok(Some(datagram)) = interface::receive_udp_from(IFACE, &mut response) {
                    if datagram.source_ip == PEER_IP
                        && datagram.destination_port == 9000
                        && &response[..datagram.payload_length] == TFTP_DATA
                        && drivers::virtio_net::completed_transmit_frames_for(INSTANCE)
                            .is_some_and(|count| count >= before.saturating_add(2))
                    {
                        kok!("VirtIO net instances (2 isolated IPv4/UDP stacks validated)");
                        return;
                    }
                }
            }
            Ok(PollOutcome::Idle | PollOutcome::Ignored) => {}
            Ok(_) => {}
            Err(error) => {
                kwarn!("Second IPv4 interface UDP poll failed: {:?}", error);
                return;
            }
        }
        core::hint::spin_loop();
    }
    kwarn!("Second IPv4 interface UDP response or TX completion timed out");
    response.fill(0);
}
