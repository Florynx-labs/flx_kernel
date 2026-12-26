//! x2APIC local interrupt-controller bring-up using architectural MSRs.
//!
//! This stage validates local interrupts and provides the x2APIC EOI path for external
//! IO-APIC routes. Legacy PIC routing remains available as the fallback.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::arch::x86_64::interrupts::{register_handler, InterruptFrame};

const IA32_APIC_BASE: u32 = 0x1b;
const IA32_X2APIC_ID: u32 = 0x802;
const IA32_X2APIC_SVR: u32 = 0x80f;
const IA32_X2APIC_EOI: u32 = 0x80b;
const IA32_X2APIC_LVT_TIMER: u32 = 0x832;
const IA32_X2APIC_INITIAL_COUNT: u32 = 0x838;
const IA32_X2APIC_CURRENT_COUNT: u32 = 0x839;
const IA32_X2APIC_DIVIDE_CONFIG: u32 = 0x83e;
const IA32_X2APIC_SELF_IPI: u32 = 0x83f;
const APIC_ENABLED: u64 = 1 << 11;
const X2APIC_ENABLED: u64 = 1 << 10;
const SOFTWARE_ENABLE: u32 = 1 << 8;
const SPURIOUS_VECTOR: u8 = 0xff;
// 0xF1 is reserved by the scheduler's task-exit interrupt.
const SELF_IPI_VECTOR: u8 = 0xf2;
const TIMER_VECTOR: u8 = 0xf3;
const TIMER_PERIODIC: u32 = 1 << 17;
const TIMER_MASKED: u32 = 1 << 16;
const PIT_CALIBRATION_TICKS: u64 = 10;
const TIMER_TEST_TICKS: u64 = 10;
const WAIT_SPIN_LIMIT: u64 = 500_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalApicError {
    Unsupported,
    MsrReadbackFailed,
    NotInitialized,
    TimerUnavailable,
    TimerTimeout,
    IoApicDestinationOutOfRange,
}

static INITIALIZED: AtomicBool = AtomicBool::new(false);
static SELF_IPI_COUNT: AtomicU64 = AtomicU64::new(0);
static TIMER_TICK_COUNT: AtomicU64 = AtomicU64::new(0);

/// Enables x2APIC mode and installs the local software-interrupt handler.
///
/// The legacy PIC is not masked or remapped by this routine.
pub fn init_x2apic() -> Result<(), LocalApicError> {
    // CPUID is available in long mode and has no side effects.
    let features = core::arch::x86_64::__cpuid(1);
    if features.edx & (1 << 9) == 0 || features.ecx & (1 << 21) == 0 {
        return Err(LocalApicError::Unsupported);
    }

    // SAFETY: APIC base is a privileged architectural MSR; this kernel runs at CPL0.
    let mut apic_base = unsafe { read_msr(IA32_APIC_BASE) };
    apic_base |= APIC_ENABLED | X2APIC_ENABLED;
    // SAFETY: The CPU advertised x2APIC, and this preserves firmware base/BSP bits.
    unsafe { write_msr(IA32_APIC_BASE, apic_base) };
    // SAFETY: Read back the same architectural MSR immediately after programming it.
    if unsafe { read_msr(IA32_APIC_BASE) } & (APIC_ENABLED | X2APIC_ENABLED)
        != (APIC_ENABLED | X2APIC_ENABLED)
    {
        return Err(LocalApicError::MsrReadbackFailed);
    }

    let svr = SOFTWARE_ENABLE as u64 | SPURIOUS_VECTOR as u64;
    // SAFETY: x2APIC mode is enabled and SVR is a writable x2APIC MSR.
    unsafe { write_msr(IA32_X2APIC_SVR, svr) };
    // SAFETY: Read back SVR to confirm software enable and vector selection.
    let observed_svr = unsafe { read_msr(IA32_X2APIC_SVR) };
    if observed_svr as u32 & (SOFTWARE_ENABLE | 0xff) != svr as u32 {
        return Err(LocalApicError::MsrReadbackFailed);
    }

    register_handler(SELF_IPI_VECTOR, on_self_ipi);
    INITIALIZED.store(true, Ordering::Release);
    Ok(())
}

/// Sends a local x2APIC self-IPI to exercise the installed interrupt path.
pub fn trigger_self_ipi() -> Result<(), LocalApicError> {
    if !INITIALIZED.load(Ordering::Acquire) {
        return Err(LocalApicError::NotInitialized);
    }
    // SAFETY: x2APIC is enabled; the self-IPI MSR accepts an 8-bit vector value.
    unsafe { write_msr(IA32_X2APIC_SELF_IPI, SELF_IPI_VECTOR as u64) };
    Ok(())
}

/// Number of self-IPI interrupts handled since x2APIC initialization.
pub fn self_ipi_count() -> u64 {
    SELF_IPI_COUNT.load(Ordering::Acquire)
}

/// Returns the current x2APIC ID when it fits the IO-APIC physical destination field.
pub fn io_apic_destination_id() -> Result<u8, LocalApicError> {
    if !INITIALIZED.load(Ordering::Acquire) {
        return Err(LocalApicError::NotInitialized);
    }
    // SAFETY: x2APIC mode was verified and the ID register is read-only.
    let id = unsafe { read_msr(IA32_X2APIC_ID) } as u32;
    u8::try_from(id).map_err(|_| LocalApicError::IoApicDestinationOutOfRange)
}

/// Sends EOI for an interrupt delivered by the local APIC.
pub fn end_of_interrupt() {
    // SAFETY: Callers use this only in registered x2APIC interrupt handlers.
    unsafe { write_msr(IA32_X2APIC_EOI, 0) };
}

/// Calibrates x2APIC timer ticks against PIT ticks, validates periodic delivery, then stops it.
///
/// The PIT remains the active kernel clock until interrupt-controller routing is complete.
pub fn calibrate_and_test_timer() -> Result<u64, LocalApicError> {
    if !INITIALIZED.load(Ordering::Acquire) {
        return Err(LocalApicError::NotInitialized);
    }

    // Divide the timer input by 16 to keep the one-second probe in the 32-bit counter range.
    // SAFETY: x2APIC mode has been initialized and this is its writable divide-configuration MSR.
    unsafe { write_msr(IA32_X2APIC_DIVIDE_CONFIG, 0b0011) };
    // SAFETY: Program an unmasked one-shot timer on a vector not assigned to another subsystem.
    unsafe { write_msr(IA32_X2APIC_LVT_TIMER, TIMER_VECTOR as u64) };
    // SAFETY: Maximum initial count is the bounded down-counter calibration source.
    unsafe { write_msr(IA32_X2APIC_INITIAL_COUNT, u32::MAX as u64) };

    let pit_start = crate::drivers::pit::ticks();
    if !wait_for_pit_ticks(pit_start.saturating_add(PIT_CALIBRATION_TICKS)) {
        stop_timer();
        return Err(LocalApicError::TimerTimeout);
    }
    // SAFETY: x2APIC current-count register is read-only and returns remaining one-shot ticks.
    let remaining = unsafe { read_msr(IA32_X2APIC_CURRENT_COUNT) } as u32;
    let pit_elapsed = crate::drivers::pit::ticks().saturating_sub(pit_start);
    stop_timer();
    let elapsed = u32::MAX.saturating_sub(remaining);
    if elapsed == 0 || pit_elapsed == 0 {
        return Err(LocalApicError::TimerUnavailable);
    }
    let timer_hz =
        (elapsed as u64).saturating_mul(crate::drivers::pit::TICK_HZ as u64) / pit_elapsed;
    let periodic_count = timer_hz / crate::drivers::pit::TICK_HZ as u64;
    if periodic_count == 0 || periodic_count > u32::MAX as u64 {
        return Err(LocalApicError::TimerUnavailable);
    }

    register_handler(TIMER_VECTOR, on_timer_tick);
    TIMER_TICK_COUNT.store(0, Ordering::Release);
    // SAFETY: Configure periodic delivery on the registered vector and arm a valid counter.
    unsafe {
        write_msr(
            IA32_X2APIC_LVT_TIMER,
            TIMER_PERIODIC as u64 | TIMER_VECTOR as u64,
        );
        write_msr(IA32_X2APIC_INITIAL_COUNT, periodic_count);
    }
    let delivered = wait_for_timer_ticks(TIMER_TEST_TICKS);
    stop_timer();
    if !delivered {
        return Err(LocalApicError::TimerTimeout);
    }
    Ok(timer_hz)
}

fn on_timer_tick(_frame: &mut InterruptFrame) {
    TIMER_TICK_COUNT.fetch_add(1, Ordering::Relaxed);
    end_of_interrupt();
}

fn wait_for_pit_ticks(target: u64) -> bool {
    let mut spins = 0;
    while crate::drivers::pit::ticks() < target && spins < WAIT_SPIN_LIMIT {
        core::hint::spin_loop();
        spins += 1;
    }
    crate::drivers::pit::ticks() >= target
}

fn wait_for_timer_ticks(target: u64) -> bool {
    let mut spins = 0;
    while TIMER_TICK_COUNT.load(Ordering::Acquire) < target && spins < WAIT_SPIN_LIMIT {
        core::hint::spin_loop();
        spins += 1;
    }
    TIMER_TICK_COUNT.load(Ordering::Acquire) >= target
}

fn stop_timer() {
    // SAFETY: Mask the timer before clearing its counter to prevent further delivery.
    unsafe {
        write_msr(
            IA32_X2APIC_LVT_TIMER,
            TIMER_MASKED as u64 | TIMER_VECTOR as u64,
        );
        write_msr(IA32_X2APIC_INITIAL_COUNT, 0);
    }
}

fn on_self_ipi(_frame: &mut InterruptFrame) {
    SELF_IPI_COUNT.fetch_add(1, Ordering::Relaxed);
    end_of_interrupt();
}

unsafe fn read_msr(msr: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: Caller validates that this MSR is supported and code executes at CPL0.
    unsafe {
        core::arch::asm!("rdmsr", in("ecx") msr, out("eax") low, out("edx") high,
            options(nomem, nostack, preserves_flags));
    }
    ((high as u64) << 32) | low as u64
}

unsafe fn write_msr(msr: u32, value: u64) {
    // SAFETY: Caller validates the MSR and value against the enabled x2APIC mode.
    unsafe {
        core::arch::asm!("wrmsr", in("ecx") msr, in("eax") value as u32,
            in("edx") (value >> 32) as u32, options(nomem, nostack, preserves_flags));
    }
}
