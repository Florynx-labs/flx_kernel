//! Bounded IO-APIC MMIO probe and legacy IRQ redirection.

use crate::arch::x86_64::acpi::MadtInfo;
use crate::mm::{
    frame::FRAME_SIZE,
    paging::{ActivePageTable, PagingError},
};
use crate::sync::Spinlock;

const MMIO_VIRTUAL_BASE: u64 = 0xffff_8000_0000_0000;
const IOREGSEL: usize = 0x00;
const IOWIN: usize = 0x10;
const IOAPICID: u8 = 0;
const IOAPICVER: u8 = 1;
const MIN_VERSION: u8 = 0x10;
const MAX_REDIRECTION_ENTRIES: u32 = 120;
pub const PIT_TIMER_VECTOR: u8 = 0x50;
pub const PS2_KEYBOARD_VECTOR: u8 = 0x51;
pub const PS2_MOUSE_VECTOR: u8 = 0x52;

static REGISTER_LOCK: Spinlock<()> = Spinlock::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoApicError {
    InvalidAddress,
    TooManyControllers,
    AddressOverflow,
    VirtualAddressOccupied,
    Paging(PagingError),
    InvalidVersion,
    GsiOverflow,
    OverlappingGsiRanges,
    ReadbackFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IoApicRuntimeInfo {
    pub firmware_id: u8,
    pub hardware_id: u8,
    pub version: u8,
    pub gsi_base: u32,
    pub redirection_entries: u32,
    pub virtual_base: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IoApicInventory {
    pub controllers: [IoApicRuntimeInfo; 8],
    pub count: usize,
    pub total_redirection_entries: u32,
}

/// Maps each MADT IO-APIC register page as uncached and reads its ID/version registers.
///
/// # Safety
/// The physical-memory offset must be valid and MADT addresses must identify accessible
/// IO-APIC MMIO pages.
pub unsafe fn probe(
    madt: &MadtInfo,
    physical_memory_offset: u64,
) -> Result<IoApicInventory, IoApicError> {
    if madt.io_apic_count > 8 {
        return Err(IoApicError::TooManyControllers);
    }
    let mut inventory = IoApicInventory {
        controllers: [IoApicRuntimeInfo::default(); 8],
        count: 0,
        total_redirection_entries: 0,
    };
    // SAFETY: Caller guarantees this active page-table view and its physical map are valid.
    let mut mapper = unsafe { ActivePageTable::current(physical_memory_offset) };

    for (index, firmware) in madt.io_apics[..madt.io_apic_count].iter().enumerate() {
        if firmware.address == 0 || firmware.address as u64 % FRAME_SIZE != 0 {
            return Err(IoApicError::InvalidAddress);
        }
        let virtual_address = MMIO_VIRTUAL_BASE
            .checked_add(index as u64 * FRAME_SIZE)
            .ok_or(IoApicError::AddressOverflow)?;
        if mapper
            .translate(virtual_address)
            .map_err(IoApicError::Paging)?
            .is_some()
        {
            return Err(IoApicError::VirtualAddressOccupied);
        }
        mapper
            .map_4k_device(virtual_address, firmware.address as u64)
            .map_err(IoApicError::Paging)?;
        let id = read_register(virtual_address, IOAPICID);
        let version_reg = read_register(virtual_address, IOAPICVER);
        let version = (version_reg & 0xff) as u8;
        let max_redirection = (version_reg >> 16) & 0xff;
        let entries = max_redirection + 1;
        if version_reg == u32::MAX || version < MIN_VERSION || entries > MAX_REDIRECTION_ENTRIES {
            return Err(IoApicError::InvalidVersion);
        }
        let gsi_end = firmware
            .gsi_base
            .checked_add(entries - 1)
            .ok_or(IoApicError::GsiOverflow)?;
        for previous in &inventory.controllers[..inventory.count] {
            let previous_end = previous.gsi_base + previous.redirection_entries - 1;
            if firmware.gsi_base <= previous_end && previous.gsi_base <= gsi_end {
                return Err(IoApicError::OverlappingGsiRanges);
            }
        }
        inventory.controllers[index] = IoApicRuntimeInfo {
            firmware_id: firmware.id,
            hardware_id: ((id >> 24) & 0x0f) as u8,
            version,
            gsi_base: firmware.gsi_base,
            redirection_entries: entries,
            virtual_base: virtual_address,
        };
        inventory.count += 1;
        inventory.total_redirection_entries += entries;
    }
    Ok(inventory)
}

/// Routes a legacy ISA IRQ through the MADT-selected IO-APIC to the current x2APIC CPU.
/// The PIC line is left untouched so the caller can fall back if the route does not fire.
pub fn route_legacy_irq(
    inventory: &IoApicInventory,
    madt: &MadtInfo,
    irq: u8,
    vector: u8,
    destination_apic_id: u8,
) -> Result<u32, IoApicError> {
    let (gsi, flags) = madt.irq_overrides[..madt.irq_override_count]
        .iter()
        .find(|override_entry| override_entry.source == irq)
        .map(|override_entry| (override_entry.gsi, override_entry.flags))
        .unwrap_or((irq as u32, 0));
    let (_, controller) = inventory.controllers[..inventory.count]
        .iter()
        .enumerate()
        .find(|(_, controller)| {
            gsi >= controller.gsi_base && gsi - controller.gsi_base < controller.redirection_entries
        })
        .ok_or(IoApicError::GsiOverflow)?;
    let redirection = gsi - controller.gsi_base;
    let low_register = 0x10u32 + redirection * 2;
    if low_register + 1 > u8::MAX as u32 || vector < 32 || vector == 0xff {
        return Err(IoApicError::InvalidVersion);
    }
    let mut low = vector as u32;
    let polarity = flags & 0b11;
    let trigger = (flags >> 2) & 0b11;
    if polarity == 0b10 || trigger == 0b10 {
        return Err(IoApicError::InvalidVersion);
    }
    if polarity == 0b11 {
        low |= 1 << 13; // Active-low.
    }
    if trigger == 0b11 {
        low |= 1 << 15; // Level-triggered.
    }

    let _guard = REGISTER_LOCK.lock();
    let base = controller.virtual_base;
    // SAFETY: This controller's mapped MMIO page was validated by probe; index is in its GSI range.
    unsafe {
        write_register_locked(base, low_register as u8, low | (1 << 16));
        write_register_locked(
            base,
            (low_register + 1) as u8,
            (destination_apic_id as u32) << 24,
        );
        write_register_locked(base, low_register as u8, low | (1 << 16));
        let observed_low = read_register_locked(base, low_register as u8);
        let observed_high = read_register_locked(base, (low_register + 1) as u8);
        if observed_low & 0xff != vector as u32
            || observed_high >> 24 != destination_apic_id as u32
            || observed_low & (1 << 16) == 0
        {
            return Err(IoApicError::ReadbackFailed);
        }
    }
    Ok(gsi)
}

/// Enables a programmed GSI after its handler and fallback state are ready.
pub fn unmask_gsi(inventory: &IoApicInventory, gsi: u32) -> Result<(), IoApicError> {
    let controller = inventory.controllers[..inventory.count]
        .iter()
        .find(|controller| {
            gsi >= controller.gsi_base && gsi - controller.gsi_base < controller.redirection_entries
        })
        .ok_or(IoApicError::GsiOverflow)?;
    let low_register = 0x10u32 + (gsi - controller.gsi_base) * 2;
    if low_register + 1 > u8::MAX as u32 {
        return Err(IoApicError::InvalidVersion);
    }
    let _guard = REGISTER_LOCK.lock();
    // SAFETY: Controller MMIO page and redirection index came from a validated inventory.
    unsafe {
        let low = read_register_locked(controller.virtual_base, low_register as u8);
        write_register_locked(
            controller.virtual_base,
            low_register as u8,
            low & !(1 << 16),
        );
        let observed = read_register_locked(controller.virtual_base, low_register as u8);
        if observed & (1 << 16) != 0 {
            return Err(IoApicError::ReadbackFailed);
        }
    }
    Ok(())
}

/// Masks a previously routed GSI before restoring its PIC fallback.
pub fn mask_gsi(inventory: &IoApicInventory, gsi: u32) -> Result<(), IoApicError> {
    let controller = inventory.controllers[..inventory.count]
        .iter()
        .find(|controller| {
            gsi >= controller.gsi_base && gsi - controller.gsi_base < controller.redirection_entries
        })
        .ok_or(IoApicError::GsiOverflow)?;
    let redirection = gsi - controller.gsi_base;
    let low_register = 0x10u32 + redirection * 2;
    if low_register + 1 > u8::MAX as u32 {
        return Err(IoApicError::InvalidVersion);
    }
    let _guard = REGISTER_LOCK.lock();
    // SAFETY: This controller's mapped MMIO page was validated by probe.
    unsafe {
        let low = read_register_locked(controller.virtual_base, low_register as u8);
        write_register_locked(controller.virtual_base, low_register as u8, low | (1 << 16));
    }
    Ok(())
}

fn read_register(base: u64, register: u8) -> u32 {
    let _guard = REGISTER_LOCK.lock();
    // SAFETY: base is a mapped uncached IO-APIC page; offsets are within the first 4 KiB.
    unsafe { read_register_locked(base, register) }
}

unsafe fn read_register_locked(base: u64, register: u8) -> u32 {
    // SAFETY: Caller holds REGISTER_LOCK and base is an uncached mapped IO-APIC page.
    unsafe {
        core::ptr::write_volatile((base + IOREGSEL as u64) as *mut u32, register as u32);
        core::ptr::read_volatile((base + IOWIN as u64) as *const u32)
    }
}

unsafe fn write_register_locked(base: u64, register: u8, value: u32) {
    // SAFETY: Caller holds REGISTER_LOCK and base is an uncached mapped IO-APIC page.
    unsafe {
        core::ptr::write_volatile((base + IOREGSEL as u64) as *mut u32, register as u32);
        core::ptr::write_volatile((base + IOWIN as u64) as *mut u32, value);
    }
}
