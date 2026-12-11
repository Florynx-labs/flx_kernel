# FLX Kernel: hybrid monolithic architecture

**Status:** architecture decision and staged implementation plan  
**Scope:** kernel architecture, not a claim that every listed subsystem exists today.

## 1. Architectural decision

FLX Kernel is a **monolithic kernel with modular internal subsystems and selective user-mode isolation**.

The privileged core owns latency-sensitive and security-critical primitives: CPU/interrupt entry, scheduler, virtual and physical memory, syscall dispatch, core IPC, VFS coordination, and capability enforcement. Subsystems have explicit interfaces and ownership rules. Components that benefit from restartability or fault isolation may later run as user-mode services or drivers, provided the kernel has real IPC, memory isolation, capability checks, and device isolation.

This is not a microkernel rewrite. Nor is it permission to build an unstructured monolith.

## 2. Target layering

```text
User applications
       |
Versioned syscall ABI + handles/capabilities
       |
Optional user-mode services and isolated drivers
       |             shared-memory queues + validated IPC
       +---------------------+
                             |
+------------------------------------------------------+
|                 Privileged kernel core               |
| scheduler | VM | syscall entry | IPC core | VFS core |
| capability checks | timers | interrupt dispatch     |
+------------------------------------------------------+
       | stable internal subsystem interfaces
+------------------------------------------------------+
| Drivers and architecture backends                    |
| x86_64 | AArch64 | RISC-V (experimental/planned)      |
+------------------------------------------------------+
       |
Firmware / hardware
```

## 3. Subsystem boundaries

### 3.1 Architecture HAL

The current CPU facade lives in `kernel/src/arch`. Shared boot code should use its
interrupt-mask, halt, address-space, TLB, and CPU-initialization functions rather than
calling architecture modules directly. CPU exception setup returns a typed error so an
unsupported privilege level or invalid vector-table placement cannot be reported as a
successful initialization.

Architecture-specific instructions, register layouts, exception entry, interrupt controllers, timers, context switching, and address-space activation belong under `kernel/src/arch/<arch>/`.

Common code must call explicit contracts. A capability must not appear available on a target unless that target has a real implementation. Compile-only checks are useful but do not establish boot support.

Current state:
- **Implemented:** x86_64 CPU controls, GDT/TSS, IDT, exception/interrupt dispatch, syscall entry, UEFI boot.
- **Experimental:** AArch64 first-stage UEFI bring-up image validates EL1 exception vectors, a controlled exception, hardware ASID allocation/release, and Generic Timer/GICv3 physical-timer delivery. These are isolated bring-up tests, not a boot of the full FLX kernel.
- **Not implemented:** full AArch64 FLX kernel boot, integration of the existing AArch64 page-table backend with firmware memory handoff, AArch64 scheduler integration, production interrupt/device framework, and RISC-V boot/trap path.

### 3.2 Memory management

The memory subsystem owns physical frame allocation, page-table structures, virtual-range reservations, kernel heap arenas, and user address-space ownership. Page-table mutations must specify ownership, permissions, TLB invalidation, and rollback behavior.

Current state:
- **Implemented foundations:** x86_64 bitmap frame allocator, early heap, and bounded frame-backed growth arenas in the kernel-image PML4 slot shared with Ring 3 roots; empty undersized arenas are reclaimed and their virtual ranges reused when capacity is reached. The Ring 3 smoke checks heap access after switching CR3, and its opt-in saturation test fills all 64 arena slots, frees them, then validates a larger allocation. Four-level 4 KiB map failures restore modified parent permissions and detach newly created tables; user address-space creation/ELF loading rejects every inherited or kernel-reserved PML4 slot. Failed range maps remove their leaf mappings; empty intermediate tables are retained for reuse until address-space destruction. AArch64 has a separate owned 4 KiB TTBR0 tree with W^X leaf attributes, map/translate/unmap, table-page reclamation, hardware ASID allocation and TLB invalidation; it is not initialized by the production boot path.
- **Not implemented:** complete multi-process address-space lifecycle, SMP TLB shootdowns, per-CPU address-space tracking, IOMMU-backed DMA isolation.

### 3.3 Tasks and scheduling

Task/thread objects own saved context, kernel stack, address-space reference, state, and scheduling metadata. Scheduler policy stays architecture-neutral; low-level context save/restore is delegated to the HAL.

Current state:
- **Experimental:** allocation-free 64-task round-robin policy; x86_64 single-core PIT preemption for kernel tasks; FXSAVE/FXRSTOR context preservation; frame-backed 16 KiB task stacks with an unmapped guard page; exited kernel-task reaping and slot/stack reuse; and a separate single-task Ring 3 ELF smoke path. QEMU checks preemption, two distinct MXCSR states, task exit/reaping, and Ring 3 syscall output.
- **Not implemented:** user-process scheduling or teardown, SMP scheduling, CPU affinity, XSAVE/AVX state management, and production-grade wait/blocking primitives.

### 3.4 IPC and capabilities

The kernel IPC core validates endpoint ownership, message sizes, and transferred handles. Capabilities are unforgeable kernel-validated references with explicit rights; raw user pointers are never authority. Shared memory is mapped only after access checks and has an explicit lifetime/teardown contract.

Current state: **not implemented** as a production subsystem. The current syscall smoke test is not a general IPC or capability system.

### 3.5 VFS, storage, and network

Keep VFS namespace and object lifetime policy architecture-neutral. Filesystems and device drivers implement narrow interfaces. Storage and network drivers may move to user mode only after DMA isolation and restartable IPC are real.

Current state: **early implementation**. x86_64 has bounded PCI discovery, a static legacy-device registry, and polling VirtIO RNG/block/network drivers with checked DMA queues. Each driver can bind up to four instances with independent queue state and DMA arenas. The block driver reads up to eight sectors per request. A minimal read-only FAT16 reader supports super-floppy volumes or one primary MBR FAT16 partition and root 8.3 files, including multi-cluster chains. VirtIO net provides bounded Ethernet RX/TX and an allocation-free IPv4 interface with per-NIC ARP cache, UDP queue and statistics, next-hop selection, and local UDP delivery. Host tests pass; QEMU boots two isolated RNG instances, two block disks and two NICs on separate subnets, then validates ARP and TFTP UDP RX through both interfaces. Dynamic address configuration, DHCP, sockets, GPT, extended/logical partitions, IOMMU isolation, subdirectories, long names, VFS, and writable storage are not implemented.

## 4. Concurrency and SMP

Before enabling multiple CPUs:
1. Add per-CPU storage and identify CPUs through the architecture contract.
2. Define interrupt-safe lock rules, lock ordering, and NMI/FIQ restrictions.
3. Add scheduler run queues and CPU affinity.
4. Implement remote TLB shootdown acknowledgements and safe address-space destruction.
5. Measure lock contention and interrupt latency under repeatable workloads.

A local interrupt mask is not an SMP lock. Atomics and locks must provide cross-CPU mutual exclusion, and disabling interrupts only prevents same-CPU interrupt re-entry.

## 5. DMA and device isolation

A driver is not isolated merely because it is placed in user mode. Before untrusted device drivers are supported, FLX needs:
- DMA buffer ownership and pin/unpin lifetimes;
- IOMMU domain setup and teardown where hardware supports it;
- bounded, validated device command interfaces;
- interrupt delivery mediated by the kernel;
- recovery behavior for driver exit or restart.

Until then, drivers requiring unrestricted DMA remain trusted kernel components.

## 6. Performance policy

Do not optimize based on intuition alone. Establish reproducible baselines for:
- frame allocation/free throughput and tail latency;
- address-space activation and TLB invalidation cost;
- lock acquisition latency and contention;
- interrupt-to-handler latency;
- scheduler dispatch latency, including context lookup and FPU-state copy.

Record CPU model, QEMU version/configuration, memory size, compiler/toolchain, iteration count, and percentile statistics. The initial scheduler dispatch sample is documented in `benchmarks/results/qemu/scheduler-dispatch-release-20261203.md`; its 32-switch QEMU averages have large host-scheduling variance and are a baseline only, not evidence for a speedup. Every optimization must include correctness tests and before/after measurements. Host-side microbenchmarks must not be presented as hardware/kernel measurements.

## 7. Architecture support matrix

| Target | Compile check | Real boot | Runtime status |
|---|---|---|---|
| x86_64 UEFI | CI | QEMU/OVMF CI | Ring 3 ELF + write syscall smoke test |
| AArch64 | CPU/MMU primitive cross-check + UEFI smoke-image build | QEMU `virt` first-stage UEFI image only; full kernel not booted | EL1 controlled exception, ASID allocation/release + Generic Timer/GICv3 tick smoke assertions; full kernel support remains experimental and CI must pass before claiming runtime validation |
| RISC-V 64 | Not yet | Not yet | Planned |
| LoongArch64 | Not yet | Not yet | Research only |

## 8. Delivery gates

A subsystem is complete only when:
- its contract and ownership/lifetime rules are documented;
- unsupported operations fail explicitly;
- unit/contract tests cover success and failure paths;
- target-specific code is isolated behind the HAL;
- bootable targets have a real QEMU smoke test;
- performance claims include reproducible measurements.

Cross-compilation is not boot validation. A prototype is not a production process manager. A future roadmap item is not an implemented feature.
