//! Polling driver for the legacy VirtIO PCI random-number device.
//!
//! This driver supports a bounded number of legacy I/O BAR devices. Each instance owns a
//! separate split queue and low-address DMA arena; entropy quality remains platform-dependent.

use core::hint::spin_loop;
use core::sync::atomic::{compiler_fence, Ordering};

use crate::arch::x86_64::port::Port;
use crate::drivers::pci::{PciBar, PciDevice};
use crate::drivers::registry::{self, DriverId};
use crate::drivers::virtio_queue::used_delta;
use crate::mm::paging::ActivePageTable;
use crate::sync::Spinlock;

const QUEUE_SIZE_LIMIT: usize = 256;
const DMA_ARENA_SIZE: usize = 16 * 1024;
const RNG_CHUNK_SIZE: usize = 64;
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

#[repr(C, align(4096))]
struct DmaArena([u8; DMA_ARENA_SIZE]);

// Each attached function has independent kernel-lifetime DMA storage. Before exposing an
// arena to hardware, init_device verifies its alignment, physical contiguity and 32-bit range.
static mut DMA_ARENAS: [DmaArena; MAX_INSTANCES] =
    [const { DmaArena([0; DMA_ARENA_SIZE]) }; MAX_INSTANCES];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioRngError {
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
    NotInitialized,
    TooManyDevices,
    AlreadyInitialized,
    InvalidInstance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioRngId(pub usize);

#[derive(Clone, Copy)]
struct VirtioRng {
    pci_device: PciDevice,
    io_base: u16,
    queue_size: u16,
    available_index: u16,
    used_index: u16,
    used_offset: usize,
    buffer_offset: usize,
    buffer_phys: u32,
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

static DEVICES: Spinlock<[Option<VirtioRng>; MAX_INSTANCES]> = Spinlock::new([None; MAX_INSTANCES]);

/// Initializes a legacy VirtIO RNG device and performs a bounded 64-byte queue request.
///
/// Returns the number of bytes returned by the self-test request. Entropy quality is
/// platform-dependent; this device must not be treated as a cryptographic trust anchor.
pub fn init_all(physical_memory_offset: u64) -> Result<usize, VirtioRngError> {
    if DEVICES.lock().iter().any(Option::is_some) {
        return Err(VirtioRngError::AlreadyInitialized);
    }
    let mut candidates = [PciDevice::default(); MAX_INSTANCES];
    let count = registry::find_all(DriverId::VirtioRngLegacy, &mut candidates);
    if count == 0 {
        return Err(VirtioRngError::DeviceNotFound);
    }
    if count > MAX_INSTANCES {
        return Err(VirtioRngError::TooManyDevices);
    }
    for (slot, pci_device) in candidates[..count].iter().copied().enumerate() {
        if let Err(error) = init_device(slot, pci_device, physical_memory_offset) {
            // Do not leave earlier instances DMA-enabled if enumeration could not attach the
            // complete candidate set; roll back each successfully configured device first.
            let mut devices = DEVICES.lock();
            for attached in devices.iter_mut().take(slot) {
                if let Some(device) = attached.take() {
                    shutdown(device.io_base, &device.pci_device);
                }
            }
            return Err(error);
        }
    }
    Ok(count)
}

fn init_device(
    slot: usize,
    pci_device: PciDevice,
    physical_memory_offset: u64,
) -> Result<(), VirtioRngError> {
    if slot >= MAX_INSTANCES {
        return Err(VirtioRngError::InvalidInstance);
    }
    if DEVICES.lock()[slot].is_some() {
        return Err(VirtioRngError::AlreadyInitialized);
    }
    let io_base = legacy_io_base(&pci_device)?;
    if !pci_device.enable_io_decode() {
        return Err(VirtioRngError::IoDecodeUnavailable);
    }

    // SAFETY: The bootloader's permanent physical map is active and was used to initialize
    // the frame allocator. We only translate already-mapped kernel static storage here.
    let active = unsafe { ActivePageTable::current(physical_memory_offset) };
    let arena = unsafe {
        core::ptr::addr_of_mut!(DMA_ARENAS)
            .cast::<DmaArena>()
            .add(slot)
            .cast::<u8>()
    };
    let arena_virtual = arena as u64;
    if arena_virtual & 0xfff != 0 {
        return Err(VirtioRngError::InvalidDmaMapping);
    }
    let arena_phys = active
        .translate(arena_virtual)
        .map_err(|_| VirtioRngError::InvalidDmaMapping)?
        .ok_or(VirtioRngError::InvalidDmaMapping)?
        & !0xfff;
    for offset in (0..DMA_ARENA_SIZE).step_by(4096) {
        let expected = arena_phys
            .checked_add(offset as u64)
            .ok_or(VirtioRngError::InvalidDmaMapping)?;
        let actual = active
            .translate(arena_virtual + offset as u64)
            .map_err(|_| VirtioRngError::InvalidDmaMapping)?
            .ok_or(VirtioRngError::InvalidDmaMapping)?
            & !0xfff;
        if actual != expected {
            return Err(VirtioRngError::InvalidDmaMapping);
        }
    }
    let arena_end = arena_phys
        .checked_add(DMA_ARENA_SIZE as u64 - 1)
        .ok_or(VirtioRngError::DmaAddressTooHigh)?;
    if arena_end > u32::MAX as u64 {
        return Err(VirtioRngError::DmaAddressTooHigh);
    }

    // SAFETY: each slot is uniquely assigned to one PCI function during boot.
    unsafe { core::ptr::write_bytes(arena, 0, DMA_ARENA_SIZE) };
    let mut device = VirtioRng {
        pci_device,
        io_base,
        queue_size: 0,
        available_index: 0,
        used_index: 0,
        used_offset: 0,
        buffer_offset: 0,
        buffer_phys: 0,
    };

    unsafe { write8(io_base, DEVICE_STATUS, 0) };
    if unsafe { read8(io_base, DEVICE_STATUS) } != 0 {
        return Err(VirtioRngError::DeviceRejected);
    }
    unsafe { write8(io_base, DEVICE_STATUS, DEVICE_ACKNOWLEDGE) };
    unsafe { write8(io_base, DEVICE_STATUS, DEVICE_ACKNOWLEDGE | DEVICE_DRIVER) };

    // The RNG driver needs no optional VirtIO features. Legacy devices accept zero features.
    unsafe { write32(io_base, GUEST_FEATURES, 0) };
    unsafe { write16(io_base, QUEUE_SELECT, 0) };
    let queue_size = unsafe { read16(io_base, QUEUE_SIZE) } as usize;
    if queue_size == 0 || queue_size > QUEUE_SIZE_LIMIT {
        unsafe { write8(io_base, DEVICE_STATUS, 0) };
        return Err(VirtioRngError::QueueUnsupported);
    }

    let descriptor_bytes = queue_size * core::mem::size_of::<Descriptor>();
    let available_bytes = 4 + queue_size * core::mem::size_of::<u16>();
    let used_offset = align_up(descriptor_bytes + available_bytes, 4096)
        .ok_or(VirtioRngError::QueueUnsupported)?;
    let used_bytes = 4 + queue_size * 8;
    let buffer_offset =
        align_up(used_offset + used_bytes, 16).ok_or(VirtioRngError::QueueUnsupported)?;
    if buffer_offset + RNG_CHUNK_SIZE > DMA_ARENA_SIZE {
        unsafe { write8(io_base, DEVICE_STATUS, 0) };
        return Err(VirtioRngError::QueueUnsupported);
    }

    device.queue_size = queue_size as u16;
    device.used_offset = used_offset;
    device.buffer_offset = buffer_offset;
    device.buffer_phys = (arena_phys + buffer_offset as u64) as u32;

    // Descriptor zero gives the device a writable, bounded buffer. Keep queue interrupts
    // disabled through the legacy avail flags; this driver polls and does not unmask PCI IRQs.
    let descriptor = arena.cast::<Descriptor>();
    unsafe {
        core::ptr::write_volatile(
            descriptor,
            Descriptor {
                address: device.buffer_phys as u64,
                length: RNG_CHUNK_SIZE as u32,
                flags: 2, // VIRTQ_DESC_F_WRITE: the device writes entropy into this buffer.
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
        // Queue size is at most 256, so the descriptor index ring immediately follows header.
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
        return Err(VirtioRngError::DeviceRejected);
    }

    // Queue and buffer addresses are validated as contiguous, aligned and below 4 GiB.
    // Enable DMA only for this identified device, immediately before the first queue request.
    pci_device.enable_bus_mastering();

    let mut sample = [0u8; RNG_CHUNK_SIZE];
    if let Err(error) = request(&mut device, arena, &mut sample) {
        shutdown(io_base, &pci_device);
        return Err(error);
    }
    sample.fill(0);
    DEVICES.lock()[slot] = Some(device);
    Ok(())
}

/// Reads bytes from the initialized device, polling the single queue with a finite timeout.
pub fn fill_bytes(id: VirtioRngId, output: &mut [u8]) -> Result<(), VirtioRngError> {
    let mut state = DEVICES.lock();
    let slot = id.0;
    let Some(device_state) = state.get_mut(slot) else {
        return Err(VirtioRngError::InvalidInstance);
    };
    if device_state.is_none() {
        return Err(VirtioRngError::NotInitialized);
    }
    let mut offset = 0;
    while offset < output.len() {
        let count = (output.len() - offset).min(RNG_CHUNK_SIZE);
        let (io_base, pci_device) = {
            let device = device_state
                .as_ref()
                .ok_or(VirtioRngError::NotInitialized)?;
            (device.io_base, device.pci_device)
        };
        let arena = unsafe {
            core::ptr::addr_of_mut!(DMA_ARENAS)
                .cast::<DmaArena>()
                .add(slot)
                .cast::<u8>()
        };
        let result = {
            let device = device_state
                .as_mut()
                .ok_or(VirtioRngError::NotInitialized)?;
            request(device, arena, &mut output[offset..offset + count])
        };
        let received = match result {
            Ok(received) => received,
            Err(error) => {
                shutdown(io_base, &pci_device);
                *device_state = None;
                return Err(error);
            }
        };
        offset += received;
    }
    Ok(())
}

fn request(
    device: &mut VirtioRng,
    arena: *mut u8,
    output: &mut [u8],
) -> Result<usize, VirtioRngError> {
    if output.is_empty() || output.len() > RNG_CHUNK_SIZE {
        return Err(VirtioRngError::InvalidQueueResponse);
    }
    let descriptor = arena.cast::<Descriptor>();
    unsafe {
        core::ptr::write_volatile(
            core::ptr::addr_of_mut!((*descriptor).length),
            output.len() as u32,
        );
        core::ptr::write_volatile(
            core::ptr::addr_of_mut!((*descriptor).address),
            device.buffer_phys as u64,
        );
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
        return Err(VirtioRngError::QueueTimeout);
    }
    if used_delta(observed, device.used_index, device.queue_size) != Some(1) {
        return Err(VirtioRngError::InvalidQueueResponse);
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
    let length = unsafe { core::ptr::read_volatile(used_element.add(1)) } as usize;
    if descriptor_id != 0 || length == 0 || length > output.len() {
        return Err(VirtioRngError::InvalidQueueResponse);
    }

    let buffer = unsafe { arena.add(device.buffer_offset) };
    unsafe { core::ptr::copy_nonoverlapping(buffer, output.as_mut_ptr(), length) };
    Ok(length)
}

fn legacy_io_base(device: &PciDevice) -> Result<u16, VirtioRngError> {
    let Some(PciBar::Io { base }) = device.bar(0) else {
        return Err(VirtioRngError::NoIoBar);
    };
    if base == 0 || base > u16::MAX as u32 - 0x14 {
        return Err(VirtioRngError::UnsupportedPortRange);
    }
    Ok(base as u16)
}

fn shutdown(io_base: u16, pci_device: &PciDevice) {
    // Stop/reset the queue before revoking the device's ability to issue DMA.
    unsafe { write8(io_base, DEVICE_STATUS, 0) };
    pci_device.disable_bus_mastering();
}

fn align_up(value: usize, alignment: usize) -> Option<usize> {
    value
        .checked_add(alignment - 1)
        .map(|value| value & !(alignment - 1))
}

unsafe fn read8(base: u16, offset: u16) -> u8 {
    let port = Port::<u8>::new(base + offset);
    // SAFETY: the caller validated that the complete legacy register window fits in I/O space.
    unsafe { port.read() }
}

unsafe fn write8(base: u16, offset: u16, value: u8) {
    let mut port = Port::<u8>::new(base + offset);
    // SAFETY: the caller validated that the complete legacy register window fits in I/O space.
    unsafe { port.write(value) }
}

unsafe fn read16(base: u16, offset: u16) -> u16 {
    let port = Port::<u16>::new(base + offset);
    // SAFETY: the caller validated that the complete legacy register window fits in I/O space.
    unsafe { port.read() }
}

unsafe fn write16(base: u16, offset: u16, value: u16) {
    let mut port = Port::<u16>::new(base + offset);
    // SAFETY: the caller validated that the complete legacy register window fits in I/O space.
    unsafe { port.write(value) }
}

unsafe fn write32(base: u16, offset: u16, value: u32) {
    let mut port = Port::<u32>::new(base + offset);
    // SAFETY: the caller validated that the complete legacy register window fits in I/O space.
    unsafe { port.write(value) }
}
