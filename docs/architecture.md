# FLX Kernel Architecture

FLX Kernel is a Rust `no_std` kernel developed by Florynx Labs. It is an early prototype for a future general-purpose FLX OS: a Mali-built platform intended to become portable and resource-conscious. The product vision and measurable gates are documented in [Product vision](vision.md). Current support remains experimental and narrower than that ambition.

The normative architectural decision, subsystem boundaries, concurrency rules, DMA policy, and staged delivery gates are documented in [Hybrid Kernel Architecture](design/hybrid-kernel-architecture.md).

## Implemented architecture schema

The following diagram describes the code that exists in this repository. Dashed
boxes and arrows represent planned boundaries, not implemented subsystems.

```mermaid
flowchart TB
    FW["UEFI firmware"]
    BL["bootloader-api / UEFI bootloader"]
    ENTRY["kernel_main\nkernel/src/main.rs"]
    BOOT["Boot information adapter\nboot/info.rs"]

    FW --> BL
    BL -->|"BootInfo + memory map + framebuffer"| ENTRY
    ENTRY --> BOOT
    BOOT -->|"memory regions / physical offset"| MM

    subgraph CORE["Privileged kernel core"]
        HAL["Architecture HAL\narch/interface.rs\narch/mod.rs"]
        LOG["Serial + framebuffer logging\nlogging.rs"]
        MM["Memory management\nframe allocator / heap / paging\nvirtual ranges / ELF / process"]
        TASK["Task and scheduler core\nscheduler.rs"]
        CTX["Task context and FPU state\nx86_64/context.rs"]
        SYSCALL["x86_64 syscall entry"]

        MM -->|"address-space roots / frames"| TASK
        TASK -->|"saved context contract"| CTX
        HAL -->|"CPU controls, TLB, interrupt state"| MM
        HAL -->|"CPU controls / exception entry"| TASK
        HAL -->|"exception environment"| SYSCALL
        SYSCALL -->|"Ring 3 write smoke"| MM
    end

    ENTRY --> HAL
    ENTRY --> LOG
    ENTRY --> MM
    ENTRY --> TASK

    subgraph ARCH["Architecture backends"]
        X86["x86_64\nGDT / TSS / IDT / syscall\nPIC / PIT / FPU / paging"]
        ARM["AArch64 first-stage backend\nEL1 vectors / timer / GIC"]
        RISCV["RISC-V primitives\ncompiled in dedicated smoke checks"]
    end

    HAL --> X86
    HAL -.-> ARM
    HAL -.-> RISCV

    subgraph IO["Devices and storage"]
        PCI["PCI inventory + legacy registry"]
        RNG["VirtIO RNG"]
        BLOCK["VirtIO block"]
        NETDRV["VirtIO net"]
        PICDRV["PIC"]
        PITDRV["PIT / timer"]
        KB["PS/2 keyboard"]
        FAT["Read-only FAT16"]
    end

    ENTRY --> PCI
    PCI --> RNG
    PCI --> BLOCK
    PCI --> NETDRV
    ENTRY --> PICDRV
    ENTRY --> PITDRV
    PITDRV -->|"100 Hz preemption IRQ"| CTX
    ENTRY --> KB
    BLOCK --> FAT

    subgraph NET["Network protocol building blocks"]
        ARP["ARP"]
        UDP["UDP / IPv4 checksum"]
        STACK["Polling smoke stack"]
    end

    NETDRV --> ARP
    NETDRV --> UDP
    ARP --> STACK
    UDP --> STACK

    FUTURE_VFS["VFS core\nplanned"]
    FUTURE_IPC["Versioned syscalls / IPC\nand capabilities\nplanned"]
    FUTURE_USERS["Isolated user-mode services\ndesign boundary only"]
    FUTURE_SMP["SMP, IOMMU and\ncross-CPU TLB shootdown\nplanned"]

    SYSCALL -.-> FUTURE_IPC
    FUTURE_IPC -.-> FUTURE_USERS
    FUTURE_USERS -.-> FUTURE_VFS
    FUTURE_VFS -.-> BLOCK
    FUTURE_VFS -.-> NETDRV
    MM -.-> FUTURE_SMP
    TASK -.-> FUTURE_SMP
```

### Runtime initialization order

```mermaid
flowchart LR
    A["Mask interrupts"] --> B["Initialize COM1"]
    B --> C["Initialize static heap"]
    C --> D["Parse UEFI boot information"]
    D --> E["Initialize framebuffer and logger"]
    E --> F["Install HAL CPU tables"]
    F --> G["Initialize frame allocator"]
    G --> H["Enable bounded heap growth"]
    H --> I["Scan PCI and bind one legacy device per driver"]
    I --> J["Exercise paging, RNG, block, FAT16 and network smoke paths"]
    J --> K["Initialize PIC / PIT / keyboard"]
    K --> L["Enable interrupts"]
    L --> M["Start round-robin policy and PIT preemption demo"]
    M --> N{"userspace-smoke?"}
    N -->|"yes"| O["Prepare isolated ELF process\nand enter Ring 3"]
    N -->|"no"| P["Keyboard idle loop\nwith task reaping and wait-for-interrupt"]
```

The initialization diagram is intentionally more specific than the target
architecture. In particular, it shows where existing code stops: FAT16 is
filesystem code without a VFS integration, the network path is a polling smoke
implementation rather than a socket stack, IPC/capabilities are not production
systems, and the scheduler is a single-core x86_64 demo rather than SMP support.

## Current implementation status

| Subsystem | Status | Notes |
|---|---|---|
| x86_64 UEFI boot | Implemented | QEMU/OVMF boot is validated in CI. |
| Serial and framebuffer console | Implemented | COM1 serial and UEFI framebuffer output. |
| Interrupt controllers | Early x86_64 foundation | ACPI MADT inventory and uncached IO-APIC probe pass QEMU. x2APIC self-IPI/EOI and a PIT-calibrated periodic local timer pass with `qemu64,+x2apic`; PIT IRQ0 routes through IO-APIC GSI 2/vector 0x50 and drives scheduler preemption. PS/2 routes use vectors 0x51/0x52; injected keyboard and mouse events pass under QEMU. The default CPU profile validates PIC fallback. MSI and SMP are not implemented. CI boots both profiles. |
| Physical frame allocator | Implemented foundation | Bitmap allocator with ownership tracking and tests. |
| PCI / storage / network | First x86_64 driver path | Bounded PCI inventory plus a static registry for legacy VirtIO RNG/block/net IDs; all three drivers support up to four instances with independent DMA state. IPv4/UDP maintains separate bounded state per NIC. Each instance validates its own low-address DMA arena; queue timeouts or malformed completions reset the device before bus mastering is disabled. Block reads up to eight sectors per request. A minimal read-only FAT16 reader mounts super-floppy or primary MBR volumes and reads root 8.3 files across cluster chains. VirtIO net has a bounded asynchronous TX buffer pool, polling RX and completion reclamation, an allocation-free IPv4 interface, a bounded ARP cache and bounded UDP receive queue; host tests pass, and QEMU validates two NICs, two disks, independent-subnet ARP/TFTP, and TX completions. Dynamic address configuration, DHCP, sockets, GPT, IOMMU isolation, MSI and writable filesystem are still unimplemented. |
| Kernel heap | Implemented foundation | Static early arena plus bounded frame-backed growth arenas; empty undersized arenas are reclaimed at capacity. Ring 3 smoke validates growth and reclamation. |
| Virtual memory | Early x86_64 foundation | Four-level page-table inspection and 4 KiB map/unmap; failed mappings restore parent permissions; not a complete VM subsystem. |
| ELF64 Ring 3 launch | Experimental | Single-task launch and write syscall smoke test; no userspace scheduling or process reaper. QEMU Ring 3 smoke passes while kernel workers remain timer-preempted. |
| Scheduler | Experimental | Fixed-capacity round-robin policy with a 64-bit runnable set, 64 x86_64 task-context slots with 16 KiB frame-backed stacks and an unmapped 4 KiB lower guard page, dense TaskId-sorted context map with binary lookup, generic kernel-task creation, single-core PIT preemption, and task exit/reaping with FXSAVE/FXRSTOR. QEMU checks two independent MXCSR states, exits/reaps a worker, unmaps/frees/reuses its stack and context slot, validates Ring 3 launch alongside preempted kernel workers, and reports 32-sample scheduler/context/FPU dispatch TSC min/average/max (excluding assembly entry/IRET). No XSAVE/AVX state, SMP, or process scheduling. |
| Architecture-neutral CPU contract | In progress | x86_64 and AArch64 implementations; shared spinlock and paging operations use the facade. |
| AArch64 bring-up | Experimental | Separate UEFI first-stage image exercises production CPU primitives, EL1 vectors, hardware ASID allocate/release, and Generic Timer/GICv3 delivery; the AArch64 page-table tree is not wired into full-kernel boot. |
| RISC-V 64 | Experimental primitives | Isolated S-mode/SBI primitive checks only; no full-kernel backend or boot proof. |
| VFS, storage, networking, production IPC/capabilities | Not implemented | Roadmap only; no support claim. |
| SMP and IOMMU/DMA isolation | Not implemented | Requires per-CPU state, shootdowns, and device ownership. |

## Architecture support policy

- x86_64 is the only full FLX kernel target boot-validated today.
- AArch64 has a separate first-stage UEFI/QEMU bring-up image; it validates exception vectors, ASIDs, and a periodic timer, but does not boot the full kernel or establish full-target support.
- AArch64 runtime support claims require the dedicated QEMU smoke job to pass, including the controlled exception and periodic timer markers.
- RISC-V and other architectures remain planned until real architecture-specific entry, exception, timer, and QEMU boot tests exist.
- Generic policy code must not issue architecture-specific privileged instructions directly.
- Unsupported operations must fail explicitly; do not substitute no-op implementations.

## Roadmap

1. Keep x86_64 UEFI, paging, Ring 3, and CI regression coverage green.
2. Complete the architecture HAL and promote the AArch64 first-stage bring-up into a full-kernel UEFI boot path.
3. Integrate AArch64 exception vectors, Generic Timer, and GIC support with the full kernel and retain independent QEMU runtime tests.
4. Complete task/thread context lifecycle and safe address-space ownership before production preemption/SMP.
5. Add versioned syscall and capability-checked IPC contracts.
6. Add VFS, storage, networking, and a constrained driver model.
7. Introduce RISC-V only with an independently validated boot path.
8. Establish reproducible performance baselines before tuning.

Each stage must distinguish compile checks, boot checks, and runtime feature tests. See the [hybrid architecture document](design/hybrid-kernel-architecture.md) for acceptance criteria.
