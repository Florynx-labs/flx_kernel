# FLX Kernel — Monolithic Multi-Architecture Architecture

Status: proposed implementation direction  
Target branch: `feat/monolithic-multiarch-vibeos-port`

## 1. Objective

Evolve FLX Kernel into one complete, monolithic Rust kernel that can run on multiple CPU architectures and hardware platforms:

- x86_64 (existing implementation; preserve and upgrade it)
- AArch64 / ARM64 (bring up as a first-class architecture, using vibeOS as a substantial implementation reference and source)
- RISC-V 64 (retain the existing experimental backend and bring it to parity)

This is one kernel with architecture backends, not three separate kernels and not a hypervisor/microkernel split. Core kernel services execute in privileged kernel space. User processes, drivers that can safely live outside the kernel, and desktop services remain user-space components where appropriate.

## 2. Integration rule: port the ARM implementation, do not fake portability

The ARM64 code in vibeOS is an implementation source, not merely inspiration. We should port useful ARM64 mechanisms and code into FLX, preserving provenance and the MIT license notices. Do not mechanically copy ARM-specific register/MMU/interrupt code into common modules.

For each imported subsystem:
1. Record the original vibeOS path, revision, license and imported files in `docs/THIRD_PARTY_NOTICES.md`.
2. Preserve the original copyright and MIT license notice where required.
3. Port the implementation into FLX's module layout and contracts.
4. Add architecture-specific tests and common behavioral tests.
5. Run the target's QEMU boot and kernel self-test suite before calling it complete.

## 3. Kernel architecture

```text
flx_kernel
├── boot/
│   ├── uefi/                  # shared UEFI loader/protocol boundary
│   ├── x86_64/                # x86-specific entry and early setup
│   ├── aarch64/               # ARM64 entry, DTB handoff
│   └── riscv64/               # RISC-V entry, SBI handoff
├── kernel/
│   └── src/
│       ├── core/              # panic, logging, init, kernel lifecycle
│       ├── arch/
│       │   ├── mod.rs         # architecture selection/contracts
│       │   ├── x86_64/        # GDT, IDT, APIC, paging, context switch
│       │   ├── aarch64/       # EL setup, MMU, vectors, GIC, timer, PSCI
│       │   └── riscv64/       # privilege setup, page tables, traps, SBI
│       ├── hal/               # narrow, capability-based hardware contracts
│       ├── mm/                # physical frames, virtual memory, heap, slab
│       ├── sched/             # SMP scheduler, run queues, timers, wait queues
│       ├── process/           # processes, threads, ELF, address spaces
│       ├── object/            # kernel objects, handles, rights
│       ├── ipc/               # channels, events, notifications
│       ├── sync/              # locks, atomics, per-CPU data, RCU as needed
│       ├── interrupt/         # common dispatch and interrupt-safe interfaces
│       ├── drivers/           # in-kernel bus and device drivers
│       ├── storage/           # block layer, VFS, filesystems
│       ├── net/               # Ethernet, IPv4/IPv6, TCP/UDP, sockets
│       ├── security/          # credentials, capabilities, W^X, isolation
│       └── syscall/           # stable userspace ABI boundary
├── libs/                      # shared no_std kernel/user libraries
├── user/                      # init, services, shell, utilities, desktop
└── tools/                     # host tools, test harnesses, image builders
```

The final directory names may be reconciled with the existing repository rather than forcing a disruptive mass move. The boundaries and ownership rules are the important part.

## 4. Common kernel services vs architecture backends

### Common, architecture-independent services

These must not contain privileged CPU instructions or architecture-specific register layouts:

- physical frame allocator and allocation metadata
- buddy allocator policy and slab caches
- virtual address-space model and mapping permissions
- process/thread lifecycle and scheduler policy
- per-CPU scheduler data structures
- object/handle table and rights checking
- IPC, wait queues, timers and synchronization abstractions
- VFS, block layer, filesystem implementations
- network protocols and socket API
- syscall semantics and user ABI policy
- diagnostics, tracing, tests and benchmark interfaces

### Architecture-specific implementations

These stay under `arch/<arch>` and implement explicit contracts:

- boot entry, exception levels and privilege transitions
- page-table format and TLB invalidation/shootdowns
- interrupt controller and interrupt vectors
- local timer programming and clock source
- CPU identification and per-CPU initialization
- context switch, syscall/trap entry and return
- cache maintenance and memory barriers where required
- SMP bring-up and inter-processor interrupts
- power management and idle instruction

An abstraction is only exposed when each supported backend can implement its safety contract correctly. Do not add empty/default methods that silently pretend a feature exists.

## 5. Architecture parity strategy

| Subsystem | x86_64 | AArch64 | RISC-V 64 |
|---|---|---|---|
| UEFI/boot handoff | Existing; stabilize | Port and boot QEMU virt | SBI + optional UEFI later |
| Physical memory | Existing bitmap allocator; add buddy | Port frame discovery + buddy integration | Integrate after SBI boot |
| Virtual memory | Preserve x86_64 page tables; W^X and shootdowns | Port ARM translation tables and TLB rules | Sv39/Sv48 backend |
| Heap | Existing heap/arenas; add slab per-CPU | Same common allocator policy | Same common allocator policy |
| SMP scheduler | Upgrade from current single-core round-robin | Bring up PSCI/IPI and per-CPU queues | SBI HSM/IPI backend |
| Processes/threads | Complete Ring 3 lifecycle and context switch | EL0 lifecycle and context switch | U-mode lifecycle |
| Interrupts/timers | APIC + HPET/PIT path | GICv2/v3 + generic timer | PLIC/AIA + SBI timer |
| Drivers | PCI, PS/2, VirtIO | DTB, MMIO, VirtIO | DTB, MMIO, VirtIO |
| VFS/network | Common implementations | Common implementations | Common implementations |

Parity means the same kernel service and behavioral contract exists on each target. It does not mean identical register code.

## 6. vibeOS port priorities

Use the current vibeOS ARM64 source as the first implementation donor for these areas, after file-level audit:

1. ARM64 early boot, exception vectors, GIC, generic timer, PSCI and device-tree discovery.
2. ARM64 MMU/page-table implementation, permission model, cache maintenance and TLB handling.
3. SMP bring-up and per-CPU initialization.
4. Scheduler design and implementation: per-CPU run queues, virtual-runtime fairness, work stealing, tickless idle and event-driven wakeups.
5. Buddy allocator and per-CPU slab cache implementation.
6. Process/thread object model, handles/rights, memory objects and channels.
7. VirtIO and storage/network subsystem implementations.
8. VFS and copy-on-write filesystem, only after crash-consistency and recovery tests are in place.

The ARM-specific code is ported as ARM-specific code. Architecture-neutral algorithms may be moved to common modules after their invariants and dependencies are understood.

Do not import vibeOS's custom cryptography into production paths without an independent security review. Its README explicitly says the cryptography has not been audited. Do not treat QEMU-only success as physical hardware support: vibeOS currently documents QEMU virt as its tested machine.

## 7. Monolithic-kernel policy

FLX is a monolithic kernel: scheduler, VM, IPC, VFS, networking, core object model, interrupt dispatch and required drivers execute in kernel mode. The kernel may expose a consistent driver framework and loadable kernel modules later, but modules are not a reason to split the core into microservices.

Keep user-space separation for:
- init/system manager and service supervision
- shell and command-line tools
- graphical compositor, window manager and desktop applications
- network configuration and name-resolution services where practical
- filesystems or drivers only if a future isolation design explicitly moves them out

Kernel-space drivers remain appropriate for early boot, interrupt-critical paths, storage/network devices and hardware without a safe user-space driver model.

## 8. Non-negotiable engineering gates

- Never regress the existing x86_64 UEFI boot path.
- Every architecture must have an explicit boot target and QEMU smoke test.
- No false-green CI: if a QEMU binary is unavailable, install the correct package or mark the job as an explicit skipped capability with a separate required compile check.
- Keep benchmarks informational until stable baselines exist; benchmark harness failures must not be confused with kernel boot failures.
- Add tests for allocator invariants, page mapping/unmapping, W^X, TLB shootdowns, scheduler fairness, wakeup races, handle rights and filesystem crash recovery.
- Test SMP with 1, 2, 4 and 8 virtual CPUs where the target supports it.
- Keep unsafe code localized, documented and reviewed.
- Do not merge large subsystem ports without a passing target-specific boot and regression matrix.

## 9. Immediate execution sequence

1. Stabilize current CI failures and establish a green baseline for the existing x86_64 path.
2. Create an exact vibeOS-to-FLX file-level port map and record source revision/license provenance.
3. Bring up the AArch64 backend in FLX: entry, DTB, UART, exception vectors, GIC, timer, MMU and serial boot.
4. Port buddy/slab memory management behind FLX common allocator interfaces.
5. Implement the same allocator improvements on x86_64 without replacing its architecture-specific paging.
6. Implement the common SMP scheduler model and native context-switch/IPI/timer backends for x86_64 and AArch64 in parallel.
7. Bring RISC-V to the same contracts after its current boot/CI path is reliable.

This document is an architecture direction and port plan, not a claim that the listed features are already implemented.


## Implementation progress (same branch)

- The first adapted AArch64 CPU primitives, MMU regime/ASID/TLB controls, AAPCS64 context switch, FP/SIMD state support, PSCI calls and a mapped-base GICv2 driver are now present.
- The AArch64 compile-smoke target imports the production source files directly so the cross-check compiles the actual modules.
- x86_64 now exposes CPUID/XCR0 capability reporting, including physical/virtual address widths, NX, APIC/x2APIC, invariant TSC and OS-enabled AVX/AVX-512 state. This is detection only; the existing FXSAVE-only scheduler still rejects AVX/AMX builds.

## Remaining integration blockers (not hidden)

- The production `kernel/src/main.rs` entry and bootloader handoff remain x86_64/bootloader_api-specific. The current AArch64 UEFI job is still a first-stage architecture smoke image, not a full FLX userspace-capable kernel boot. Latest first-stage QEMU boot and compile checks pass, but they do not validate production kernel initialization.
- A FLX-owned AArch64 4-level TTBR0 page-table tree now supports 4 KiB map/translate/unmap, intermediate-table reclamation and W^X checks. It is not yet initialized from the production firmware memory map or wired into process/address-space lifecycle; TTBR1 kernel-map construction and production direct-map setup remain release blockers. The existing common bitmap frame allocator is still in place; buddy/slab policy migration has not been completed or benchmarked.
- The new context and FP/SIMD routines are not yet wired into a production SMP scheduler. FP access must be enabled and user FP ownership/migration coordinated before use.
- GICv2 is a register backend accepting mapped bases; DTB `reg` parsing and automatic controller selection are not yet wired. Existing GICv3 bring-up remains QEMU-virt-specific.
- PSCI conduit selection is wired to the validated DTB API; secondary-CPU startup still needs boot stacks, per-CPU data, cache maintenance and scheduler rendezvous.

These are explicit release gates. Do not label ARM64 hardware support complete until the production entry, page-table implementation, SMP path and full QEMU boot test pass.
