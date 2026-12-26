//! Minimal AArch64 EL0 syscall ABI.
//!
//! SVC #0 enters EL1. The syscall number is carried in x8 and the return value in x0.
//! This first ABI deliberately exposes only scalar, pointer-free queries until user-memory
//! validation and process lifetime management are implemented.
//!
//! ABI version 1:
//! - 0: SYS_ABI_VERSION -> 1
//! - 1: SYS_PAGE_SIZE   -> 4096
//! - 2: SYS_ARCH_ID     -> 2 (AArch64)
//! Unknown calls and non-zero SVC immediates return -ENOSYS.
//!
//! Copyright (c) 2026 Florynx Labs. SPDX-License-Identifier: MIT.

use super::trap::{ExceptionClass, TrapFrame};
#[cfg(test)]
use super::trap;

pub const SVC_IMMEDIATE: u16 = 0;
pub const SYS_ABI_VERSION: u64 = 0;
pub const SYS_PAGE_SIZE: u64 = 1;
pub const SYS_ARCH_ID: u64 = 2;

pub const ABI_VERSION: u64 = 1;
pub const ARCH_ID_AARCH64: u64 = 2;
pub const PAGE_SIZE: u64 = 4096;

const ENOSYS: i64 = -38;

/// Dispatch one user-originated AArch64 SVC.
///
/// Returns true only when the frame represents an EL0 SVC64 exception. A true
/// result means x0 contains either the syscall result or a negative errno encoded as u64.
/// The function never dereferences user pointers or performs privileged instructions.
pub fn dispatch(frame: &mut TrapFrame) -> bool {
    if !frame.is_from_user()
        || ExceptionClass::from(frame.exception_class()) != ExceptionClass::SupervisorCall
    {
        return false;
    }

    let immediate = (frame.esr & 0xffff) as u16;
    let number = frame.x[8];
    let result = if immediate != SVC_IMMEDIATE {
        ENOSYS as u64
    } else {
        match number {
            SYS_ABI_VERSION => ABI_VERSION,
            SYS_PAGE_SIZE => PAGE_SIZE,
            SYS_ARCH_ID => ARCH_ID_AARCH64,
            _ => ENOSYS as u64,
        }
    };

    frame.set_return_value(result);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user_svc(number: u64, immediate: u16) -> TrapFrame {
        let mut frame = TrapFrame {
            spsr: trap::spsr::EL0T,
            esr: ((trap::ec::SVC64 as u64) << 26) | immediate as u64,
            ..TrapFrame::default()
        };
        frame.x[8] = number;
        frame
    }

    #[test]
    fn returns_abi_version_in_x0() {
        let mut frame = user_svc(SYS_ABI_VERSION, SVC_IMMEDIATE);
        assert!(dispatch(&mut frame));
        assert_eq!(frame.x[0], ABI_VERSION);
    }

    #[test]
    fn returns_page_size_in_x0() {
        let mut frame = user_svc(SYS_PAGE_SIZE, SVC_IMMEDIATE);
        assert!(dispatch(&mut frame));
        assert_eq!(frame.x[0], PAGE_SIZE);
    }

    #[test]
    fn returns_architecture_id_in_x0() {
        let mut frame = user_svc(SYS_ARCH_ID, SVC_IMMEDIATE);
        assert!(dispatch(&mut frame));
        assert_eq!(frame.x[0], ARCH_ID_AARCH64);
    }

    #[test]
    fn unknown_syscall_returns_enosys() {
        let mut frame = user_svc(u64::MAX, SVC_IMMEDIATE);
        assert!(dispatch(&mut frame));
        assert_eq!(frame.x[0] as i64, ENOSYS);
    }

    #[test]
    fn nonzero_svc_immediate_returns_enosys() {
        let mut frame = user_svc(SYS_ABI_VERSION, 1);
        assert!(dispatch(&mut frame));
        assert_eq!(frame.x[0] as i64, ENOSYS);
    }

    #[test]
    fn kernel_origin_svc_is_not_dispatched() {
        let mut frame = user_svc(SYS_ABI_VERSION, SVC_IMMEDIATE);
        frame.spsr = trap::spsr::EL1H;
        assert!(!dispatch(&mut frame));
    }

    #[test]
    fn non_svc_exception_is_not_dispatched() {
        let mut frame = user_svc(SYS_ABI_VERSION, SVC_IMMEDIATE);
        frame.esr = (trap::ec::DABT_LOWER as u64) << 26;
        assert!(!dispatch(&mut frame));
    }

    #[test]
    fn argument_registers_are_preserved() {
        let mut frame = user_svc(SYS_PAGE_SIZE, SVC_IMMEDIATE);
        frame.x[1] = 0x1111;
        frame.x[2] = 0x2222;
        assert!(dispatch(&mut frame));
        assert_eq!(frame.x[0], PAGE_SIZE);
        assert_eq!(frame.x[1], 0x1111);
        assert_eq!(frame.x[2], 0x2222);
        assert_eq!(frame.x[8], SYS_PAGE_SIZE);
    }
}
