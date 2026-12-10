//! Drivers subsystem for FLX Kernel.
//!
//! Provides platform drivers and a bounded PCI inventory with static driver matching.
//! PCI registry matches identify candidates only; individual drivers validate hardware state.

pub mod bus;
pub mod framework;
#[cfg(target_arch = "x86_64")]
pub mod io_apic;
pub mod keyboard;
#[cfg(target_arch = "x86_64")]
pub mod local_apic;
#[cfg(target_arch = "x86_64")]
pub mod pci;
pub mod pic;
pub mod pit;
#[cfg(target_arch = "x86_64")]
pub mod ps2_mouse;
#[cfg(target_arch = "x86_64")]
pub mod registry;
pub mod serial;
#[cfg(target_arch = "x86_64")]
pub mod virtio_block;
#[cfg(target_arch = "x86_64")]
pub mod virtio_modern;
#[cfg(target_arch = "x86_64")]
pub mod virtio_net;
#[cfg(target_arch = "x86_64")]
pub mod virtio_pci;
pub mod virtio_queue;
#[cfg(target_arch = "x86_64")]
pub mod virtio_rng;
