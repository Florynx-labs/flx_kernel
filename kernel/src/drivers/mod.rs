//! Drivers subsystem for FLX Kernel.
//!
//! Provides platform drivers and a bounded PCI inventory with static driver matching.
//! PCI registry matches identify candidates only; individual drivers validate hardware state.

pub mod keyboard;
pub mod bus;
#[cfg(target_arch = "x86_64")]
pub mod local_apic;
#[cfg(target_arch = "x86_64")]
pub mod io_apic;
#[cfg(target_arch = "x86_64")]
pub mod ps2_mouse;
pub mod pic;
#[cfg(target_arch = "x86_64")]
pub mod pci;
#[cfg(target_arch = "x86_64")]
pub mod registry;
#[cfg(target_arch = "x86_64")]
pub mod virtio_rng;
#[cfg(target_arch = "x86_64")]
pub mod virtio_block;
#[cfg(target_arch = "x86_64")]
pub mod virtio_net;
pub mod pit;
pub mod serial;
pub mod virtio_queue;
