# vibeOS donor audit — FLX Kernel

Status: source-level audit at the pinned upstream revision; not a claim of completed integration.

- Donor repository: https://github.com/DimitriFourny/vibeOS
- Audited revision: `95012b38d239eb24bb902412b7308bf8873d0edc`
- License: MIT, copyright (c) 2026 Dimitri Fourny.
- FLX integration branch: `feat/monolithic-multiarch-vibeos-port`
- Maintainer/product owner: Florynx Labs.

Every imported substantial portion must retain the upstream copyright and MIT permission notice. Keep provenance in `docs/THIRD_PARTY_NOTICES.md`. This audit is pinned: re-audit before changing the donor revision.

## Findings by subsystem

| Donor source | FLX state | Decision |
|---|---|---|
| `kernel/src/arch/aarch64/boot.rs` | FLX has a validated firmware handoff and an AArch64 UEFI first-stage smoke, but no production AArch64 kernel entry. | **Adapt as the next major port.** Donor boot assumes the Linux arm64 Image protocol, MMU-off entry, x0=DTB, EL1/EL2 transition, early identity/direct-map tables, BSS clear and secondary entry. Do not copy blindly into the UEFI-only smoke. Define a shared normalized boot contract and explicitly support/test each chosen entry path. |
| `kernel/src/arch/aarch64/exceptions.rs` | FLX saves/restores the 288-byte `trap.rs` ABI for synchronous exceptions and IRQs. EL0 SVC64 is routed to a pointer-free syscall ABI (`x8` number, `x0` result) with ABI-version, page-size and architecture-ID queries. | **Next port:** add validated user-memory operations, process termination/fault isolation, exception-safe preemption and scheduler integration. FIQ/SError and AArch32 entries remain fatal; other user faults are deliberately fatal during bring-up. |
| `kernel/src/arch/aarch64/context.rs` | FLX already has an adapted AAPCS64 context and thread trampoline. | **Keep FLX implementation; compare edge cases.** Verify stack alignment, entry arguments, TLS register, IRQ masking and context ownership. Do not replace it with a second competing switch ABI. |
| `kernel/src/arch/aarch64/mmu.rs` | FLX has a native 4 KiB TTBR0 page-table tree, ASID allocation, W^X and local TLB operations. Production TTBR1/direct-map and process lifecycle integration remain incomplete. | **Adapt missing pieces, not wholesale replacement.** Donor supports TTBR1 kernel mappings and TTBR0 process maps. Reconcile descriptor ownership, table-page allocation, ASID lifetime, permissions, cacheability, TLB shootdowns and reclaim semantics before porting any implementation. |
| `kernel/src/arch/aarch64/gic/v2.rs` | FLX has a mapped-base GICv2 register backend. | **Compare and selectively adapt.** Donor includes DTB node parsing, MMIO mapping, per-CPU targeting and shared distributor locking. Keep MMIO mapping owned by FLX's platform/HAL contract. |
| `kernel/src/arch/aarch64/gic/v3.rs` | FLX GICv3 path is currently QEMU-virt-specific; a DTB range adapter exists but is not wired into a production boot path. | **High-priority adaptation.** Donor discovers distributor and redistributor through DTB and tracks redistributor state per CPU. Audit redistributor stride, multiple regions, affinity matching, RWP handling, SPI routing, SGIs/IPIs and memory attributes. Remove fixed QEMU bases only after generic mapping and tests exist. |
| `kernel/src/arch/aarch64/timer.rs` | FLX timer uses the EL1 physical timer and periodic tick counters. Donor uses the virtual timer with absolute deadlines. | **Port the deadline model after scheduler API exists.** A tickless one-shot timer can reduce idle wakeups, but first define a common deadline/clock contract and decide physical vs virtual timer policy for each hypervisor/platform. |
| `kernel/src/arch/aarch64/psci.rs` | FLX already has HVC/SMC selection from validated DTB method and PSCI calls. | **Keep FLX adapter; compare full error handling and CPU_ON semantics.** Secondary boot stacks, cache maintenance, per-CPU setup and rendezvous are still required before SMP claims. |
| `kernel/src/mm/buddy.rs`, `kernel/src/mm/frame.rs` | FLX currently has a tested bitmap frame allocator and no production AArch64 direct-map lifecycle. | **Benchmark before replacement.** Donor buddy metadata and intrusive free lists rely on a stable direct map and page ownership rules. First complete boot memory reservations and mapper contracts; then compare fragmentation, latency and metadata overhead on identical workloads. |
| `kernel/src/mm/heap.rs` | FLX has an early heap and growth arenas; no donor-style per-CPU slab cache integration. | **Defer.** Donor slab caches depend on per-CPU data, IRQ masking, kernel-page arenas and buddy allocation. Port only after those contracts and SMP tests exist. |
| `kernel/src/sched/mod.rs` | FLX scheduler and thread model are not yet equivalent to donor's full per-CPU tickless scheduler. | **Use as a design and implementation donor after context/IRQ/timer contracts.** Audit fairness, sleeper credit, wake-up deadlines, migration, stealing, lock order and races. Do not copy scheduler files without their run-queue, per-CPU, wait, thread and timer dependencies. |

## Integration sequence

1. Keep the current x86_64 boot path as the regression baseline. Do not mix donor changes into x86_64-specific code.
2. Finish the normalized boot/DTB contract and an actual AArch64 production entry. Test both UEFI and Linux Image entry only if both are deliberately supported.
3. The host-tested TrapFrame/ESR ABI is wired to synchronous and IRQ vector save/restore. A minimal EL0 SVC ABI now dispatches scalar, pointer-free queries. Next add validated user-memory operations and process fault/exit policy, then connect preemption and scheduler context switching.
4. Complete TTBR1/direct map, TTBR0 lifecycle, Device-vs-Normal attributes, allocator-backed page tables and TLB shootdown design.
5. Wire generic DTB-driven GICv2/v3, timer deadlines, PSCI and then SMP/IPI.
6. Integrate common allocator and scheduler policies only after stable per-CPU, context and timer contracts; benchmark donor buddy/slab against FLX first.
7. Bring up VirtIO DMA only after cache-coherency and DMA ownership contracts exist; then storage/network/VFS.

## Explicit non-goals for this port wave

- Do not import the donor's custom cryptography, TLS, SSH or secret store into production security paths without independent security review.
- Do not copy the donor desktop or userspace into the kernel repository as a substitute for FLX OS product architecture.
- Do not treat README performance numbers or QEMU tests as independent proof of physical-hardware support. Upstream explicitly describes vibeOS as a demonstration tested on QEMU virt and says no real hardware has been tried.
- Do not claim AArch64 or RISC-V production parity until the full FLX kernel boots, runs memory/process/scheduler tests, and passes SMP and device tests on the corresponding target.

## Engineering acceptance gates

- Each port has a file-level source revision and preserved MIT notice.
- The x86_64 UEFI, Ring 3 and memory tests remain green.
- AArch64 tests cover both exception entry classes and return paths, page-table map/unmap/reclaim, W^X, ASID reuse, TLB maintenance, DTB discovery, GIC routing, timer deadlines and SMP startup.
- QEMU results and physical-board results are reported separately.
- No test is weakened merely to make CI green; source-contract tests must assert current public invariants rather than brittle formatting or obsolete function signatures.
