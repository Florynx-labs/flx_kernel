//! Boot information and initialization structures.

pub mod info;
pub mod dtb;

pub use info::KernelBootInfo;

#[cfg(target_arch = "aarch64")]
pub mod aarch64;
