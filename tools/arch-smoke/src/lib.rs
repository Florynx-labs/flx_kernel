#![no_std]

// Compile the exact kernel architecture modules in isolation. The aliases reproduce the
// crate::arch paths used by the real kernel while keeping #[path] rooted at this file.
#[path = "../../../kernel/src/arch/interface.rs"]
pub mod interface;

#[path = "../../../kernel/src/arch/aarch64/mod.rs"]
pub mod aarch64;

pub mod arch {
    pub use crate::aarch64;
    pub use crate::interface;

    #[inline]
    pub fn local_interrupts_enabled() -> bool {
        <aarch64::AArch64 as interface::CpuArchitecture>::interrupts_enabled()
    }
    #[inline]
    pub fn disable_local_interrupts() {
        <aarch64::AArch64 as interface::CpuArchitecture>::disable_interrupts()
    }
    #[inline]
    pub fn enable_local_interrupts() {
        <aarch64::AArch64 as interface::CpuArchitecture>::enable_interrupts()
    }
}

// Compile the real shared spinlock against the AArch64 implementation. This catches
// accidental x86-only dependencies in common synchronization code.
#[path = "../../../kernel/src/sync/spinlock.rs"]
pub mod spinlock;

// Keep architecture-only state modules in the compile-smoke crate so CI checks the exact
// production sources rather than a parallel reimplementation.
#[path = "../../../kernel/src/arch/aarch64/mmu.rs"]
pub mod mmu;
#[path = "../../../kernel/src/arch/aarch64/context.rs"]
pub mod context;
#[path = "../../../kernel/src/arch/aarch64/fpu.rs"]
pub mod fpu;
#[path = "../../../kernel/src/arch/aarch64/psci.rs"]
pub mod psci;

#[path = "../../../kernel/src/boot/dtb.rs"]
pub mod dtb;
pub mod boot {
    pub use crate::dtb;
}
#[path = "../../../kernel/src/arch/aarch64/gicv2.rs"]
pub mod gicv2;

pub mod sync {
    pub use crate::spinlock::Spinlock;
}
pub mod mm {
    #[path = "../../../../kernel/src/mm/mapper.rs"]
    pub mod mapper;
    #[path = "../../../../kernel/src/mm/frame.rs"]
    pub mod frame;
}
