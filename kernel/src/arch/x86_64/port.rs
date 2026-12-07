//! x86 Port I/O abstractions via inline assembly.

use core::marker::PhantomData;

/// An x86 I/O port for reading and writing hardware registers.
#[derive(Debug, Clone, Copy)]
pub struct Port<T> {
    port: u16,
    _phantom: PhantomData<T>,
}

impl<T> Port<T> {
    /// Creates a new I/O port representation at the given 16-bit address.
    pub const fn new(port: u16) -> Self {
        Self {
            port,
            _phantom: PhantomData,
        }
    }
}

impl Port<u8> {
    /// Reads a byte from the I/O port (`in al, dx`).
    ///
    /// # Safety
    /// Port I/O can have arbitrary hardware side effects.
    #[inline]
    pub unsafe fn read(&self) -> u8 {
        let value: u8;
        core::arch::asm!(
            "in al, dx",
            in("dx") self.port,
            out("al") value,
            // Do not declare `nomem`: callers use port writes to publish device-visible state,
            // so the compiler must not move ordinary memory accesses across the I/O operation.
            options(nostack, preserves_flags)
        );
        value
    }

    /// Writes a byte to the I/O port (`out dx, al`).
    ///
    /// # Safety
    /// Port I/O can have arbitrary hardware side effects.
    #[inline]
    pub unsafe fn write(&mut self, value: u8) {
        core::arch::asm!(
            "out dx, al",
            in("dx") self.port,
            in("al") value,
            options(nostack, preserves_flags)
        );
    }
}

impl Port<u16> {
    /// Reads a 16-bit value from an I/O port (`in ax, dx`).
    ///
    /// # Safety
    /// Port I/O can have arbitrary hardware side effects.
    #[inline]
    pub unsafe fn read(&self) -> u16 {
        let value: u16;
        core::arch::asm!(
            "in ax, dx",
            in("dx") self.port,
            out("ax") value,
            options(nostack, preserves_flags)
        );
        value
    }

    /// Writes a 16-bit value to an I/O port (`out dx, ax`).
    ///
    /// # Safety
    /// Port I/O can have arbitrary hardware side effects.
    #[inline]
    pub unsafe fn write(&mut self, value: u16) {
        core::arch::asm!(
            "out dx, ax",
            in("dx") self.port,
            in("ax") value,
            options(nostack, preserves_flags)
        );
    }
}

impl Port<u32> {
    /// Reads a 32-bit value from an I/O port (`in eax, dx`).
    ///
    /// # Safety
    /// Port I/O can have arbitrary hardware side effects.
    #[inline]
    pub unsafe fn read(&self) -> u32 {
        let value: u32;
        core::arch::asm!(
            "in eax, dx",
            in("dx") self.port,
            out("eax") value,
            options(nostack, preserves_flags)
        );
        value
    }

    /// Writes a 32-bit value to an I/O port (`out dx, eax`).
    ///
    /// # Safety
    /// Port I/O can have arbitrary hardware side effects.
    #[inline]
    pub unsafe fn write(&mut self, value: u32) {
        core::arch::asm!(
            "out dx, eax",
            in("dx") self.port,
            in("eax") value,
            options(nostack, preserves_flags)
        );
    }
}
