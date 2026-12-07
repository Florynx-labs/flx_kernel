//! Small, allocation-free network protocol building blocks.

pub mod arp;
#[cfg(target_arch = "x86_64")]
pub mod interface;
pub mod stack;
pub mod udp;
