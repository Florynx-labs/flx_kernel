//! x86_64 CPU low-level controls and hardware identification.

use core::arch::x86_64::{__cpuid, __cpuid_count};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FpuInitError {
    MissingFxsr,
    MissingSse2,
}

/// Enables the architectural state required by FXSAVE/FXRSTOR and initializes x87/SSE state.
///
/// The current kernel is built for the x86_64 baseline (SSE2, no AVX state). Context switches
/// use the 512-byte FXSAVE format until XSAVE feature negotiation is implemented.
pub fn init_fpu() -> Result<(), FpuInitError> {
    let features = __cpuid(1);
    const FXSR: u32 = 1 << 24;
    const SSE2: u32 = 1 << 26;
    if features.edx & FXSR == 0 {
        return Err(FpuInitError::MissingFxsr);
    }
    if features.edx & SSE2 == 0 {
        return Err(FpuInitError::MissingSse2);
    }

    let mut cr0: u64;
    let mut cr4: u64;
    // SAFETY: This is early single-core privileged initialization with local interrupts off.
    unsafe {
        core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
        cr0 |= (1 << 1) | (1 << 5); // MP, NE
        cr0 &= !((1 << 2) | (1 << 3)); // EM, TS
        core::arch::asm!("mov cr0, {}", in(reg) cr0, options(nomem, nostack, preserves_flags));

        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
        cr4 |= (1 << 9) | (1 << 10); // OSFXSR, OSXMMEXCPT
        core::arch::asm!("mov cr4, {}", in(reg) cr4, options(nomem, nostack, preserves_flags));
        core::arch::asm!("fninit", options(nomem, nostack));
        let mxcsr = 0x1f80u32;
        core::arch::asm!("ldmxcsr [{}]", in(reg) &mxcsr, options(nostack, preserves_flags));
    }
    Ok(())
}

/// CPU vendor string (12 ASCII characters).
#[derive(Debug, Clone, Copy)]
pub struct CpuVendor {
    bytes: [u8; 12],
}

impl CpuVendor {
    /// Returns the vendor string as a UTF-8 string slice.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes).unwrap_or("Unknown")
    }
}

/// Identifies the CPU vendor using CPUID leaf 0.
pub fn get_cpu_vendor() -> CpuVendor {
    // Leaf 0: Highest Function Parameter and Manufacturer ID.
    // SAFETY: CPUID instruction is always available on x86_64 and has no side effects.
    // The `unsafe` block is required by the std API on stable Rust but contains no UB.
    #[allow(unused_unsafe)]
    let result = unsafe { __cpuid(0) };

    let mut bytes = [0u8; 12];
    // EBX contains first 4 bytes
    bytes[0..4].copy_from_slice(&result.ebx.to_le_bytes());
    // EDX contains middle 4 bytes
    bytes[4..8].copy_from_slice(&result.edx.to_le_bytes());
    // ECX contains last 4 bytes
    bytes[8..12].copy_from_slice(&result.ecx.to_le_bytes());

    CpuVendor { bytes }
}

/// Disables maskable CPU interrupts on the current core (`cli`).
#[inline]
pub fn disable_interrupts() {
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack));
    }
}

/// Enables maskable CPU interrupts on the current core (`sti`).
#[inline]
pub fn enable_interrupts() {
    unsafe {
        core::arch::asm!("sti", options(nomem, nostack));
    }
}

/// Returns `true` if maskable interrupts are currently enabled (RFLAGS.IF).
#[inline]
pub fn interrupts_enabled() -> bool {
    let flags: u64;
    // SAFETY: `pushfq; pop` only reads RFLAGS. It uses the stack, so no `nostack` option.
    unsafe {
        core::arch::asm!("pushfq", "pop {}", out(reg) flags, options(nomem, preserves_flags));
    }
    flags & (1 << 9) != 0
}

/// Reads CR2 (faulting virtual address after a page fault).
#[inline]
pub fn read_cr2() -> u64 {
    let value: u64;
    // SAFETY: Reading CR2 has no side effects.
    unsafe {
        core::arch::asm!("mov {}, cr2", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Reads the timestamp counter with ordering fences on both sides.
///
/// Used for scheduler bring-up measurements; the returned unit is TSC ticks, not nanoseconds.
#[inline]
pub fn read_tsc() -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: RDTSC is available on x86_64; LFENCE orders the observation without memory access.
    unsafe {
        core::arch::asm!(
            "lfence",
            "rdtsc",
            "lfence",
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags)
        );
    }
    ((high as u64) << 32) | low as u64
}

/// Returns the nominal TSC frequency when CPUID leaf 0x15 fully enumerates it.
///
/// No guessed clock rate is used: virtual machines and some processors do not expose enough
/// data, in which case callers should keep reporting raw TSC ticks.
pub fn tsc_frequency_hz() -> Option<u64> {
    if __cpuid(0).eax < 0x15 {
        return None;
    }
    let ratio = __cpuid_count(0x15, 0);
    let denominator = ratio.eax as u64;
    let numerator = ratio.ebx as u64;
    let crystal_hz = ratio.ecx as u64;
    if denominator == 0 || numerator == 0 || crystal_hz == 0 {
        return None;
    }
    let frequency = crystal_hz.checked_mul(numerator)? / denominator;
    (frequency != 0).then_some(frequency)
}

/// Converts TSC ticks to microseconds without requiring a potentially overflowing wide product.
pub fn tsc_ticks_to_micros(ticks: u64, frequency_hz: u64) -> Option<u64> {
    if frequency_hz == 0 {
        return None;
    }
    let whole_seconds = ticks / frequency_hz;
    let fractional_ticks = ticks % frequency_hz;
    whole_seconds
        .checked_mul(1_000_000)?
        .checked_add(fractional_ticks.checked_mul(1_000_000)? / frequency_hz)
}

/// Puts the CPU into a low-power halt state until the next interrupt arrives (`hlt`).
#[inline]
pub fn halt() {
    unsafe {
        core::arch::asm!("hlt", options(nomem, nostack));
    }
}

/// Halts the CPU indefinitely in a safe low-power loop.
pub fn halt_loop() -> ! {
    loop {
        halt();
    }
}

/// Native x86_64 implementation of the architecture-neutral CPU contract.
#[cfg(target_arch = "x86_64")]
pub struct X86_64;

#[cfg(target_arch = "x86_64")]

impl crate::arch::interface::CpuArchitecture for X86_64 {
    const NAME: &'static str = "x86_64";

    fn disable_interrupts() {
        disable_interrupts();
    }
    fn enable_interrupts() {
        enable_interrupts();
    }
    fn interrupts_enabled() -> bool {
        interrupts_enabled()
    }

    fn logical_cpu_id() -> u64 {
        // CPUID leaf 1 EBX[31:24] reports the initial APIC ID on supported x86 CPUs.
        // This is sufficient for the current single-package bring-up; topology discovery
        // and x2APIC IDs will be added with the SMP/APIC milestone.
        let result = __cpuid(1);
        ((result.ebx >> 24) & 0xff) as u64
    }

    fn wait_for_interrupt() {
        halt();
    }

    fn halt_forever() -> ! {
        halt_loop()
    }

    fn nx_enabled() -> bool {
        const CPUID_NX: u32 = 1 << 20;
        // SAFETY: CPUID is available on x86_64 and these leaves are side-effect free.
        let max = __cpuid(0x8000_0000).eax;
        if max < 0x8000_0001 {
            return false;
        }
        let features = __cpuid(0x8000_0001);
        if features.edx & CPUID_NX == 0 {
            return false;
        }
        let low: u32;
        let high: u32;
        // SAFETY: EFER is readable at CPL0; kernel runs privileged.
        unsafe {
            core::arch::asm!("rdmsr", in("ecx") 0xC000_0080u32,
                out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
        }
        (((high as u64) << 32) | low as u64) & (1 << 11) != 0
    }

    fn current_address_space_root() -> u64 {
        let root: u64;
        // SAFETY: Reading CR3 is a privileged, side-effect-free register read.
        unsafe {
            core::arch::asm!("mov {}, cr3", out(reg) root, options(nomem, nostack, preserves_flags));
        }
        root & 0x000f_ffff_ffff_f000
    }

    unsafe fn invalidate_tlb_page(address: u64) {
        // SAFETY: The caller guarantees the active translation context and shootdown protocol.
        unsafe {
            core::arch::asm!("invlpg [{}]", in(reg) address, options(nostack, preserves_flags));
        }
    }

    unsafe fn activate_address_space(root_phys: u64) {
        assert_eq!(root_phys & 0xfff, 0, "CR3 root must be 4 KiB aligned");
        // SAFETY: upheld by the trait caller's contract.
        unsafe {
            core::arch::asm!("mov cr3, {}", in(reg) root_phys, options(nostack, preserves_flags));
        }
    }

    unsafe fn invalidate_tlb_all() {
        // Reloading CR3 flushes non-global translations when PCID is not enabled.
        // Global mappings are intentionally retained; use INVPCID when PCID support lands.
        let root: u64;
        unsafe {
            core::arch::asm!("mov {}, cr3", out(reg) root, options(nomem, nostack, preserves_flags));
            core::arch::asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags));
        }
    }
}

/// Architectural capabilities enumerated without enabling optional state.
///
/// AVX/AVX-512 are reported only when both the CPU and OS-enabled XCR0 state support them.
/// FLX's current task switcher remains FXSAVE-only and must not execute AVX-family code until
/// an XSAVE/XRSTOR context implementation is integrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuFeatures {
    pub apic: bool,
    pub x2apic: bool,
    pub fxsr: bool,
    pub sse2: bool,
    pub xsave: bool,
    pub avx_state_enabled: bool,
    pub avx512_state_enabled: bool,
    pub nx: bool,
    pub invariant_tsc: bool,
    pub physical_address_bits: u8,
    pub virtual_address_bits: u8,
}

impl CpuFeatures {
    /// Detect CPU and OS-managed execution-state capabilities.
    pub fn detect() -> Self {
        let basic_max = __cpuid(0).eax;
        let leaf1 = __cpuid(1);
        let ext_max = __cpuid(0x8000_0000).eax;
        let ext1_edx = if ext_max >= 0x8000_0001 {
            __cpuid(0x8000_0001).edx
        } else {
            0
        };
        let ext7_edx = if ext_max >= 0x8000_0007 {
            __cpuid(0x8000_0007).edx
        } else {
            0
        };
        let addr = if ext_max >= 0x8000_0008 {
            __cpuid(0x8000_0008).eax
        } else {
            0
        };
        let osxsave = leaf1.ecx & (1 << 27) != 0;
        let xsave = leaf1.ecx & (1 << 26) != 0;
        let xcr0 = if osxsave {
            let low: u32;
            let high: u32;
            // SAFETY: XGETBV is executed only when CPUID reports OSXSAVE.
            unsafe {
                core::arch::asm!("xgetbv", in("ecx") 0u32, out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
            }
            ((high as u64) << 32) | low as u64
        } else {
            0
        };
        let avx_state_enabled =
            xsave && osxsave && leaf1.ecx & (1 << 28) != 0 && xcr0 & 0b110 == 0b110;
        let avx512_state_enabled = avx_state_enabled
            && xcr0 & 0b1110_0111 == 0b1110_0111
            && basic_max >= 7
            && __cpuid_count(7, 0).ebx & (1 << 16) != 0;
        Self {
            apic: leaf1.edx & (1 << 9) != 0,
            x2apic: leaf1.ecx & (1 << 21) != 0,
            fxsr: leaf1.edx & (1 << 24) != 0,
            sse2: leaf1.edx & (1 << 26) != 0,
            xsave,
            avx_state_enabled,
            avx512_state_enabled,
            nx: ext1_edx & (1 << 20) != 0,
            invariant_tsc: ext7_edx & (1 << 8) != 0,
            physical_address_bits: (addr & 0xff) as u8,
            virtual_address_bits: ((addr >> 8) & 0xff) as u8,
        }
    }
}
