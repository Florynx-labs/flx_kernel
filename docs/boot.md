# FLX Kernel — Boot subsystem

## x86_64

The display console uses the linear framebuffer handed over by the UEFI bootloader (normally
provided by GOP). FLX writes pixels in software and does not change video modes or submit GPU
commands. Pixel addressing checks the firmware-provided stride, bytes-per-pixel and buffer length;
unsupported narrow pixel formats are skipped safely instead of writing past a pixel boundary.
This generic console can provide basic output across GPUs that expose a usable UEFI framebuffer,
but it is not evidence of a native graphics driver.

ACPI discovery validates the bootloader-provided RSDP and root-table checksums and bounds,
then inventories enabled xAPIC/x2APIC CPU IDs, I/O APICs, and legacy IRQ overrides from the
MADT. This discovery path is read-only; PIC fallback remains available as APIC routes are set up.

The local x2APIC stage checks CPUID capability, enables the architectural APIC MSRs, installs a
spurious vector, and validates one self-IPI plus EOI. CI uses QEMU `qemu64,+x2apic` for this path,
while the default QEMU CPU has been observed to take the PIC fallback. The local timer is
calibrated from PIT ticks, tested for periodic delivery, then stopped; PIT remains the active
scheduler clock. PIT, keyboard, and mouse now have dedicated IO-APIC routes on x2APIC.
The IO-APIC probe maps each MADT register page in a dedicated kernel virtual window with
write-through/cache-disable page attributes, then reads the ID and version/redirection count.
On x2APIC-capable CPUs, PIT IRQ0 is programmed masked through the MADT override (GSI 2 in QEMU),
read back, enabled, and only then masked at the PIC. Its handler sends local APIC EOI and enters
the same scheduler preemption path. If delivery times out, the route is masked and PIC IRQ0 is
restored. PS/2 routes are enabled after device setup and handler registration; each masks its PIC
line first and restores it if route activation fails. QEMU monitor injection delivered a keyboard
key to the serial echo and generated repeated IRQ12 deliveries after mouse movement; the default
CPU profile remains on the PIC fallback.

The release boot emits a TSC-based entry-to-idle duration in microseconds when CPUID reports a
usable TSC frequency, or estimates the frequency over the initial PIT tick interval otherwise.
It also reports allocator free frames. Idle uses `HLT`; host-side QEMU CPU and RSS sampling is not
part of this guest measurement.

The production kernel boot path currently uses the `bootloader_api` UEFI loader on x86_64. CI boots it under QEMU/OVMF and validates the serial log, including memory initialization, PCI function discovery, interrupts, paging, and the Ring 3 userspace smoke test. PCI discovery uses legacy configuration mechanism #1, follows secondary buses advertised by PCI-to-PCI bridges, stores at most 128 functions, and decodes BARs read-only. A static driver registry matches legacy VirtIO RNG, block and network PCI IDs and can copy all matches into caller-provided bounded storage while returning the total count. VirtIO RNG, block and network drivers each attach up to four instances with per-device queue state and dedicated static DMA arenas; partial attach rolls back previously enabled devices. The IPv4/UDP layer also has bounded per-interface state for four NICs. Drivers validate static contiguous DMA areas below 4 GiB before enabling bus mastering on the bound device. The x86_64 input baseline also initializes a PS/2 mouse on IRQ12: controller waits and ACK/RESEND retries are bounded, packet parsing rejects unsynchronized/overflowed packets, and decoded relative-motion/button events enter a fixed-capacity queue with a dropped-event counter. VirtIO RNG, block and net share wrapping used-ring index validation; malformed completions and queue timeouts reset the device before bus mastering is disabled. The block driver reads up to eight sectors per request; QEMU boots two read-only disks and verifies a sector from each. A minimal read-only FAT16 reader mounts a primary MBR partition and validates a 700-byte root 8.3 file spanning two clusters. VirtIO net posts eight bounded receive buffers and enqueues TX frames in a fixed eight-buffer pool; `poll` reclaims completions while receiving Ethernet frames. Each IPv4 interface owns separate ARP state, UDP queue and statistics, chooses an on-link peer or gateway, and queues local UDP datagrams. Host tests validate interface-state isolation. With QEMU user networking, two independent subnets both validate gateway ARP and receive a deterministic TFTP fixture; the first NIC additionally validates two TX completions. Dynamic address configuration, DHCP, sockets, GPT, extended partitions, IOMMU isolation, general BAR sizing/assignment, and MSI support are not implemented.

## AArch64 first-stage bring-up

A separate `flx-aarch64-uefi-smoke` image is built for `aarch64-unknown-uefi` and installed at the standard removable-media path `EFI/BOOT/BOOTAA64.EFI`. The first-stage image initializes the QEMU virt PL011 UART at `0x09000000`, emits exactly one `FLX AARCH64 UEFI BOOT: PASS` marker, and waits.

CI runs this image with AArch64 UEFI firmware under `qemu-system-aarch64 -machine virt`. This proves that an AArch64 UEFI application can be built, discovered, loaded, and executed by QEMU firmware. The image also compiles the production AArch64 CPU HAL, installs its 2 KiB-aligned EL1 vector table, triggers a controlled `BRK #0xF00` exception, and allocates/releases a hardware ASID through the production MMU code. When UEFI publishes an FDT configuration-table entry, the smoke parses the GICv3 ranges and uses them for timer setup; the current QEMU UEFI image does not publish that entry, so CI explicitly falls back to the documented QEMU virt GIC profile. The synchronous handler saves/restores all general-purpose registers, records ESR_EL1/ELR_EL1/FAR_EL1, advances ELR_EL1 by one instruction only for the expected BRK, and returns with `eret`. IRQ, FIQ, and SError have distinct vector entries. The GICv3 backend wakes the boot CPU redistributor, enables the Group 1 EL1 physical timer PPI (INTID 30), configures the ICC system-register interface, and acknowledges/EOIs interrupts. The Generic Timer programs periodic `CNTP_TVAL_EL0` ticks from `CNTFRQ_EL0`; IRQ delivery remains masked until the vector table and GIC are ready, then the IRQ handler preserves/restores x0–x30 and rearms the timer. FIQ and SError remain fail-stop during this first stage. This is **not yet the full FLX kernel port**: the existing x86_64 `bootloader_api` entry point, memory initialization, timer/GIC, and scheduler are not wired into this image. Do not describe AArch64 as feature-complete or generally bootable until those stages are integrated and tested.

## RISC-V QEMU `virt` smoke

`flx-riscv64-qemu-smoke` is a standalone ELF entered by OpenSBI in S-mode. It installs a private
boot stack, parses the actual hart/DTB handoff, and validates the root DTB memory ranges as a
description. Those ranges are not allocator input until firmware and kernel reservations have
been subtracted. The smoke probes SBI Base extension support for TIME through the shared
architecture backend and programs a one-shot timer before idling with interrupts masked. Run it
with `bash tools/ci/check_riscv64_qemu.sh 20`. This validates the QEMU/OpenSBI handoff and SBI
call path only: no full-kernel entry, trap dispatcher, timer IRQ delivery, PLIC, Sv39 or scheduler
is included.

## Validation levels

- **Cross-compilation:** Rust emits the AArch64 UEFI PE/COFF image.
- **Firmware boot:** QEMU UEFI loads the image from `EFI/BOOT/BOOTAA64.EFI`.
- **Runtime marker:** PL011 serial output confirms entry into the AArch64 image.
- **Full kernel boot:** remains a later milestone requiring memory, exception, interrupt, and kernel subsystem initialization.
