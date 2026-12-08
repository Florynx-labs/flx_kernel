//! PSCI calls for AArch64 power management and secondary CPU bring-up.
//!
//! The platform adapter must read the PSCI node's `method` property from the validated DTB
//! and call init_from_method before using any service.
//! Ported and adapted from vibeOS.
//! Copyright (c) 2026 Dimitri Fourny — SPDX-License-Identifier: MIT.
//! Upstream: https://github.com/DimitriFourny/vibeOS

use core::arch::asm;
use core::sync::atomic::{AtomicU8, Ordering};

const PSCI_VERSION: u64 = 0x8400_0000;
const PSCI_CPU_ON_64: u64 = 0xc400_0003;
const PSCI_SYSTEM_OFF: u64 = 0x8400_0008;
const PSCI_SYSTEM_RESET: u64 = 0x8400_0009;
const NONE: u8 = 0;
const HVC: u8 = 1;
const SMC: u8 = 2;
static CONDUIT: AtomicU8 = AtomicU8::new(NONE);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PsciError {
    NoConduit,
    NotSupported,
    InvalidParameters,
    Denied,
    AlreadyOn,
    OnPending,
    InternalFailure,
    NotPresent,
    Disabled,
    InvalidAddress,
    Unknown(i64),
}

fn decode_error(code: i64) -> PsciError {
    match code {
        -1 => PsciError::NotSupported, -2 => PsciError::InvalidParameters,
        -3 => PsciError::Denied, -4 => PsciError::AlreadyOn,
        -5 => PsciError::OnPending, -6 => PsciError::InternalFailure,
        -7 => PsciError::NotPresent, -8 => PsciError::Disabled,
        -9 => PsciError::InvalidAddress, other => PsciError::Unknown(other),
    }
}

/// Select the firmware conduit from the exact DTB `method` property bytes (`smc` or `hvc`).
pub fn init_from_method(method: &[u8]) -> bool {
    let method = method.split(|b| *b == 0).next().unwrap_or(method);
    let selected = if method == b"smc" { SMC } else if method == b"hvc" { HVC } else { NONE };
    CONDUIT.store(selected, Ordering::Release);
    selected != NONE
}

/// Discover the PSCI conduit from a validated DTB compatible node.
pub fn init_from_dtb(tree: &crate::boot::dtb::DeviceTree<'_>) -> bool {
    let method = tree.compatible_property("arm,psci-1.0", "method")
        .or_else(|| tree.compatible_property("arm,psci-0.2", "method"))
        .or_else(|| tree.compatible_property("arm,psci", "method"));
    method.is_some_and(init_from_method)
}

pub fn conduit_name() -> &'static str {
    match CONDUIT.load(Ordering::Acquire) { HVC => "hvc", SMC => "smc", _ => "none" }
}

#[cfg(target_arch = "aarch64")]
fn call(function: u64, arg1: u64, arg2: u64, arg3: u64) -> Result<i64, PsciError> {
    let mut result = function;
    match CONDUIT.load(Ordering::Acquire) {
        HVC => {
            // SAFETY: firmware conduit and SMCCC function IDs are supplied by the PSCI ABI.
            unsafe {
                asm!("hvc #0",
                    inout("x0") result, inout("x1") arg1 => _, inout("x2") arg2 => _, inout("x3") arg3 => _,
                    lateout("x4") _, lateout("x5") _, lateout("x6") _, lateout("x7") _,
                    lateout("x8") _, lateout("x9") _, lateout("x10") _, lateout("x11") _,
                    lateout("x12") _, lateout("x13") _, lateout("x14") _, lateout("x15") _,
                    lateout("x16") _, lateout("x17") _, options(nostack));
            }
        }
        SMC => {
            // SAFETY: firmware conduit and SMCCC function IDs are supplied by the PSCI ABI.
            unsafe {
                asm!("smc #0",
                    inout("x0") result, in("x1") arg1, in("x2") arg2, in("x3") arg3,
                    lateout("x4") _, lateout("x5") _, lateout("x6") _, lateout("x7") _,
                    lateout("x8") _, lateout("x9") _, lateout("x10") _, lateout("x11") _,
                    lateout("x12") _, lateout("x13") _, lateout("x14") _, lateout("x15") _,
                    lateout("x16") _, lateout("x17") _, options(nostack));
            }
        }
        _ => return Err(PsciError::NoConduit),
    }
    let signed = result as i64;
    if signed < 0 { Err(decode_error(signed)) } else { Ok(signed) }
}

#[cfg(not(target_arch = "aarch64"))]
fn call(_: u64, _: u64, _: u64, _: u64) -> Result<i64, PsciError> {
    Err(PsciError::NoConduit)
}

pub fn version() -> Result<(u16, u16), PsciError> {
    let value = call(PSCI_VERSION, 0, 0, 0)?;
    Ok(((value >> 16) as u16, value as u16))
}

/// Start a secondary CPU at a physical entry address with an opaque context pointer.
///
/// # Safety
/// entry must be a valid physical entry point for the firmware's CPU_ON contract; context must
/// remain valid until the secondary CPU consumes it. Caller must perform cache maintenance.
pub unsafe fn cpu_on(mpidr: u64, entry: u64, context: u64) -> Result<(), PsciError> {
    call(PSCI_CPU_ON_64, mpidr, entry, context).map(|_| ())
}

pub fn system_off() -> Result<(), PsciError> {
    call(PSCI_SYSTEM_OFF, 0, 0, 0).map(|_| ())
}
pub fn system_reset() -> Result<(), PsciError> {
    call(PSCI_SYSTEM_RESET, 0, 0, 0).map(|_| ())
}
