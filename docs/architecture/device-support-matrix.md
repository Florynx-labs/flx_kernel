# FLX Kernel hardware targets

This matrix separates the long-term product goal from hardware that boots today. A device is
supported only after the full kernel boots on it and its required drivers pass runtime tests.
Building for an instruction-set target or booting a separate firmware demo does not count.

## Product profiles

| Profile | Intended hardware | Required platform work | Device drivers after platform bring-up | Current status |
|---|---|---|---|---|
| Desktop PC | x86_64 UEFI workstations | ACPI tables, local APIC, SMP, stable timer and interrupt routing | UEFI GOP software console; VirtIO-GPU 2D API; planned USB host/input, NVMe or AHCI, Ethernet, audio | QEMU validates VERSION_1, a 64-entry control queue, a 1280×800 2D backing, active scanout discovery, bounded `fill_rect`, and `set_scanout_region` to 800×600 followed by a draw near the lower-right corner. `GET_DISPLAY_INFO` still reports the screen scanout extent. `shutdown_gpu` resets before bus-master revocation and mapping release. Direct Intel/AMD/NVIDIA drivers, multiple surfaces and physical-PC validation remain outstanding |
| Server | x86_64 UEFI servers and VMs | SMP, APIC, ACPI, NUMA discovery, IOMMU and recoverable PCI resource ownership | NVMe, high-speed Ethernet, VirtIO, watchdog and storage monitoring | Not production-ready; no SMP, NUMA, MSI-X or IOMMU support |
| Mobile / embedded | PINE64 PinePhone (A64) and PinePhone Pro (RK3399S) for initial board bring-up; research candidates cover TECNO, Samsung, OPPO, Xiaomi/Redmi and itel. Apple iPhone is research-only and excluded from support. | Device Tree handoff, EL1 entry, GICv2, Generic Timer, MMU, storage and power sequencing; each distinct SoC/board needs its own profile | display/touch, eMMC/microSD, USB, Wi-Fi/Bluetooth, modem, audio, battery/thermal and GPU | One allocation-free matcher now accepts PCI and Device Tree identities; no Android board or phone-specific driver is implemented. QEMU `virt` validates only generic AArch64 UEFI/GIC/timer. See the [mobile candidate queue](../hardware/mobile-reference-targets.md) for models and variant caveats. |
| Automotive compute | Specific AArch64 boards first; other SoCs only after porting | Deterministic timer/interrupt behavior, watchdog, reset and power-state handling, board support and device description | CAN controller, Ethernet, GPIO, SPI, I2C, storage and vehicle-specific interfaces | Not targeted by an integrated board yet; no functional-safety or hard-real-time claim |
| RISC-V systems | QEMU `virt` before physical boards | OpenSBI handoff, trap dispatcher, PLIC, Sv39 and SMP boot protocol | VirtIO, console, block and network, followed by board-specific devices | Standalone S-mode/SBI TIME smoke passes on QEMU `virt`; no PLIC, Sv39 or full-kernel boot |

## Implementation order

1. **Keep the x86_64 driver baseline reliable.** VirtIO RNG, block and network drivers each
   support up to four instances with separate DMA arenas; two devices of every type are tested in
   QEMU. IPv4/UDP state is independently bounded for each interface.
2. **Active PC track — x86_64 platform foundations.** PCI inventory now reads a bounded,
   validated conventional capability chain without enabling any device feature; this is the
   prerequisite layer for MSI/MSI-X and modern VirtIO PCI transport. ACPI MADT discovery, uncached IO-APIC
   register probe, x2APIC self-IPI/EOI, PIT-calibrated local timer, and PIT IRQ routing through
   IO-APIC are validated under QEMU. PS/2 routes use dedicated vectors and EOI handlers; QEMU
   `sendkey` echoed a key over serial, and mouse movement raised IO-APIC IRQ12 repeatedly. Next:
   test the same drivers on physical desktop hardware, then MSI/MSI-X and SMP.
   Do not promise desktop/server support beyond
   tested configurations.
3. **Parallel mobile preparation — AArch64.** The reference phones are the PinePhone A64 and
   PinePhone Pro RK3399S; additional OEM candidates are listed as research targets, not support
   claims. A bounded FDT parser, PCI/Device Tree driver matcher, bounded resource validator and
   claim ledger, plus explicit bind/probe/active/failure lifecycle exist as common primitives.
   They are not yet wired into device attachment. Integrate the real kernel entry, memory handoff,
   GIC, timer and page tables, then implement separate board-level console, storage, display/touch,
   power and radio drivers. QEMU `virt` remains a generic architecture test, not phone emulation.
4. **Parallel automotive preparation — named AArch64 board.** Draft a board profile and interface
   requirements for watchdog, CAN, GPIO, SPI and I2C alongside mobile platform work. Driver
   implementation and validation wait for a concrete SoC/board and its manuals; no automotive or
   safety support is implied yet.
5. **Add high-value PC storage and I/O drivers.** Keep UEFI GOP as the first generic display
   path. PCI capability chains and modern VirtIO-GPU MMIO regions are now discovered in QEMU;
   queue notification addresses are computed with bounds and alignment checks, and common-config
   register offsets plus requested/offered feature selection are validated in host tests. QEMU now
   maps BAR windows with cache-disabled pages, negotiates VERSION_1, sets up the bounded control
   queue, creates a 2D resource with segmented framebuffer backing, validates scanout/transfer/flush,
   and exercises a persistent bounded rectangle API plus `set_scanout_region` within the fixed 1280×800
   resource. Next add multi-surface management and harden DMA ownership, then select a documented Intel or AMD generation for native
   modesetting. Prioritize
   NVMe, USB host controllers and modern Ethernet alongside graphics; keep DMA and interrupt
   ownership explicit per device.
6. **Measure every profile.** Record boot time, idle CPU, memory footprint, interrupt/context
   latency and storage/network throughput with fixed hardware or emulator configurations. Compare
   changes against baselines before claiming performance gains.

## Performance bar

“Fast” and “frugal” are goals, not current measurements. QEMU is useful for repeatable functional
tests and relative comparisons, but it cannot establish battery life, power use, or performance on
physical servers and phones. Publish compiler/toolchain, CPU model, firmware, memory, emulator or
board, workload, sample count, and latency percentiles with each benchmark.

The kernel is not yet a phone OS or an automotive safety kernel. Those profiles require full boot
paths, device-specific drivers, power management, recovery behavior, and separate validation.
