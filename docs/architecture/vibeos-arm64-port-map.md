# vibeOS ARM64 port map — FLX Kernel

Upstream: https://github.com/DimitriFourny/vibeOS  
Audited revision: 95012b38d239eb24bb902412b7308bf8873d0edc  
License: MIT; see docs/THIRD_PARTY_NOTICES.md.

This is a file-level integration plan, not a claim that every upstream component is already integrated.

## Existing FLX foundation

FLX already has architecture contracts in kernel/src/arch/interface.rs, target selection in kernel/src/arch/mod.rs, AArch64 exception vectors/GIC/timer primitives, and shared frame allocator, paging, heap and scheduler modules. Extend these foundations rather than replacing them wholesale.

## Port map

| Upstream vibeOS path | FLX destination / subsystem | Strategy |
|---|---|---|
| kernel/src/arch/aarch64/cpu.rs | kernel/src/arch/aarch64/cpu_ext.rs | Adapt register wrappers and feature probes; retain FLX HAL names and safety contracts. |
| kernel/src/arch/aarch64/boot.rs | AArch64 boot adapter | Port after confirming FLX UEFI and QEMU entry contracts; preserve x86 boot. |
| kernel/src/arch/aarch64/exceptions.rs | Existing arch/aarch64/exceptions.rs | Compare vector frame layouts and dispatch semantics; merge only after ABI review. |
| kernel/src/arch/aarch64/context.rs | AArch64 task context backend | Port after FLX thread ABI and FPU policy are defined. |
| kernel/src/arch/aarch64/mmu.rs | AArch64 page-table backend | FLX now has a separate 4 KiB TTBR0 tree, MAIR/TCR, W^X, ASIDs and local TLB invalidation. Integrate its table/ASID ownership with the neutral boot and process lifecycle; never share x86 PTE encoding. |
| kernel/src/arch/aarch64/gic/* | Existing AArch64 GIC backend | Port DTB-discovered GICv2/v3 support; remove fixed QEMU addresses only after MMIO mapping exists. |
| kernel/src/arch/aarch64/timer.rs | Existing AArch64 timer backend | Adopt deadline/tickless API after the scheduler timer contract is architecture-neutral. |
| kernel/src/arch/aarch64/psci.rs | AArch64 SMP/power backend | Adapt conduit discovery and PSCI calls to FLX firmware/device-tree parser. |
| kernel/src/mm/buddy.rs | Common physical allocator | Evaluate against bitmap allocator and benchmarks; migrate behind stable allocator API. |
| kernel/src/mm/heap.rs | Common heap | Compare per-CPU slab caches and arena growth; preserve FLX allocator invariants and tests. |
| kernel/src/sched/* | Common scheduler policy | Evaluate per-CPU run queues, vruntime and work stealing; keep context switching in architecture backends. |
| kernel/src/sync/* | Common synchronization | Port only after lock ordering, IRQ masking and memory-ordering contracts are reviewed. |

## Implemented on this branch

- `cpu_ext.rs`: IRQ save/restore, TPIDR_EL1, DIT/PAN feature probes, cache-line query, barriers and WFI.
- `mmu.rs`: physical-address/ASID feature detection, 4 KiB/48-bit TCR and MAIR setup, TTBR root install, WXN enablement, local TLBI, validated ASID allocation/release, and an owned 4 KiB TTBR0 tree with map/translate/unmap and reclamation. The UEFI smoke now exercises hardware ASID allocate/release. 52-bit LPA2 is explicitly rejected until its descriptor format is implemented.
- `context.rs`: AAPCS64 callee-saved context switch and new-thread trampoline.
- `fpu.rs`: FP/ASIMD feature gate, CPACR_EL1 access enablement and 528-byte V-register/FPCR/FPSR save/restore. Scheduler integration and soft-float enforcement remain required.
- `psci.rs`: HVC/SMC conduit selection, PSCI version and CPU_ON/system power calls; `boot/aarch64.rs` adapts the validated DTB PSCI node into that interface.
- `gicv2.rs`: mapped-base GICv2 distributor/CPU-interface operations.
- Existing `gic.rs` remains the QEMU virt GICv3 bring-up path; it still assumes fixed QEMU virt MMIO bases and is not yet a generic DTB-driven GICv3 implementation.

## Integration order

1. Establish reproducible AArch64 cross-compilation and QEMU boot CI.
2. Complete CPU primitives and exception entry/return contracts.
3. Add DTB parsing and firmware discovery before dynamic GIC/PSCI MMIO use.
4. Implement AArch64 MMU/page tables with W^X and local/remote TLB maintenance.
5. Bring up timer and interrupt dispatch, then SMP secondary CPUs.
6. Integrate per-CPU data and context switching.
7. Benchmark buddy/slab allocator and scheduler against current FLX implementations before replacing policies.
8. Add VirtIO and storage/network drivers only after DMA/cache-coherency contracts exist.

## Parallel x86_64 track — same branch

- Preserve the current UEFI boot path and four-level paging.
- Keep GDT/IDT/APIC/ACPI/MSR code under arch/x86_64.
- Improve scheduler and memory management behind shared interfaces; retain the bitmap allocator until buddy/slab benchmarks demonstrate a win.
- Add regression tests for W^X, page-table ownership, TLB invalidation, allocator fragmentation, scheduler fairness and SMP behavior.

## Integration gates

- No architecture-specific register or descriptor layout leaks into common services.
- CI must fail clearly when a QEMU binary or target is missing; never report a skipped test as a pass.
- Run host tests plus x86_64 and AArch64 compile/boot tests. RISC-V remains separately reported as experimental until equivalent contracts exist.
- Report QEMU validation separately from physical-device validation.
- Do not claim SMP, UEFI, GICv2, GICv3 or hardware support without a corresponding test.
