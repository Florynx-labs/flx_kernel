//! Boot information and initialization structures.

pub mod dtb;
pub mod handoff;
pub mod info;

pub use info::KernelBootInfo;

#[cfg(target_arch = "aarch64")]
pub mod aarch64;
