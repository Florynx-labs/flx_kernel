# FLX Kernel — stability and scale roadmap

## Engineering rule

The long-term ambition is to grow FLX Kernel into a substantially broader kernel, with roughly an
order-of-magnitude more implementation and test coverage over time. Ten times the line count is not
a quality metric or a release gate. Every added subsystem must have an owner, a documented contract,
unit/property tests where possible, fault handling, integration coverage and measurable acceptance
criteria. Prefer deleting unsafe complexity over preserving code volume.

## Phase 0 — release-blocking reliability

- [ ] Keep the x86_64 UEFI QEMU boot, PIC fallback and Ring 3 smoke green on the same commit.
- [ ] Eliminate boot-stack exhaustion in firmware parsing and PCI discovery; add stack-budget checks.
- [ ] Publish a clean build/release procedure with checksums and reproducible configuration.
- [ ] Separate host tests, target compile checks, emulator tests and physical-hardware evidence in CI.
- [ ] Keep AArch64/RISC-V claims explicitly experimental until full-kernel acceptance tests exist.

## Phase 1 — test and diagnostics infrastructure

- [ ] Add property-based tests for frame allocators, virtual-range allocators, page-table edits,
  ELF parsing, ACPI, PCI capability chains and VirtIO queues.
- [ ] Add fuzz targets for untrusted firmware tables, ELF images, device descriptors and network
  packet parsers; retain crashing inputs as regression fixtures.
- [ ] Add deterministic fault injection for allocation failure, malformed DMA completions, queue
  timeout, interrupt loss and device reset.
- [ ] Add serial trace IDs, structured error codes and a bounded in-memory event ring.
- [ ] Add debug assertions for lock ordering, interrupt state and allocator invariants.
- [ ] Run long-duration QEMU soak tests and randomized reboot/boot-loop tests.

## Phase 2 — memory and execution core

- [ ] Define and document physical/virtual address-space ownership and mapping lifetime contracts.
- [ ] Add guard-page and stack-overflow tests for kernel and user stacks.
- [ ] Validate page-table mutation rollback, W^X, canonical addresses, TLB invalidation and ASID/PCID
  lifecycle under stress.
- [ ] Add per-CPU allocator caches only after contention benchmarks demonstrate a need.
- [ ] Add scheduler invariants, priority/fairness policy tests, starvation tests and SMP stress.
- [ ] Complete process lifecycle, wait/exit/reap semantics and fault isolation.
- [ ] Expand context-switch validation for SIMD/FPU state, debug registers and architecture-specific
  callee/caller-saved state.

## Phase 3 — system-call and security boundaries

- [ ] Specify a versioned syscall ABI with stable error semantics and per-architecture conventions.
- [ ] Implement validated user-memory copy-in/copy-out and reject overflow, non-canonical and
  unmapped ranges without kernel faults.
- [ ] Add syscall fuzzing and adversarial userspace tests.
- [ ] Add process permissions, capability-based resource access and isolation boundaries.
- [ ] Define a threat model before secure boot, cryptography or privilege-boundary features are
  advertised as security properties.
- [ ] Schedule independent security review before any production security claim.

## Phase 4 — driver architecture and I/O

- [ ] Define driver lifecycle, resource ownership, DMA mapping and teardown contracts.
- [ ] Add IOMMU-aware DMA APIs before enabling bus mastering for untrusted devices.
- [ ] Add reset, timeout, queue-corruption and hot-unplug handling to each supported driver.
- [ ] Expand VirtIO tests across block, net, RNG, GPU/input and multi-queue paths.
- [ ] Add hardware-specific drivers only with named device IDs, vendor documentation and test fixtures.
- [ ] Stress interrupt storms, lost interrupts, shared IRQs and device removal.

## Phase 5 — architecture maturity

- [ ] AArch64: real EL0 SVC round trip, exception recovery, timer/interrupt lifecycle, scheduler,
  SMP, DTB validation and QEMU full-kernel boot.
- [ ] RISC-V 64: full supervisor-mode kernel entry, page tables, traps, timer, scheduler, SBI lifecycle
  and QEMU full-kernel boot.
- [ ] Keep architecture-neutral contracts shared; isolate privileged instructions behind small,
  testable architecture backends.
- [ ] Maintain cross-architecture compile checks and equivalent semantic tests.

## Phase 6 — hardware validation and stable release

- [ ] Maintain a published compatibility matrix of exact boards, firmware, CPUs and peripherals.
- [ ] Test at least one physical x86_64 UEFI system with repeatable boot logs and recovery procedure.
- [ ] Define a supported hardware set before claiming broad desktop/server support.
- [ ] Complete SMP, memory-pressure, I/O, suspend/resume (if implemented), reboot and soak testing.
- [ ] Establish release signing, artifact checksums, rollback/recovery instructions and security response.
- [ ] Require all release gates to pass on the exact tagged commit.

## Metrics

Track, per commit/release candidate:

- Unit/property/fuzz test counts and coverage of safety-critical parsers.
- Boot success rate across repeated emulator runs and named physical systems.
- Kernel stack high-water marks and heap/physical-memory pressure.
- Allocator fragmentation and allocation latency under defined workloads.
- Scheduler latency, fairness, context-switch cost and preemption correctness.
- Driver reset/recovery outcomes and DMA safety assertions.
- Open high-severity defects, regression age and unresolved unsafe-code review items.

Do not publish a single aggregate score that hides a failing subsystem. A stable release requires
all critical acceptance gates, not just a larger codebase.
