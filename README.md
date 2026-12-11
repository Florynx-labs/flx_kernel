<p align="center">
  <img src="https://raw.githubusercontent.com/Florynx-labs/flx_kernel/main/asset/flx-kernel.png" alt="FLX Kernel — Florynx Labs" width="100%"/>
</p>

<p align="center">
  <strong>FLX Kernel</strong> — Florynx Labs' Rust kernel for FLX OS<br/>
  A Malian project aiming to be portable, resource-conscious, and general-purpose
</p>

<p align="center">
  <a href="https://github.com/Florynx-labs/flx_kernel/actions/workflows/ci.yml"><img src="https://github.com/Florynx-labs/flx_kernel/actions/workflows/ci.yml/badge.svg" alt="CI"/></a>
  <img src="https://img.shields.io/badge/version-v0.3.0-blue?style=flat-square" alt="v0.3.0"/>
  <img src="https://img.shields.io/badge/validated-x86__64%20%2B%20QEMU-lightgrey?style=flat-square" alt="x86_64 validated in QEMU"/>
  <img src="https://img.shields.io/badge/runtime-Rust_no__std-red?style=flat-square" alt="Rust no_std"/>
  <img src="https://img.shields.io/badge/license-Florynx%20custom-orange?style=flat-square" alt="Florynx custom license"/>
</p>

**Florynx Labs aims to build the “Malian Linux”: a general-purpose operating system developed in Mali, written in Rust, and shaped for local and international needs.** FLX Kernel is an original kernel. It is not derived from the Linux kernel and does not promise Linux ABI or software compatibility.

The long-term goal spans modest computers and embedded systems through workstations and servers, then multiple processor architectures. Portability, memory use, and performance are goals to measure. The current prototype has not demonstrated them across a broad hardware range.

## Project status

**Current version: 0.3.0 — x86_64 prototype in active development.** The target milestone is 0.5.0, with explicit exit criteria in the [v0.5 release gates](docs/roadmap/v0.5-release-gates.md). The version will change only after those gates pass. The full kernel boots through UEFI under QEMU/OVMF. Validated paths include interrupts, a physical-frame allocator, bounded heap growth, x86_64 page tables, preemptive kernel tasks, basic FPU context preservation, a Ring 3 ELF smoke test, and initial PCI/VirtIO, FAT16, and minimal UDP networking.

This repository is not yet a complete operating system ready for general users or production:

- **x86_64** is the only architecture with a validated full-kernel boot. The current path uses PIC/PIT or x2APIC/IO-APIC depending on CPU support and successful routing, a 16550 UART, and PS/2 keyboard/mouse input.
- **PC hardware trial:** follow the [x86_64 UEFI hardware trial guide](docs/hardware/pc-uefi-trial.md). The generic GOP framebuffer is a software console; no native Intel, AMD, or NVIDIA GPU driver or physical PC has been validated.
- **PCI and VirtIO:** bounded PCI capability traversal, BAR decoding, modern VirtIO-GPU regions and notifications, and cache-disabled MMIO mappings are implemented. QEMU validates VERSION_1 negotiation, a 64-entry control queue, a segmented 1280×800 backing, persistent `fill_rect`, active scanout discovery, and an 800×600 scanout source region. `GET_DISPLAY_INFO` continues to report the screen extent; this does not change monitor timing. `shutdown_gpu` resets the device before revoking Bus Master and releasing mappings. Multiple surfaces and native Intel/AMD/NVIDIA drivers remain future work.
- **Storage and networking:** up to four independent VirtIO RNG, block, and net instances; read-only MBR/FAT16 access; bounded IPv4/ARP/UDP state; two QEMU network subnets and deterministic TFTP receive smoke. DHCP, sockets, writable filesystems, MSI/MSI-X, and IOMMU isolation remain unimplemented.
- **Ring 3:** a single-task demonstration validates the `write` syscall. A stable syscall ABI, process exit, multi-process loading, and production process reaping are still missing.
- **AArch64:** a standalone UEFI/QEMU smoke validates EL1 exception vectors, hardware ASID allocation/release, and periodic Generic Timer delivery through GICv3. It uses firmware DTB GIC discovery when available; this QEMU UEFI build does not publish a DTB entry, so it reports and uses the explicit QEMU virt profile. The page-table backend contains 4 KiB map/translate/unmap and W^X checks, but is not wired into the full kernel. The x86 entry now uses the common boot handoff and frame allocator; the full-kernel AArch64 target still needs its firmware entry and architecture-specific init split.
- **RISC-V:** a separate OpenSBI S-mode smoke parses the actual DTB memory ranges, probes SBI Base, and programs SBI TIME. DTB ranges remain descriptive and are not allocator input until firmware/kernel reservations are reconciled. This smoke does not install a trap dispatcher or boot the FLX kernel.
- **Resource use:** QEMU reports kernel boot-to-idle time and free memory. Host CPU/RSS and physical-device energy use remain unmeasured.

The release smoke command opens QEMU with a visible window:

```powershell
$env:RUSTC_BOOTSTRAP = '1'
cargo run --package flx-runner -- --release --userspace-smoke
```

The CI smoke runs headless and checks the UEFI, paging, heap, and Ring 3 markers. For cross-architecture smoke procedures and their limits, see the [boot guide](docs/boot.md).

## Architecture and next phases

FLX aims for a **modular monolithic kernel**, with isolated user-space services only after IPC, capabilities, and hardware isolation are ready. See the [architecture overview](docs/architecture.md), [hybrid kernel design](docs/design/hybrid-kernel-architecture.md), and [multi-architecture status](docs/architecture/multiarch-implementation-status.md).

The [hardware support matrix](docs/architecture/device-support-matrix.md) tracks desktop, server, mobile, automotive, and RISC-V targets. Today, only the x86_64 full kernel is validated in QEMU. Phone and automotive support require board-specific ports and drivers.

The [product vision](docs/vision.md), [performance protocol](docs/performance/benchmark-protocol.md), and [v0.5 release gates](docs/roadmap/v0.5-release-gates.md) define the goals and evidence required for progress.

1. **Stabilize the foundations** — complete memory and task lifecycles, harden error paths, and establish testable syscall and user-space contracts.
2. **Measure before optimizing** — publish reproducible latency, throughput, memory, and CPU baselines; keep host and QEMU measurements distinct.
3. **Port the kernel cleanly** — connect the common handoff to a real AArch64 firmware entry and split architecture-specific initialization. Keep RISC-V experimental until a full boot is validated.
4. **Expand drivers** — preserve independent VirtIO DMA state and QEMU coverage; then add drivers for selected PC hardware and AArch64 boards. MSI/MSI-X and IOMMU are prerequisites for a general driver model.
5. **Build FLX OS** — isolated processes, stable ABI, VFS, writable storage, general networking, development tools, and user environment.

“Runs everywhere” means explicit architecture contracts and backends validated on real configurations. “Consumes nothing” means measurable budgets for base memory, per-process memory, idle CPU, load, and energy; no software literally uses zero resources.

## Build and run

### Prerequisites

- Rust stable and the `x86_64-unknown-none` target;
- QEMU `qemu-system-x86_64` and OVMF firmware (the runner downloads firmware when needed);
- `RUSTC_BOOTSTRAP=1` for this repository's `bootloader` build.

```bash
rustup target add x86_64-unknown-none
RUSTC_BOOTSTRAP=1 cargo build --package flx-kernel --target x86_64-unknown-none
RUSTC_BOOTSTRAP=1 cargo run --package flx-runner -- --release
```

`cargo run --package flx-runner -- --release --no-run` builds the UEFI image without opening QEMU. `--userspace-smoke` enables the Ring 3 smoke and `--scheduler-linear` selects the reference linear scheduler.

### Tests and CI checks

```bash
cargo test --package flx-mm-tests
cargo test --package flx-mm-tests --features scheduler-linear
python3 -m unittest discover -s tools/tests -v
RUSTC_BOOTSTRAP=1 tools/ci/check_boot.sh 150
RUSTC_BOOTSTRAP=1 bash tools/ci/check_userspace_smoke.sh 150
```

Rust tests exercise host memory and scheduler models; they do not measure hardware. Python tests protect source contracts and CI expectations. Shell CI scripts target Linux; on Windows, use the Cargo runner to launch QEMU.

## Repository map

- [`kernel/`](kernel/src) — Rust `no_std` kernel; full UEFI boot is x86_64.
- [`tools/runner/`](tools/runner) — UEFI image construction and QEMU launch.
- [`tools/mm-tests/`](tools/mm-tests) and [`tools/tests/`](tools/tests) — host validation.
- [`docs/`](docs) — English project, architecture, hardware, and performance documentation.
- [`docs/fr/`](docs/fr/README.md) — French translations of the project documentation.
- [`benchmarks/results/`](benchmarks/results) — available benchmark samples.

## License and commercial use

New distributions carrying this license are available under the [Florynx custom license](LICENSE). Non-commercial personal, educational, and research use is permitted under its terms. **Commercial use of these new distributions requires a written agreement signed with Florynx Labs**, with one of these annual options: **USD 450,000 per year** or **4.5% of net profit attributable to commercial use of FLX Kernel**. The license defines the calculation basis and agreement terms. Previously published versions and copies distributed under MIT remain subject to the rights granted by their original license; this change does not revoke those rights.

This license restricts commercial use without a paid agreement. The project is source-available, but it is not distributed under an OSI-approved open-source license. Third-party libraries and components remain under their respective licenses.

Copyright © 2026 Florynx Labs.
