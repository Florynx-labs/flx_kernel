//! Read-only polling driver for the legacy VirtIO PCI block device.
//!
//! The driver reads fixed 512-byte sectors through a bounded three-descriptor split queue.
//! Each bounded instance has a dedicated static DMA arena. The driver validates contiguous
//! physical backing below 4 GiB, enables bus mastering per device, and never submits writes.

use core::hint::spin_loop;
use core::sync::atomic::{compiler_fence, Ordering};

use crate::arch::x86_64::port::Port;
use crate::drivers::pci::{PciBar, PciDevice};
use crate::drivers::registry::{self, DriverId};
use crate::drivers::virtio_queue::used_delta;
use crate::mm::paging::ActivePageTable;
use crate::sync::Spinlock;

const SECTOR_SIZE: usize = 512;
const MAX_TRANSFER_BYTES: usize = 8 * SECTOR_SIZE;
const QUEUE_SIZE_LIMIT: usize = 256;
const DMA_ARENA_SIZE: usize = 16 * 1024;
const POLL_LIMIT: usize = 10_000_000;
pub const MAX_INSTANCES: usize = 4;

const DEVICE_ACKNOWLEDGE: u8 = 1;
const DEVICE_DRIVER: u8 = 2;
const DEVICE_DRIVER_OK: u8 = 4;
const DEVICE_STATUS: u16 = 0x12;
const QUEUE_NOTIFY: u16 = 0x10;
const QUEUE_PFN: u16 = 0x08;
const QUEUE_SIZE: u16 = 0x0c;
const QUEUE_SELECT: u16 = 0x0e;
const GUEST_FEATURES: u16 = 0x04;
const CONFIG_CAPACITY_LOW: u16 = 0x14;
const CONFIG_CAPACITY_HIGH: u16 = 0x18;
const REQUEST_READ: u32 = 0;
const STATUS_OK: u8 = 0;
const STATUS_ERROR: u8 = 1;

#[repr(C, align(4096))]
struct DmaArena([u8; DMA_ARENA_SIZE]);

static mut DMA_ARENAS: [DmaArena; MAX_INSTANCES] =
    [const { DmaArena([0; DMA_ARENA_SIZE]) }; MAX_INSTANCES];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioBlockError {
    DeviceNotFound,
    NoIoBar,
    UnsupportedPortRange,
    IoDecodeUnavailable,
    InvalidDmaMapping,
    DmaAddressTooHigh,
    QueueUnsupported,
    DeviceRejected,
    QueueTimeout,
    InvalidQueueResponse,
    InvalidTransferLength,
    SectorOutOfRange,
    NotInitialized,
    TooManyDevices,
    AlreadyInitialized,
    InvalidInstance,
}

#[derive(Clone, Copy)]
struct VirtioBlock {
    pci_device: PciDevice,
    io_base: u16,
    sectors: u64,
    queue_size: u16,
    available_index: u16,
    used_index: u16,
    used_offset: usize,
    buffer_offset: usize,
    header_offset: usize,
    status_offset: usize,
    buffer_phys: u32,
    header_phys: u32,
    status_phys: u32,
}

#[repr(C)]
struct Descriptor {
    address: u64,
    length: u32,
    flags: u16,
    next: u16,
}

#[repr(C)]
struct RingHeader {
    flags: u16,
    index: u16,
}

static DEVICES: Spinlock<[Option<VirtioBlock>; MAX_INSTANCES]> =
    Spinlock::new([None; MAX_INSTANCES]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioBlockId(pub usize);

/// Initializes a legacy VirtIO block device and returns its capacity in 512-byte sectors.
pub fn init_all(physical_memory_offset: u64) -> Result<usize, VirtioBlockError> {
    if DEVICES.lock().iter().any(Option::is_some) {
        return Err(VirtioBlockError::AlreadyInitialized);
    }
    let mut candidates = [PciDevice::default(); MAX_INSTANCES];
    let count = registry::find_all(DriverId::VirtioBlockLegacy, &mut candidates);
    if count == 0 {
        return Err(VirtioBlockError::DeviceNotFound);
    }
    if count > MAX_INSTANCES {
        return Err(VirtioBlockError::TooManyDevices);
    }
    for (slot, pci_device) in candidates[..count].iter().copied().enumerate() {
        if let Err(error) = init_device(slot, pci_device, physical_memory_offset) {
            let mut devices = DEVICES.lock();
            for attached in devices.iter_mut().take(slot) {
                if let Some(device) = attached.take() {
                    unsafe { write8(device.io_base, DEVICE_STATUS, 0) };
                    device.pci_device.disable_bus_mastering();
                }
            }
            return Err(error);
        }
    }
    Ok(count)
}

pub fn capacity(id: VirtioBlockId) -> Result<u64, VirtioBlockError> {
    DEVICES
        .lock()
        .get(id.0)
        .ok_or(VirtioBlockError::InvalidInstance)?
        .as_ref()
        .map(|device| device.sectors)
        .ok_or(VirtioBlockError::NotInitialized)
}

fn init_device(
    slot: usize,
    pci_device: PciDevice,
    physical_memory_offset: u64,
) -> Result<(), VirtioBlockError> {
    if slot >= MAX_INSTANCES {
        return Err(VirtioBlockError::InvalidInstance);
    }
    if DEVICES.lock()[slot].is_some() {
        return Err(VirtioBlockError::AlreadyInitialized);
    }
    let io_base = legacy_io_base(&pci_device)?;
    if !pci_device.enable_io_decode() {
        return Err(VirtioBlockError::IoDecodeUnavailable);
    }

    // SAFETY: The UEFI bootloader's permanent physical map covers mapped kernel image pages.
    let active = unsafe { ActivePageTable::current(physical_memory_offset) };
    let arena = unsafe {
        core::ptr::addr_of_mut!(DMA_ARENAS)
            .cast::<DmaArena>()
            .add(slot)
            .cast::<u8>()
    };
    let arena_virtual = arena as u64;
    if arena_virtual & 0xfff != 0 {
        return Err(VirtioBlockError::InvalidDmaMapping);
    }
    let arena_phys = active
        .translate(arena_virtual)
        .map_err(|_| VirtioBlockError::InvalidDmaMapping)?
        .ok_or(VirtioBlockError::InvalidDmaMapping)?
        & !0xfff;
    for offset in (0..DMA_ARENA_SIZE).step_by(4096) {
        let expected = arena_phys
            .checked_add(offset as u64)
            .ok_or(VirtioBlockError::InvalidDmaMapping)?;
        let actual = active
            .translate(arena_virtual + offset as u64)
            .map_err(|_| VirtioBlockError::InvalidDmaMapping)?
            .ok_or(VirtioBlockError::InvalidDmaMapping)?
            & !0xfff;
        if actual != expected {
            return Err(VirtioBlockError::InvalidDmaMapping);
        }
    }
    let arena_end = arena_phys
        .checked_add(DMA_ARENA_SIZE as u64 - 1)
        .ok_or(VirtioBlockError::DmaAddressTooHigh)?;
    if arena_end > u32::MAX as u64 {
        return Err(VirtioBlockError::DmaAddressTooHigh);
    }

    // SAFETY: One-time init occurs before IRQs are enabled; the static arena is driver-owned.
    unsafe { core::ptr::write_bytes(arena, 0, DMA_ARENA_SIZE) };
    unsafe { write8(io_base, DEVICE_STATUS, 0) };
    if unsafe { read8(io_base, DEVICE_STATUS) } != 0 {
        return Err(VirtioBlockError::DeviceRejected);
    }
    unsafe { write8(io_base, DEVICE_STATUS, DEVICE_ACKNOWLEDGE) };
    unsafe { write8(io_base, DEVICE_STATUS, DEVICE_ACKNOWLEDGE | DEVICE_DRIVER) };
    unsafe { write32(io_base, GUEST_FEATURES, 0) };
    unsafe { write16(io_base, QUEUE_SELECT, 0) };
    let queue_size = unsafe { read16(io_base, QUEUE_SIZE) } as usize;
    if queue_size == 0 || queue_size > QUEUE_SIZE_LIMIT {
        unsafe { write8(io_base, DEVICE_STATUS, 0) };
        return Err(VirtioBlockError::QueueUnsupported);
    }

    let descriptor_bytes = queue_size * core::mem::size_of::<Descriptor>();
    let available_bytes = 4 + queue_size * core::mem::size_of::<u16>();
    let used_offset = align_up(descriptor_bytes + available_bytes, 4096)
        .ok_or(VirtioBlockError::QueueUnsupported)?;
    let used_bytes = 4 + queue_size * 8;
    let buffer_offset =
        align_up(used_offset + used_bytes, 16).ok_or(VirtioBlockError::QueueUnsupported)?;
    let header_offset = buffer_offset + MAX_TRANSFER_BYTES;
    let status_offset = header_offset + 16;
    if status_offset >= DMA_ARENA_SIZE {
        unsafe { write8(io_base, DEVICE_STATUS, 0) };
        return Err(VirtioBlockError::QueueUnsupported);
    }

    let sectors = unsafe { read32(io_base, CONFIG_CAPACITY_LOW) as u64 }
        | ((unsafe { read32(io_base, CONFIG_CAPACITY_HIGH) } as u64) << 32);
    if sectors == 0 {
        unsafe { write8(io_base, DEVICE_STATUS, 0) };
        return Err(VirtioBlockError::DeviceRejected);
    }

    let device = VirtioBlock {
        pci_device,
        io_base,
        sectors,
        queue_size: queue_size as u16,
        available_index: 0,
        used_index: 0,
        used_offset,
        buffer_offset,
        header_offset,
        status_offset,
        buffer_phys: (arena_phys + buffer_offset as u64) as u32,
        header_phys: (arena_phys + header_offset as u64) as u32,
        status_phys: (arena_phys + status_offset as u64) as u32,
    };

    let descriptors = arena.cast::<Descriptor>();
    unsafe {
        core::ptr::write_volatile(
            descriptors,
            Descriptor {
                address: device.header_phys as u64,
                length: 16,
                flags: 1, // VIRTQ_DESC_F_NEXT
                next: 1,
            },
        );
        core::ptr::write_volatile(
            descriptors.add(1),
            Descriptor {
                address: device.buffer_phys as u64,
                length: SECTOR_SIZE as u32,
                flags: 1 | 2, // NEXT | WRITE (device writes data into guest memory)
                next: 2,
            },
        );
        core::ptr::write_volatile(
            descriptors.add(2),
            Descriptor {
                address: device.status_phys as u64,
                length: 1,
                flags: 2, // VIRTQ_DESC_F_WRITE
                next: 0,
            },
        );
        let available = arena.add(descriptor_bytes).cast::<RingHeader>();
        core::ptr::write_volatile(
            available,
            RingHeader {
                flags: 1, // VIRTQ_AVAIL_F_NO_INTERRUPT
                index: 0,
            },
        );
        core::ptr::write_volatile(available.cast::<u8>().add(4).cast::<u16>(), 0);
    }

    unsafe { write32(io_base, QUEUE_PFN, (arena_phys >> 12) as u32) };
    unsafe {
        write8(
            io_base,
            DEVICE_STATUS,
            DEVICE_ACKNOWLEDGE | DEVICE_DRIVER | DEVICE_DRIVER_OK,
        )
    };
    if unsafe { read8(io_base, DEVICE_STATUS) } & DEVICE_DRIVER_OK == 0 {
        unsafe { write8(io_base, DEVICE_STATUS, 0) };
        return Err(VirtioBlockError::DeviceRejected);
    }
    // Queue and all request buffers are inside the checked static DMA arena.
    pci_device.enable_bus_mastering();
    DEVICES.lock()[slot] = Some(device);
    Ok(())
}

/// Reads exactly one 512-byte sector. The driver intentionally exposes no write operation.
pub fn read_sector(sector: u64, output: &mut [u8; SECTOR_SIZE]) -> Result<(), VirtioBlockError> {
    read_sectors(sector, output)
}

/// Reads one to eight contiguous sectors with a single block request.
///
/// `output` must be a nonempty multiple of 512 bytes and no larger than the DMA buffer.
pub fn read_sectors(first_sector: u64, output: &mut [u8]) -> Result<(), VirtioBlockError> {
    read_sectors_from(VirtioBlockId(0), first_sector, output)
}

/// Reads sectors from a specific attached disk instance.
pub fn read_sectors_from(
    id: VirtioBlockId,
    first_sector: u64,
    output: &mut [u8],
) -> Result<(), VirtioBlockError> {
    if output.is_empty() || output.len() > MAX_TRANSFER_BYTES || output.len() % SECTOR_SIZE != 0 {
        return Err(VirtioBlockError::InvalidTransferLength);
    }
    let mut states = DEVICES.lock();
    let state = states
        .get_mut(id.0)
        .ok_or(VirtioBlockError::InvalidInstance)?;
    let device = state.as_mut().ok_or(VirtioBlockError::NotInitialized)?;
    let sector_count = (output.len() / SECTOR_SIZE) as u64;
    let Some(end_sector) = first_sector.checked_add(sector_count) else {
        return Err(VirtioBlockError::SectorOutOfRange);
    };
    if end_sector > device.sectors {
        return Err(VirtioBlockError::SectorOutOfRange);
    }
    let arena = unsafe {
        core::ptr::addr_of_mut!(DMA_ARENAS)
            .cast::<DmaArena>()
            .add(id.0)
            .cast::<u8>()
    };
    let result = read_request(device, arena, first_sector, output);
    if matches!(result, Err(error) if error != VirtioBlockError::SectorOutOfRange) {
        *state = None;
    }
    result
}

fn read_request(
    device: &mut VirtioBlock,
    arena: *mut u8,
    sector: u64,
    output: &mut [u8],
) -> Result<(), VirtioBlockError> {
    unsafe {
        let data_descriptor = arena.cast::<Descriptor>().add(1);
        core::ptr::write_volatile(
            core::ptr::addr_of_mut!((*data_descriptor).length),
            output.len() as u32,
        );
        core::ptr::write_volatile(arena.add(device.header_offset).cast::<u32>(), REQUEST_READ);
        core::ptr::write_volatile(arena.add(device.header_offset + 4).cast::<u32>(), 0);
        core::ptr::write_volatile(arena.add(device.header_offset + 8).cast::<u64>(), sector);
        core::ptr::write_volatile(arena.add(device.status_offset), STATUS_ERROR);
    }

    let available_offset = core::mem::size_of::<Descriptor>() * device.queue_size as usize;
    let available = unsafe { arena.add(available_offset).cast::<RingHeader>() };
    let ring_slot = device.available_index % device.queue_size;
    unsafe {
        core::ptr::write_volatile(
            arena
                .add(available_offset + 4 + ring_slot as usize * 2)
                .cast::<u16>(),
            0,
        );
    }
    device.available_index = device.available_index.wrapping_add(1);
    compiler_fence(Ordering::SeqCst);
    unsafe {
        core::ptr::write_volatile(
            core::ptr::addr_of_mut!((*available).index),
            device.available_index,
        );
    }
    compiler_fence(Ordering::SeqCst);
    unsafe { write16(device.io_base, QUEUE_NOTIFY, 0) };

    let used = unsafe { arena.add(device.used_offset).cast::<RingHeader>() };
    let mut observed = device.used_index;
    let mut spins = 0;
    while observed == device.used_index && spins < POLL_LIMIT {
        compiler_fence(Ordering::SeqCst);
        observed = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*used).index)) };
        spin_loop();
        spins += 1;
    }
    if observed == device.used_index {
        return fail_request(device, VirtioBlockError::QueueTimeout);
    }
    if used_delta(observed, device.used_index, device.queue_size) != Some(1) {
        return fail_request(device, VirtioBlockError::InvalidQueueResponse);
    }
    let used_slot = device.used_index % device.queue_size;
    device.used_index = observed;
    compiler_fence(Ordering::SeqCst);
    let used_element = unsafe {
        arena
            .add(device.used_offset + 4 + used_slot as usize * 8)
            .cast::<u32>()
    };
    let descriptor_id = unsafe { core::ptr::read_volatile(used_element) };
    let response_len = unsafe { core::ptr::read_volatile(used_element.add(1)) };
    let status = unsafe { core::ptr::read_volatile(arena.add(device.status_offset)) };
    if descriptor_id != 0 || response_len != (output.len() + 1) as u32 {
        return fail_request(device, VirtioBlockError::InvalidQueueResponse);
    }
    if status != STATUS_OK {
        return fail_request(device, VirtioBlockError::DeviceRejected);
    }

    unsafe {
        core::ptr::copy_nonoverlapping(
            arena.add(device.buffer_offset),
            output.as_mut_ptr(),
            output.len(),
        );
    }
    Ok(())
}

fn fail_request(device: &VirtioBlock, error: VirtioBlockError) -> Result<(), VirtioBlockError> {
    unsafe { write8(device.io_base, DEVICE_STATUS, 0) };
    device.pci_device.disable_bus_mastering();
    Err(error)
}

fn legacy_io_base(device: &PciDevice) -> Result<u16, VirtioBlockError> {
    let Some(PciBar::Io { base }) = device.bar(0) else {
        return Err(VirtioBlockError::NoIoBar);
    };
    if base == 0 || base > u16::MAX as u32 - 0x1c {
        return Err(VirtioBlockError::UnsupportedPortRange);
    }
    Ok(base as u16)
}

fn align_up(value: usize, alignment: usize) -> Option<usize> {
    value
        .checked_add(alignment - 1)
        .map(|value| value & !(alignment - 1))
}

unsafe fn read8(base: u16, offset: u16) -> u8 {
    let port = Port::<u8>::new(base + offset);
    unsafe { port.read() }
}

unsafe fn write8(base: u16, offset: u16, value: u8) {
    let mut port = Port::<u8>::new(base + offset);
    unsafe { port.write(value) }
}

unsafe fn read16(base: u16, offset: u16) -> u16 {
    let port = Port::<u16>::new(base + offset);
    unsafe { port.read() }
}

unsafe fn write16(base: u16, offset: u16, value: u16) {
    let mut port = Port::<u16>::new(base + offset);
    unsafe { port.write(value) }
}

unsafe fn read32(base: u16, offset: u16) -> u32 {
    let port = Port::<u32>::new(base + offset);
    unsafe { port.read() }
}

unsafe fn write32(base: u16, offset: u16, value: u32) {
    let mut port = Port::<u32>::new(base + offset);
    unsafe { port.write(value) }
}
