//! Architecture-neutral representation of the AArch64 exception frame.
//!
//! The layout follows the pinned vibeOS TrapFrame ABI and is intended to become the single
//! contract shared by exception-entry assembly, syscall dispatch and the scheduler.
//! Copyright (c) 2026 Dimitri Fourny — SPDX-License-Identifier: MIT.
//! Upstream reference: https://github.com/DimitriFourny/vibeOS
//! Upstream revision: 95012b38d239eb24bb902412b7308bf8873d0edc
//! Adaptation: Florynx Labs, for FLX Kernel.
//!
//! This module is deliberately free of privileged instructions so the ABI and decoding rules
//! can be tested on the host and is consumed directly by the AArch64 entry/return path.

/// Saved AArch64 general-purpose and exception state.
///
/// Field order is the assembly ABI: x0..x30, SP_EL0, ELR_EL1, SPSR_EL1, ESR_EL1, FAR_EL1.
/// Keep this structure 16-byte aligned in size and update the matching assembly offsets
/// together with any layout change.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrapFrame {
    /// x0..x30 (x30 is LR).
    pub x: [u64; 31],
    /// User stack pointer saved from SP_EL0.
    pub sp_el0: u64,
    /// Exception return address (ELR_EL1).
    pub elr: u64,
    /// Saved processor state (SPSR_EL1).
    pub spsr: u64,
    /// Exception syndrome (ESR_EL1).
    pub esr: u64,
    /// Fault virtual address (FAR_EL1).
    pub far: u64,
}

/// Size of the exception frame consumed by the AArch64 entry/return assembly.
pub const TRAP_FRAME_SIZE: usize = core::mem::size_of::<TrapFrame>();
const _: () = assert!(TRAP_FRAME_SIZE == 288);
const _: () = assert!(TRAP_FRAME_SIZE % 16 == 0);
const _: () = assert!(core::mem::offset_of!(TrapFrame, x) == 0);
const _: () = assert!(core::mem::offset_of!(TrapFrame, sp_el0) == 248);
const _: () = assert!(core::mem::offset_of!(TrapFrame, elr) == 256);
const _: () = assert!(core::mem::offset_of!(TrapFrame, spsr) == 264);
const _: () = assert!(core::mem::offset_of!(TrapFrame, esr) == 272);
const _: () = assert!(core::mem::offset_of!(TrapFrame, far) == 280);

/// SPSR mode values used by the AArch64 exception ABI.
pub mod spsr {
    /// EL0t: return to unprivileged EL0 using SP_EL0.
    pub const EL0T: u64 = 0b0000;
    /// EL1t: return to EL1 using SP_EL0.
    pub const EL1T: u64 = 0b0100;
    /// EL1h: return to EL1 using SP_EL1.
    pub const EL1H: u64 = 0b0101;
    pub const MODE_MASK: u64 = 0b1111;
}

/// ESR_EL1 exception class values used by the first syscall/fault ABI.
pub mod ec {
    pub const UNKNOWN: u8 = 0x00;
    pub const WFX: u8 = 0x01;
    pub const FP_ACCESS: u8 = 0x07;
    pub const ILLEGAL_STATE: u8 = 0x0e;
    pub const SVC64: u8 = 0x15;
    pub const SYSREG: u8 = 0x18;
    pub const IABT_LOWER: u8 = 0x20;
    pub const IABT_SAME: u8 = 0x21;
    pub const PC_ALIGN: u8 = 0x22;
    pub const DABT_LOWER: u8 = 0x24;
    pub const DABT_SAME: u8 = 0x25;
    pub const SP_ALIGN: u8 = 0x26;
    pub const SERROR: u8 = 0x2f;
    pub const BRK64: u8 = 0x3c;
}

/// Decoded architectural exception class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExceptionClass {
    Unknown,
    Wfx,
    FloatingPointAccess,
    IllegalState,
    SupervisorCall,
    SystemRegister,
    InstructionAbortLower,
    InstructionAbortSame,
    PcAlignment,
    DataAbortLower,
    DataAbortSame,
    StackAlignment,
    SError,
    Breakpoint,
    Other(u8),
}

impl From<u8> for ExceptionClass {
    fn from(value: u8) -> Self {
        match value {
            ec::UNKNOWN => Self::Unknown,
            ec::WFX => Self::Wfx,
            ec::FP_ACCESS => Self::FloatingPointAccess,
            ec::ILLEGAL_STATE => Self::IllegalState,
            ec::SVC64 => Self::SupervisorCall,
            ec::SYSREG => Self::SystemRegister,
            ec::IABT_LOWER => Self::InstructionAbortLower,
            ec::IABT_SAME => Self::InstructionAbortSame,
            ec::PC_ALIGN => Self::PcAlignment,
            ec::DABT_LOWER => Self::DataAbortLower,
            ec::DABT_SAME => Self::DataAbortSame,
            ec::SP_ALIGN => Self::StackAlignment,
            ec::SERROR => Self::SError,
            ec::BRK64 => Self::Breakpoint,
            other => Self::Other(other),
        }
    }
}

impl TrapFrame {
    /// Returns the ESR_EL1 exception class.
    pub const fn exception_class(&self) -> u8 {
        ((self.esr >> 26) & 0x3f) as u8
    }

    /// Returns true only when the saved context returns to EL0t.
    pub const fn is_from_user(&self) -> bool {
        self.spsr & spsr::MODE_MASK == spsr::EL0T
    }

    /// Sets the saved x0 return register (used by the syscall ABI).
    pub fn set_return_value(&mut self, value: u64) {
        self.x[0] = value;
    }
}

/// Decoded instruction/data abort details from ESR_EL1 and FAR_EL1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultInfo {
    pub class: ExceptionClass,
    pub address: u64,
    pub is_write: bool,
    /// DFSC/IFSC fault status code, including translation/access/permission level bits.
    pub status: u8,
}

impl FaultInfo {
    pub fn from_frame(frame: &TrapFrame) -> Self {
        let class = ExceptionClass::from(frame.exception_class());
        let iss = frame.esr & 0x01ff_ffff;
        let is_data = matches!(
            class,
            ExceptionClass::DataAbortLower | ExceptionClass::DataAbortSame
        );
        Self {
            class,
            address: frame.far,
            is_write: is_data && (iss & (1 << 6)) != 0,
            status: (iss & 0x3f) as u8,
        }
    }

    pub const fn is_translation_fault(&self) -> bool {
        self.status >> 2 == 0b0001
    }

    pub const fn is_access_flag_fault(&self) -> bool {
        self.status >> 2 == 0b0010
    }

    pub const fn is_permission_fault(&self) -> bool {
        self.status >> 2 == 0b0011
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_layout_matches_aarch64_assembly_abi() {
        assert_eq!(TRAP_FRAME_SIZE, 288);
        assert_eq!(TRAP_FRAME_SIZE % 16, 0);
        assert_eq!(core::mem::offset_of!(TrapFrame, sp_el0), 248);
        assert_eq!(core::mem::offset_of!(TrapFrame, elr), 256);
        assert_eq!(core::mem::offset_of!(TrapFrame, spsr), 264);
        assert_eq!(core::mem::offset_of!(TrapFrame, esr), 272);
        assert_eq!(core::mem::offset_of!(TrapFrame, far), 280);
        assert_eq!(core::mem::align_of::<TrapFrame>(), 8);
    }

    #[test]
    fn user_frame_initializes_registers_and_return_state() {
        let mut frame = TrapFrame {
            sp_el0: 0x8000,
            elr: 0x4000,
            spsr: spsr::EL0T,
            ..TrapFrame::default()
        };
        frame.set_return_value(0x1234);
        assert_eq!(frame.x[0], 0x1234);
        assert!(frame.is_from_user());
        assert_eq!(frame.sp_el0, 0x8000);
        assert_eq!(frame.elr, 0x4000);
    }

    #[test]
    fn kernel_modes_are_not_misclassified_as_user() {
        for mode in [spsr::EL1T, spsr::EL1H] {
            let frame = TrapFrame { spsr: mode, ..TrapFrame::default() };
            assert!(!frame.is_from_user());
        }
    }

    #[test]
    fn decodes_svc_and_unknown_exception_classes() {
        let svc = TrapFrame { esr: (ec::SVC64 as u64) << 26, ..TrapFrame::default() };
        assert_eq!(ExceptionClass::from(svc.exception_class()), ExceptionClass::SupervisorCall);
        let other = TrapFrame { esr: 0x3f << 26, ..TrapFrame::default() };
        assert_eq!(ExceptionClass::from(other.exception_class()), ExceptionClass::Other(0x3f));
    }

    #[test]
    fn decodes_data_abort_write_and_fault_status() {
        let frame = TrapFrame {
            esr: ((ec::DABT_LOWER as u64) << 26) | (1 << 6) | 0b001101,
            far: 0xdead_0000,
            ..TrapFrame::default()
        };
        let fault = FaultInfo::from_frame(&frame);
        assert_eq!(fault.class, ExceptionClass::DataAbortLower);
        assert_eq!(fault.address, 0xdead_0000);
        assert!(fault.is_write);
        assert!(fault.is_permission_fault());
    }

    #[test]
    fn instruction_abort_never_reports_a_data_write() {
        let frame = TrapFrame {
            esr: ((ec::IABT_LOWER as u64) << 26) | (1 << 6) | 0b000101,
            far: 0x4000,
            ..TrapFrame::default()
        };
        let fault = FaultInfo::from_frame(&frame);
        assert!(!fault.is_write);
        assert!(fault.is_translation_fault());
    }
}
