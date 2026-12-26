//! Host-side adapter for pure AArch64 exception and syscall ABI tests.

pub mod trap {
    pub use crate::aarch64_trap::*;
}

#[path = "../../../kernel/src/arch/aarch64/syscall.rs"]
pub mod syscall;
