//! Generic Interrupt Controller v2 backend.
//!
//! Adapted from the vibeOS GICv2 register model and reduced to a dependency-free, DTB-addressed
//! driver. The platform layer must map the distributor and CPU interface as Device memory.
//! Copyright (c) 2026 Dimitri Fourny — SPDX-License-Identifier: MIT.
//! Upstream: https://github.com/DimitriFourny/vibeOS

use core::ptr::{read_volatile, write_volatile};

const GICD_CTLR: usize = 0x000;
const GICD_IGROUPR: usize = 0x080;
const GICD_ISENABLER: usize = 0x100;
const GICD_ICENABLER: usize = 0x180;
const GICD_ICPENDR: usize = 0x280;
const GICD_IPRIORITYR: usize = 0x400;
const GICC_CTLR: usize = 0x000;
const GICC_PMR: usize = 0x004;
const GICC_BPR: usize = 0x008;
const GICC_IAR: usize = 0x00c;
const GICC_EOIR: usize = 0x010;
const MAX_INTERRUPT_ID: u32 = 1020;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidBase,
    InvalidInterruptId,
    NotInitialized,
}

#[derive(Clone, Copy, Debug)]
pub struct GicV2 {
    distributor: usize,
    cpu_interface: usize,
}

impl GicV2 {
    /// Construct from the physical bases decoded from the GIC DTB `reg` property.
    ///
    /// # Safety
    /// Both addresses must be mapped as Device memory and remain mapped while this handle lives.
    pub unsafe fn from_mapped_bases(
        distributor: usize,
        cpu_interface: usize,
    ) -> Result<Self, Error> {
        if distributor == 0 || cpu_interface == 0 {
            return Err(Error::InvalidBase);
        }
        Ok(Self {
            distributor,
            cpu_interface,
        })
    }

    #[inline]
    unsafe fn read(base: usize, offset: usize) -> u32 {
        // SAFETY: caller supplies an in-range GIC register offset on a mapped device region.
        unsafe { read_volatile((base + offset) as *const u32) }
    }

    #[inline]
    unsafe fn write(base: usize, offset: usize, value: u32) {
        // SAFETY: caller supplies an in-range GIC register offset on a mapped device region.
        unsafe { write_volatile((base + offset) as *mut u32, value) }
    }

    /// Initialize distributor and local CPU interface. Group 1 is used for non-secure IRQs.
    ///
    /// # Safety
    /// Must execute at a privilege level permitted to access the GICv2 registers; no other
    /// software component may concurrently configure this GIC instance.
    pub unsafe fn initialize(&self) {
        unsafe {
            Self::write(self.distributor, GICD_CTLR, 0);
            core::arch::asm!("dsb sy", options(nostack, preserves_flags));
            // Configure all implemented interrupts as Group 1 (non-secure).
            for bank in 0..32 {
                Self::write(self.distributor, GICD_IGROUPR + bank * 4, u32::MAX);
            }
            Self::write(self.distributor, GICD_CTLR, 1);
            Self::write(self.cpu_interface, GICC_PMR, 0xff);
            Self::write(self.cpu_interface, GICC_BPR, 0);
            Self::write(self.cpu_interface, GICC_CTLR, 1);
            core::arch::asm!("dsb sy", "isb", options(nostack, preserves_flags));
        }
    }

    /// Enable a PPI/SPI interrupt ID and set its priority.
    ///
    /// # Safety
    /// The distributor must be initialized and the ID must be implemented by this GIC.
    pub unsafe fn enable_interrupt(&self, id: u32, priority: u8) -> Result<(), Error> {
        if id >= MAX_INTERRUPT_ID {
            return Err(Error::InvalidInterruptId);
        }
        let bank = (id / 32) as usize;
        let bit = 1u32 << (id % 32);
        unsafe {
            Self::write(
                self.distributor,
                GICD_IGROUPR + bank * 4,
                Self::read(self.distributor, GICD_IGROUPR + bank * 4) | bit,
            );
            let priority_address = self.distributor + GICD_IPRIORITYR + id as usize;
            write_volatile(priority_address as *mut u8, priority);
            Self::write(self.distributor, GICD_ISENABLER + bank * 4, bit);
            core::arch::asm!("dsb sy", "isb", options(nostack, preserves_flags));
        }
        Ok(())
    }

    /// Disable and clear a pending interrupt.
    ///
    /// # Safety
    /// The distributor must be initialized.
    pub unsafe fn disable_interrupt(&self, id: u32) -> Result<(), Error> {
        if id >= MAX_INTERRUPT_ID {
            return Err(Error::InvalidInterruptId);
        }
        let bank = (id / 32) as usize;
        let bit = 1u32 << (id % 32);
        unsafe {
            Self::write(self.distributor, GICD_ICENABLER + bank * 4, bit);
            Self::write(self.distributor, GICD_ICPENDR + bank * 4, bit);
            core::arch::asm!("dsb sy", options(nostack, preserves_flags));
        }
        Ok(())
    }

    /// Acknowledge the highest-priority pending interrupt.
    ///
    /// # Safety
    /// The CPU interface must be initialized and this must run in the IRQ handler.
    pub unsafe fn acknowledge(&self) -> u32 {
        unsafe { Self::read(self.cpu_interface, GICC_IAR) }
    }

    /// Signal end-of-interrupt using the raw token returned by acknowledge.
    ///
    /// # Safety
    /// token must be the unmodified active token returned by this CPU interface.
    pub unsafe fn end_interrupt(&self, token: u32) {
        unsafe {
            Self::write(self.cpu_interface, GICC_EOIR, token);
            core::arch::asm!("dsb sy", "isb", options(nostack, preserves_flags));
        }
    }

    pub fn interrupt_id(token: u32) -> u32 {
        token & 0x3ff
    }
    pub fn is_spurious(token: u32) -> bool {
        Self::interrupt_id(token) >= 1020
    }
}
