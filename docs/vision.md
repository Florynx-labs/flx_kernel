# Product vision — FLX Kernel and FLX OS

## Ambition

Florynx Labs aims to build a general-purpose operating system in Rust in Mali, as the foundation for FLX OS: workstations, servers, embedded systems, and modest devices. “Malian Linux” expresses this platform ambition. FLX Kernel is an original kernel, not a Linux derivative, and does not promise Linux ABI or software compatibility.

This is a product goal. Today, only the full x86_64 kernel UEFI boot is validated under QEMU. AArch64 has a separate firmware smoke path and RISC-V has isolated checks. Architecture support will be claimed only after the full kernel boots and is tested on that architecture.

Target profiles and validation status are tracked in the [PC, server, mobile, automotive, and RISC-V matrix](architecture/device-support-matrix.md). Phones and automotive computers require board-specific ports and drivers; they are not supported today.

## Design principles

### Built in Mali, useful beyond

- Develop and document from Mali, with ownership and governance led by Florynx Labs.
- Keep the architecture independent from boot protocols and machine-specific controllers.
- Build an ecosystem that can work locally without assuming a permanent connection to remote services.
- Learn from the needs of users, public agencies, developers, businesses, and schools before freezing product interfaces.

### Portability through validated contracts

- Isolate CPU state, interrupts, timers, virtual memory, and controllers behind architecture interfaces.
- Claim hardware support only after a complete boot path, real drivers, and emulator or hardware tests.
- Keep backends and configurations explicit instead of hiding differences behind fake functions.
- Planned targets include x86_64, AArch64, and RISC-V; feature parity has not been achieved.

### Measured resource efficiency

“Use nothing” is a direction, not a literal property of a kernel. The goal is a useful system on modest hardware that limits idle work. Before publishing figures, each device class needs reproducible budgets and measurements for:

- kernel footprint at boot and minimum usable memory;
- memory per task and peak memory under load;
- idle CPU time and wakeups per second;
- interrupt, context-switch, and system-call latency;
- energy at idle and under load on identified hardware.

QEMU verifies behavior and compares builds under a fixed configuration. It cannot replace energy or performance measurements on real devices. Host benchmarks are not kernel measurements.

### Rust, security, and evolution

- Use Rust `no_std` for kernel components and keep `unsafe` code inside short, documented, tested interfaces.
- Define memory ownership, lifetimes, permissions, and rollback paths before adding complex services.
- Verify boot, error handling, isolation, concurrency, task reaping, and performance separately; a successful build is not enough.
- Add isolated drivers only after IPC, capabilities, interrupt handling, and required DMA isolation are ready.

## Maturity gates

FLX Kernel can move from prototype toward a system foundation when these gates pass:

1. **Stable foundations** — complete virtual memory, controlled page faults, process/task lifecycles, versioned syscall ABI, documented security policy, and automated failure-path coverage.
2. **Reproducible performance** — kernel baselines on identified hardware or controlled emulators, sufficient samples, distributions, and before/after comparisons that retain correctness invariants.
3. **Demonstrated portability** — common boot handoff, full-kernel boots on at least x86_64 and AArch64, and boot CI for every published target.
4. **Drivers and isolation** — stable interfaces, interrupt management, DMA/IOMMU where required, memory attribution, and recovery tests.
5. **Usable system** — isolated processes, VFS, storage, networking, development tools, installation, and maintained updates.
6. **Proven resource efficiency** — published hardware targets and repeatable memory, CPU, and energy measurements for each supported class.

The project is currently at the **kernel prototype** stage, primarily on x86_64. See the [architecture status](architecture.md), [multi-architecture status](architecture/multiarch-implementation-status.md), and [repository roadmap](../README.md#architecture-and-next-phases).
