# FLX Kernel multi-architecture implementation status

This document is the issue-closure contract for the multi-architecture work. A target is not
supported because its Rust primitives compile or because a separate firmware test image boots.

## Status definitions

- **Implemented**: code is part of the real kernel path and has automated regression coverage.
- **Experimental**: isolated prototype or bring-up path; not a supported full-kernel target.
- **Planned**: design exists, but the implementation and runtime validation do not.
- **Blocked**: implementation depends on a missing prerequisite documented below.

## Target matrix

| Capability | x86_64 UEFI | AArch64 UEFI | RISC-V 64 |
|---|---|---|---|
| Firmware entry | Implemented through bootloader API | Experimental standalone UEFI smoke image | Experimental standalone OpenSBI S-mode smoke; production-kernel handoff not integrated |
| Full FLX kernel entry | Implemented | Blocked on a target-neutral boot handoff and x86-only entry split | Not implemented; compile-check only |
| Serial console | COM1 | PL011 in smoke image only | SBI legacy console in standalone smoke only |
| Exception/trap path | IDT | EL1 vectors in smoke image | `stvec` write primitive only; no dispatcher |
| Interrupt controller | PIC/PIT legacy QEMU path | GICv3 boot-CPU timer PPI smoke path | PLIC and trap dispatch remain unimplemented |
| Timer | PIT | Generic Timer smoke path | SBI TIME set_timer passes standalone QEMU smoke; no timer IRQ delivery |
| VM backend | x86_64 paging | 4 KiB TTBR0 page-table tree, W^X leaf flags, map/translate/unmap, ASID allocation and TLB invalidation exist in the architecture backend; not wired into full-kernel boot or an integrated allocator handoff | Planned (Sv39 not implemented) |
| Scheduler/context switch | Experimental policy scaffolding; no production preemptive scheduler | Not integrated | Not implemented |
| SMP | Not implemented | Not implemented | Not implemented |

## Blocking technical facts

### AArch64 full-kernel boot

The production kernel entry currently registers the bootloader API entry point, and its kernel_main
uses x86_64-only CPU tables, COM1, PIC/PIT, keyboard, and x86 paging. The independent
tools/aarch64-uefi-smoke image validates the UEFI firmware path, EL1 exception vectors,
and Generic Timer/GICv3 delivery; it does **not** call the production kernel entry point.

The latest offline AArch64 check (`cargo check --package flx-kernel --target aarch64-unknown-uefi`)
fails with 53 compiler errors. They cluster around the production `main.rs`/x86-only bootloader
entry, x86-only CPU register and port-I/O modules, and drivers/filesystems that assume APIC,
PS/2, or VirtIO block devices. Some x86 driver modules are already `cfg`-gated, but their
consumers and the production initialization flow are not. This is an integration blocker, not a
missing-phone-driver list. The FDT parser and compatible-property lookup are
host-tested only; neither runs through the production kernel entry. The next implementation must:
1. Keep the current bootloader API entry and x86 initialization path behind
   `cfg(target_arch = "x86_64")`, then give AArch64 its own entry path.
2. Wire the new `boot::handoff::BootHandoff` contract into both platform entries. The x86 entry
   now adapts UEFI memory descriptors through a zero-copy view, summarizes memory through the
   normalized map, and feeds the common frame allocator from the handoff. The AArch64/SBI entries
   still need equivalent firmware adapters. The contract carries memory regions, framebuffer
   geometry, firmware-table pointers and linear-map offset. The AArch64 MMU backend
   already owns a 4 KiB table tree and ASID/TLB primitives; connect its frame and direct-map
   requirements through that handoff. The FDT lookup API
   returns raw property bytes; platform code must still interpret address/size cells.
3. Add a real AArch64 UEFI loader/entry that constructs the same handoff from UEFI memory
   descriptors and exits boot services safely.
4. Split common initialization from architecture-specific CPU tables, console, interrupt,
   timer, and memory-map setup.
5. Add a QEMU test that boots the actual kernel image and checks a marker emitted by the
   shared kernel initialization path.

Until those gates pass, AArch64 full-kernel boot remains experimental.

### RISC-V 64

Do not add fake/no-op CPU primitives just to make the target compile. The current milestone is an **isolated RISC-V smoke test only**; there is **no RISC-V full-kernel boot**.
The isolated `flx-riscv64-smoke` crate cross-checks real supervisor-mode CSR operations,
direct-mode `stvec` setup, and the SBI v0.2+ `ecall` register convention. Its standalone
`flx-riscv64-qemu-smoke` ELF now boots through OpenSBI on QEMU `virt`, parses the actual DTB root
memory ranges as a description, probes SBI TIME, and programs a one-shot timer. DTB ranges are not
allocator input until firmware/kernel reservations are subtracted. These checks do not install a
trap dispatcher or validate timer interrupt delivery, and they are not wired into the production
kernel entry or the shared `CpuArchitecture` backend.

Bring-up contract for the next milestone:
1. Firmware: OpenSBI v0.2+ transfers control to S-mode; the kernel receives hart ID in
   `a0` and the device-tree pointer in `a1`.
2. Keep supervisor interrupts masked until a valid `stvec` handler and interrupt routing exist.
3. Use SBI TIME for the first timer source; do not assume direct CLINT access from S-mode.
4. Implement and validate the QEMU `virt` PLIC path before claiming external interrupt support.
5. Add a real Sv39 page-table backend and an architecture-neutral boot handoff before building
   the production kernel for this target.

Run `rustup target add riscv64gc-unknown-none-elf`, then
`cargo check --package flx-riscv64-smoke --lib --target riscv64gc-unknown-none-elf` and
`bash tools/ci/check_riscv64_qemu.sh 20`. The target is installed only by the dedicated CI job,
not by the default toolchain profile.

The standalone smoke does not boot the full kernel, install a trap dispatcher, configure PLIC,
or enable Sv39. Do not label the target experimental-boot-ready until those runtime checks pass.

## Issue mapping

- **#27**: closed for the isolated AArch64 UEFI first-stage smoke milestone. This does not
  establish full-kernel AArch64 boot support; that remains blocked by the handoff and entry split.
- **#29**: closed for the isolated Generic Timer/GICv3 smoke path. Integration with the
  production kernel interrupt dispatcher remains a separate future milestone.
- **#30**: RISC-V has isolated S-mode/SBI primitives and a standalone OpenSBI QEMU runtime smoke; no RISC-V full-kernel boot. PLIC, trap dispatch, Sv39, and kernel boot proof remain open.
- **#31**: benchmark methodology is specified in docs/performance/benchmark-protocol.md;
  measured kernel baselines are still required before closing the issue.
- **#39**: the hybrid monolithic architecture and subsystem boundaries are documented in
  docs/design/hybrid-kernel-architecture.md. Implementation gates remain tracked by the
  architecture and subsystem tests.

## Release rule

Never describe an architecture as supported based only on cargo check, a standalone firmware
smoke image, or a source-level primitive test. Publish the exact tested image, emulator
configuration, firmware, serial markers, and CI run for every boot-support claim.
