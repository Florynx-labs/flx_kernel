//! Polling Ethernet driver for a bounded set of legacy VirtIO network PCI devices.
//!
//! The driver uses bounded split queues, a statically allocated contiguous DMA arena below
//! 4 GiB, and no interrupts. It provides bounded Ethernet receive and transmit operations
//! through polling; the kernel network interface layers ARP and IPv4/UDP over these frames.

use core::sync::atomic::{compiler_fence, Ordering};

use crate::arch::x86_64::port::Port;
use crate::drivers::pci::{PciBar, PciDevice};
use crate::drivers::registry::{self, DriverId};
use crate::drivers::virtio_queue::used_delta;
use crate::drivers::virtio_queue::{complete_descriptor, free_descriptor};
use crate::mm::paging::ActivePageTable;
use crate::sync::Spinlock;

const QUEUE_SIZE_LIMIT: usize = 256;
const RX_QUEUE_OFFSET: usize = 0;
const TX_QUEUE_OFFSET: usize = 16 * 1024;
const RX_BUFFER_OFFSET: usize = 32 * 1024;
const TX_BUFFER_OFFSET: usize = 48 * 1024;
const RX_BUFFER_COUNT: usize = 8;
const RX_BUFFER_SIZE: usize = 2048;
const MAX_FRAME_SIZE: usize = 1514;
const MIN_FRAME_SIZE: usize = 60;
const NET_HEADER_SIZE: usize = 10;
const DMA_ARENA_SIZE: usize = 64 * 1024;
const VIRTIO_NET_F_MAC: u32 = 1 << 5;

const DEVICE_ACKNOWLEDGE: u8 = 1;
const DEVICE_DRIVER: u8 = 2;
const DEVICE_DRIVER_OK: u8 = 4;
const DEVICE_STATUS: u16 = 0x12;
const QUEUE_NOTIFY: u16 = 0x10;
const QUEUE_PFN: u16 = 0x08;
const QUEUE_SIZE: u16 = 0x0c;
const QUEUE_SELECT: u16 = 0x0e;
const GUEST_FEATURES: u16 = 0x04;
const HOST_FEATURES: u16 = 0x00;
const CONFIG_MAC: u16 = 0x14;
const TX_BUFFER_COUNT: usize = 8;
const TX_BUFFER_SIZE: usize = 2048;
pub const MAX_INSTANCES: usize = 4;

#[repr(C, align(4096))]
struct DmaArena([u8; DMA_ARENA_SIZE]);

static mut DMA_ARENAS: [DmaArena; MAX_INSTANCES] =
    [const { DmaArena([0; DMA_ARENA_SIZE]) }; MAX_INSTANCES];
static DEVICES: Spinlock<[Option<VirtioNet>; MAX_INSTANCES]> = Spinlock::new([None; MAX_INSTANCES]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioNetError {
    DeviceNotFound,
    NoIoBar,
    UnsupportedPortRange,
    IoDecodeUnavailable,
    InvalidDmaMapping,
    DmaAddressTooHigh,
    QueueUnsupported,
    DeviceRejected,
    QueueFull,
    InvalidFrameLength,
    MalformedReceive,
    ReceiveBufferTooSmall,
    NotInitialized,
    TooManyDevices,
    AlreadyInitialized,
    InvalidInstance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioNetId(pub usize);

#[derive(Clone, Copy)]
struct VirtioNet {
    pci_device: PciDevice,
    io_base: u16,
    rx_queue_size: u16,
    rx_available_index: u16,
    rx_available_offset: usize,
    rx_used_index: u16,
    rx_used_offset: usize,
    rx_device_owned_mask: u8,
    tx_queue_size: u16,
    tx_available_index: u16,
    tx_used_index: u16,
    tx_used_offset: usize,
    tx_next_descriptor: u16,
    tx_inflight_mask: u8,
    tx_completed_frames: u64,
    tx_buffer_phys: u32,
    mac: [u8; 6],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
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

#[derive(Clone, Copy)]
struct QueueLayout {
    avail_offset: usize,
    used_offset: usize,
    span: usize,
}

/// Initializes every discovered legacy VirtIO NIC with isolated queue and DMA state.
pub fn init_all(physical_memory_offset: u64) -> Result<usize, VirtioNetError> {
    if DEVICES.lock().iter().any(Option::is_some) {
        return Err(VirtioNetError::AlreadyInitialized);
    }
    let mut candidates = [PciDevice::default(); MAX_INSTANCES];
    let count = registry::find_all(DriverId::VirtioNetLegacy, &mut candidates);
    if count == 0 {
        return Err(VirtioNetError::DeviceNotFound);
    }
    if count > MAX_INSTANCES {
        return Err(VirtioNetError::TooManyDevices);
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

/// Initializes all registered NICs and returns the first device's MAC for legacy callers.
pub fn init(physical_memory_offset: u64) -> Result<[u8; 6], VirtioNetError> {
    init_all(physical_memory_offset)?;
    mac_address_for(VirtioNetId(0)).ok_or(VirtioNetError::NotInitialized)
}

fn init_device(
    slot: usize,
    pci_device: PciDevice,
    physical_memory_offset: u64,
) -> Result<(), VirtioNetError> {
    if slot >= MAX_INSTANCES {
        return Err(VirtioNetError::InvalidInstance);
    }
    if DEVICES.lock()[slot].is_some() {
        return Err(VirtioNetError::AlreadyInitialized);
    }
    let io_base = legacy_io_base(&pci_device)?;
    if !pci_device.enable_io_decode() {
        return Err(VirtioNetError::IoDecodeUnavailable);
    }

    // SAFETY: the bootloader's permanent physical map is active and maps kernel static storage.
    let active = unsafe { ActivePageTable::current(physical_memory_offset) };
    let arena = unsafe {
        core::ptr::addr_of_mut!(DMA_ARENAS)
            .cast::<DmaArena>()
            .add(slot)
            .cast::<u8>()
    };
    let arena_virtual = arena as u64;
    if arena_virtual & 0xfff != 0 {
        return Err(VirtioNetError::InvalidDmaMapping);
    }
    let arena_phys = active
        .translate(arena_virtual)
        .map_err(|_| VirtioNetError::InvalidDmaMapping)?
        .ok_or(VirtioNetError::InvalidDmaMapping)?
        & !0xfff;
    for offset in (0..DMA_ARENA_SIZE).step_by(4096) {
        let expected = arena_phys
            .checked_add(offset as u64)
            .ok_or(VirtioNetError::InvalidDmaMapping)?;
        let actual = active
            .translate(arena_virtual + offset as u64)
            .map_err(|_| VirtioNetError::InvalidDmaMapping)?
            .ok_or(VirtioNetError::InvalidDmaMapping)?
            & !0xfff;
        if actual != expected {
            return Err(VirtioNetError::InvalidDmaMapping);
        }
    }
    let arena_end = arena_phys
        .checked_add(DMA_ARENA_SIZE as u64 - 1)
        .ok_or(VirtioNetError::DmaAddressTooHigh)?;
    if arena_end > u32::MAX as u64 {
        return Err(VirtioNetError::DmaAddressTooHigh);
    }

    // SAFETY: this instance has exclusive ownership of its dedicated static arena.
    unsafe { core::ptr::write_bytes(arena, 0, DMA_ARENA_SIZE) };
    unsafe { write8(io_base, DEVICE_STATUS, 0) };
    if unsafe { read8(io_base, DEVICE_STATUS) } != 0 {
        return Err(VirtioNetError::DeviceRejected);
    }
    unsafe { write8(io_base, DEVICE_STATUS, DEVICE_ACKNOWLEDGE) };
    unsafe { write8(io_base, DEVICE_STATUS, DEVICE_ACKNOWLEDGE | DEVICE_DRIVER) };

    let offered_features = unsafe { read32(io_base, HOST_FEATURES) };
    let accepted_features = offered_features & VIRTIO_NET_F_MAC;
    if accepted_features & VIRTIO_NET_F_MAC == 0 {
        unsafe { write8(io_base, DEVICE_STATUS, 0) };
        return Err(VirtioNetError::DeviceRejected);
    }
    unsafe { write32(io_base, GUEST_FEATURES, accepted_features) };

    let rx_queue_size = configure_queue(io_base, 0, RX_QUEUE_OFFSET, arena_phys)?;
    let tx_queue_size = configure_queue(io_base, 1, TX_QUEUE_OFFSET, arena_phys)?;
    if rx_queue_size < RX_BUFFER_COUNT || tx_queue_size < TX_BUFFER_COUNT {
        unsafe { write8(io_base, DEVICE_STATUS, 0) };
        return Err(VirtioNetError::QueueUnsupported);
    }
    let rx_layout = queue_layout(rx_queue_size).ok_or(VirtioNetError::QueueUnsupported)?;
    let tx_layout = queue_layout(tx_queue_size).ok_or(VirtioNetError::QueueUnsupported)?;
    if rx_layout.span > TX_QUEUE_OFFSET
        || TX_QUEUE_OFFSET + tx_layout.span > RX_BUFFER_OFFSET
        || RX_BUFFER_OFFSET + RX_BUFFER_COUNT * RX_BUFFER_SIZE > TX_BUFFER_OFFSET
        || TX_BUFFER_OFFSET + TX_BUFFER_COUNT * TX_BUFFER_SIZE > DMA_ARENA_SIZE
    {
        unsafe { write8(io_base, DEVICE_STATUS, 0) };
        return Err(VirtioNetError::QueueUnsupported);
    }

    // Give the device eight independent writable receive buffers, each beginning with the
    // negotiated ten-byte virtio-net header followed by an Ethernet frame.
    let rx_desc = unsafe { arena.add(RX_QUEUE_OFFSET).cast::<Descriptor>() };
    let rx_avail = unsafe { arena.add(RX_QUEUE_OFFSET + rx_layout.avail_offset) };
    let rx_buffer_phys = arena_phys + RX_BUFFER_OFFSET as u64;
    for index in 0..RX_BUFFER_COUNT {
        unsafe {
            core::ptr::write_volatile(
                rx_desc.add(index),
                Descriptor {
                    address: rx_buffer_phys.wrapping_add((index * RX_BUFFER_SIZE) as u64),
                    length: RX_BUFFER_SIZE as u32,
                    flags: 2,
                    next: 0,
                },
            );
            core::ptr::write_volatile(rx_avail.add(4 + index * 2).cast::<u16>(), index as u16);
        }
    }
    unsafe {
        core::ptr::write_volatile(
            rx_avail.cast::<RingHeader>(),
            RingHeader {
                flags: 1,
                index: RX_BUFFER_COUNT as u16,
            },
        )
    };

    let tx_buffer_phys = (arena_phys + TX_BUFFER_OFFSET as u64) as u32;
    let mac = core::array::from_fn(|index| unsafe { read8(io_base, CONFIG_MAC + index as u16) });
    if mac.iter().all(|byte| *byte == 0 || *byte == 0xff) {
        unsafe { write8(io_base, DEVICE_STATUS, 0) };
        return Err(VirtioNetError::DeviceRejected);
    }

    let rx_used_index = unsafe {
        core::ptr::read_volatile(
            arena
                .add(RX_QUEUE_OFFSET + rx_layout.used_offset + 2)
                .cast::<u16>(),
        )
    };
    let device = VirtioNet {
        pci_device,
        io_base,
        rx_queue_size: rx_queue_size as u16,
        rx_available_index: RX_BUFFER_COUNT as u16,
        rx_available_offset: RX_QUEUE_OFFSET + rx_layout.avail_offset,
        rx_used_index,
        rx_used_offset: RX_QUEUE_OFFSET + rx_layout.used_offset,
        rx_device_owned_mask: u8::MAX,
        tx_queue_size: tx_queue_size as u16,
        tx_available_index: 0,
        tx_used_index: 0,
        tx_used_offset: TX_QUEUE_OFFSET + tx_layout.used_offset,
        tx_next_descriptor: 0,
        tx_inflight_mask: 0,
        tx_completed_frames: 0,
        tx_buffer_phys,
        mac,
    };
    unsafe {
        write8(
            io_base,
            DEVICE_STATUS,
            DEVICE_ACKNOWLEDGE | DEVICE_DRIVER | DEVICE_DRIVER_OK,
        )
    };
    device.pci_device.enable_bus_mastering();
    // Notify the device after posting the initial RX descriptors. This makes the available
    // receive buffers visible before the backend can inject its first Ethernet frame.
    compiler_fence(Ordering::Release);
    unsafe { write16(io_base, QUEUE_NOTIFY, 0) };
    DEVICES.lock()[slot] = Some(device);
    Ok(())
}

/// Enqueues one Ethernet frame without waiting for device completion.
pub fn transmit(frame: &[u8]) -> Result<(), VirtioNetError> {
    transmit_from(VirtioNetId(0), frame)
}

pub fn transmit_from(id: VirtioNetId, frame: &[u8]) -> Result<(), VirtioNetError> {
    if !(14..=MAX_FRAME_SIZE).contains(&frame.len()) {
        return Err(VirtioNetError::InvalidFrameLength);
    }
    let mut guard = DEVICES.lock();
    let state = guard.get_mut(id.0).ok_or(VirtioNetError::InvalidInstance)?;
    let device = state.as_mut().ok_or(VirtioNetError::NotInitialized)?;
    if device.tx_queue_size < TX_BUFFER_COUNT as u16 {
        return Err(VirtioNetError::QueueUnsupported);
    }

    // SAFETY: initialized static arena is contiguous DMA memory owned by this driver.
    let arena = unsafe {
        core::ptr::addr_of_mut!(DMA_ARENAS)
            .cast::<DmaArena>()
            .add(id.0)
            .cast::<u8>()
    };
    if let Err(error) = reap_transmit_completions(device, arena) {
        return fail_locked(state, error);
    }
    let Some(descriptor_id) = free_descriptor(
        device.tx_inflight_mask,
        device.tx_next_descriptor as u8,
        TX_BUFFER_COUNT as u8,
    ) else {
        return Err(VirtioNetError::QueueFull);
    };
    let descriptor_id = descriptor_id as u16;
    let buffer = unsafe { arena.add(TX_BUFFER_OFFSET + descriptor_id as usize * TX_BUFFER_SIZE) };
    let transmitted_length = frame.len().max(MIN_FRAME_SIZE);
    unsafe { core::ptr::write_bytes(buffer, 0, NET_HEADER_SIZE + transmitted_length) };
    unsafe {
        core::ptr::copy_nonoverlapping(frame.as_ptr(), buffer.add(NET_HEADER_SIZE), frame.len())
    };
    let descriptor = unsafe {
        arena
            .add(TX_QUEUE_OFFSET)
            .cast::<Descriptor>()
            .add(descriptor_id as usize)
    };
    unsafe {
        core::ptr::write_volatile(
            descriptor,
            Descriptor {
                address: device.tx_buffer_phys as u64
                    + descriptor_id as u64 * TX_BUFFER_SIZE as u64,
                length: (NET_HEADER_SIZE + transmitted_length) as u32,
                flags: 0,
                next: 0,
            },
        );
        let avail = arena.add(
            TX_QUEUE_OFFSET
                + queue_layout(device.tx_queue_size as usize)
                    .ok_or(VirtioNetError::QueueUnsupported)?
                    .avail_offset,
        );
        let avail_slot = device.tx_available_index % device.tx_queue_size;
        core::ptr::write_volatile(
            avail.add(4 + avail_slot as usize * 2).cast::<u16>(),
            descriptor_id,
        );
        device.tx_available_index = device.tx_available_index.wrapping_add(1);
        core::ptr::write_volatile(
            avail.cast::<RingHeader>(),
            RingHeader {
                flags: 1,
                index: device.tx_available_index,
            },
        );
    }
    device.tx_inflight_mask |= 1u8 << descriptor_id;
    device.tx_next_descriptor = (descriptor_id + 1) % TX_BUFFER_COUNT as u16;
    compiler_fence(Ordering::Release);
    unsafe { write16(device.io_base, QUEUE_NOTIFY, 1) };
    Ok(())
}

fn reap_transmit_completions(
    device: &mut VirtioNet,
    arena: *mut u8,
) -> Result<usize, VirtioNetError> {
    let used_index = unsafe { arena.add(device.tx_used_offset + 2).cast::<u16>() };
    compiler_fence(Ordering::Acquire);
    let observed = unsafe { core::ptr::read_volatile(used_index) };
    let pending = used_delta(observed, device.tx_used_index, device.tx_queue_size)
        .ok_or(VirtioNetError::DeviceRejected)? as usize;
    if pending > TX_BUFFER_COUNT {
        return Err(VirtioNetError::DeviceRejected);
    }

    for _ in 0..pending {
        let ring_slot = device.tx_used_index % device.tx_queue_size;
        let used_id_offset = device.tx_used_offset + 4 + ring_slot as usize * 8;
        let used_id = unsafe { core::ptr::read_volatile(arena.add(used_id_offset).cast::<u32>()) };
        let used_length =
            unsafe { core::ptr::read_volatile(arena.add(used_id_offset + 4).cast::<u32>()) };
        if used_id >= TX_BUFFER_COUNT as u32 || used_length != 0 {
            return Err(VirtioNetError::DeviceRejected);
        }
        let Some(remaining_mask) = complete_descriptor(
            device.tx_inflight_mask,
            used_id as u8,
            TX_BUFFER_COUNT as u8,
        ) else {
            return Err(VirtioNetError::DeviceRejected);
        };
        device.tx_inflight_mask = remaining_mask;
        device.tx_used_index = device.tx_used_index.wrapping_add(1);
        device.tx_completed_frames = device.tx_completed_frames.saturating_add(1);
    }
    Ok(pending)
}

/// Copies one completed receive frame into `output`, or returns `Ok(None)` when no frame waits.
/// The ten-byte VirtIO network header is removed before the Ethernet frame is returned.
pub fn receive(output: &mut [u8]) -> Result<Option<usize>, VirtioNetError> {
    receive_from(VirtioNetId(0), output)
}

pub fn receive_from(id: VirtioNetId, output: &mut [u8]) -> Result<Option<usize>, VirtioNetError> {
    let mut guard = DEVICES.lock();
    let state = guard.get_mut(id.0).ok_or(VirtioNetError::InvalidInstance)?;
    let device = state.as_mut().ok_or(VirtioNetError::NotInitialized)?;
    // SAFETY: initialized static arena is contiguous DMA memory owned by this driver.
    let arena = unsafe {
        core::ptr::addr_of_mut!(DMA_ARENAS)
            .cast::<DmaArena>()
            .add(id.0)
            .cast::<u8>()
    };
    if let Err(error) = reap_transmit_completions(device, arena) {
        return fail_locked(state, error);
    }
    let used_index_ptr = unsafe { arena.add(device.rx_used_offset + 2).cast::<u16>() };
    compiler_fence(Ordering::Acquire);
    let device_used_index = unsafe { core::ptr::read_volatile(used_index_ptr) };
    let Some(pending) = used_delta(
        device_used_index,
        device.rx_used_index,
        device.rx_queue_size,
    ) else {
        return fail_locked(state, VirtioNetError::MalformedReceive);
    };
    if pending == 0 {
        return Ok(None);
    }

    let ring_slot = device.rx_used_index % device.rx_queue_size;
    let used_element = unsafe { arena.add(device.rx_used_offset + 4 + ring_slot as usize * 8) };
    let descriptor_id = unsafe { core::ptr::read_volatile(used_element.cast::<u32>()) } as usize;
    let used_length =
        unsafe { core::ptr::read_volatile(used_element.add(4).cast::<u32>()) as usize };
    if descriptor_id >= RX_BUFFER_COUNT {
        return fail_locked(state, VirtioNetError::MalformedReceive);
    }
    let descriptor_bit = 1u8 << descriptor_id;
    if device.rx_device_owned_mask & descriptor_bit == 0 {
        return fail_locked(state, VirtioNetError::MalformedReceive);
    }
    device.rx_device_owned_mask &= !descriptor_bit;
    if !(NET_HEADER_SIZE + 14..=RX_BUFFER_SIZE).contains(&used_length) {
        return fail_locked(state, VirtioNetError::MalformedReceive);
    }
    let frame_length = used_length - NET_HEADER_SIZE;
    if output.len() < frame_length {
        repost_receive_buffer(device, arena, descriptor_id);
        return Err(VirtioNetError::ReceiveBufferTooSmall);
    }

    let source =
        unsafe { arena.add(RX_BUFFER_OFFSET + descriptor_id * RX_BUFFER_SIZE + NET_HEADER_SIZE) };
    unsafe { core::ptr::copy_nonoverlapping(source, output.as_mut_ptr(), frame_length) };
    repost_receive_buffer(device, arena, descriptor_id);
    Ok(Some(frame_length))
}

fn repost_receive_buffer(device: &mut VirtioNet, arena: *mut u8, descriptor_id: usize) {
    let avail = unsafe { arena.add(device.rx_available_offset) };
    let slot = device.rx_available_index % device.rx_queue_size;
    unsafe {
        core::ptr::write_volatile(
            avail.add(4 + slot as usize * 2).cast::<u16>(),
            descriptor_id as u16,
        );
    }
    device.rx_device_owned_mask |= 1u8 << descriptor_id;
    device.rx_available_index = device.rx_available_index.wrapping_add(1);
    unsafe {
        core::ptr::write_volatile(
            avail.cast::<RingHeader>(),
            RingHeader {
                flags: 1,
                index: device.rx_available_index,
            },
        );
    }
    device.rx_used_index = device.rx_used_index.wrapping_add(1);
    compiler_fence(Ordering::Release);
    unsafe { write16(device.io_base, QUEUE_NOTIFY, 0) };
}

/// Returns the MAC address read from the attached device configuration space.
pub fn mac_address() -> Option<[u8; 6]> {
    mac_address_for(VirtioNetId(0))
}

pub fn mac_address_for(id: VirtioNetId) -> Option<[u8; 6]> {
    DEVICES.lock().get(id.0)?.as_ref().map(|device| device.mac)
}

/// Returns the TX descriptors confirmed by the device since initialization.
pub fn completed_transmit_frames() -> Option<u64> {
    completed_transmit_frames_for(VirtioNetId(0))
}

pub fn completed_transmit_frames_for(id: VirtioNetId) -> Option<u64> {
    let mut devices = DEVICES.lock();
    let state = devices.get_mut(id.0)?;
    let device = state.as_mut()?;
    let arena = unsafe {
        core::ptr::addr_of_mut!(DMA_ARENAS)
            .cast::<DmaArena>()
            .add(id.0)
            .cast::<u8>()
    };
    if let Err(error) = reap_transmit_completions(device, arena) {
        let _ = fail_locked::<()>(state, error);
        return None;
    }
    state.as_ref().map(|device| device.tx_completed_frames)
}

fn fail_locked<T>(
    state: &mut Option<VirtioNet>,
    error: VirtioNetError,
) -> Result<T, VirtioNetError> {
    if let Some(device) = state.as_ref() {
        // Reset the device before revoking bus mastering so it stops using its DMA queues.
        unsafe { write8(device.io_base, DEVICE_STATUS, 0) };
        device.pci_device.disable_bus_mastering();
    }
    *state = None;
    Err(error)
}

fn configure_queue(
    io_base: u16,
    queue_index: u16,
    queue_offset: usize,
    arena_phys: u64,
) -> Result<usize, VirtioNetError> {
    unsafe { write16(io_base, QUEUE_SELECT, queue_index) };
    let queue_size = unsafe { read16(io_base, QUEUE_SIZE) } as usize;
    if queue_size == 0 || queue_size > QUEUE_SIZE_LIMIT {
        unsafe { write8(io_base, DEVICE_STATUS, 0) };
        return Err(VirtioNetError::QueueUnsupported);
    }
    let queue_phys = arena_phys
        .checked_add(queue_offset as u64)
        .ok_or(VirtioNetError::DmaAddressTooHigh)?;
    if queue_phys & 0xfff != 0 || queue_phys + 0xfff > u32::MAX as u64 {
        return Err(VirtioNetError::DmaAddressTooHigh);
    }
    unsafe { write32(io_base, QUEUE_PFN, (queue_phys >> 12) as u32) };
    Ok(queue_size)
}

fn queue_layout(queue_size: usize) -> Option<QueueLayout> {
    if queue_size == 0 || queue_size > QUEUE_SIZE_LIMIT {
        return None;
    }
    let descriptor_bytes = queue_size.checked_mul(core::mem::size_of::<Descriptor>())?;
    let avail_offset = descriptor_bytes;
    let avail_bytes = 4usize.checked_add(queue_size.checked_mul(2)?)?;
    let used_offset = align_up(avail_offset.checked_add(avail_bytes)?, 4096)?;
    let used_bytes = 4usize.checked_add(queue_size.checked_mul(8)?)?;
    let span = align_up(used_offset.checked_add(used_bytes)?, 4096)?;
    Some(QueueLayout {
        avail_offset,
        used_offset,
        span,
    })
}

const fn align_up(value: usize, alignment: usize) -> Option<usize> {
    match value.checked_add(alignment - 1) {
        Some(sum) => Some(sum & !(alignment - 1)),
        None => None,
    }
}

fn legacy_io_base(device: &PciDevice) -> Result<u16, VirtioNetError> {
    let base = match device.bar(0) {
        Some(PciBar::Io { base }) => base,
        _ => return Err(VirtioNetError::NoIoBar),
    };
    let end = base
        .checked_add(0x20)
        .ok_or(VirtioNetError::UnsupportedPortRange)?;
    if end > 0x1_0000 {
        return Err(VirtioNetError::UnsupportedPortRange);
    }
    Ok(base as u16)
}

#[inline]
unsafe fn read8(base: u16, offset: u16) -> u8 {
    unsafe { Port::<u8>::new(base + offset).read() }
}

#[inline]
unsafe fn read16(base: u16, offset: u16) -> u16 {
    unsafe { Port::<u16>::new(base + offset).read() }
}

#[inline]
unsafe fn read32(base: u16, offset: u16) -> u32 {
    unsafe { Port::<u32>::new(base + offset).read() }
}

#[inline]
unsafe fn write8(base: u16, offset: u16, value: u8) {
    unsafe { Port::<u8>::new(base + offset).write(value) }
}

#[inline]
unsafe fn write16(base: u16, offset: u16, value: u16) {
    unsafe { Port::<u16>::new(base + offset).write(value) }
}

#[inline]
unsafe fn write32(base: u16, offset: u16, value: u32) {
    unsafe { Port::<u32>::new(base + offset).write(value) }
}

#[cfg(test)]
mod tests {
    use super::{queue_layout, RX_BUFFER_OFFSET, TX_BUFFER_OFFSET, TX_QUEUE_OFFSET};

    #[test]
    fn maximum_legacy_queues_fit_the_static_dma_layout() {
        let layout = queue_layout(256).unwrap();
        assert_eq!(layout.span, 12 * 1024);
        assert!(layout.span <= TX_QUEUE_OFFSET);
        assert!(TX_QUEUE_OFFSET + layout.span <= RX_BUFFER_OFFSET);
        assert!(RX_BUFFER_OFFSET + 8 * 2048 <= TX_BUFFER_OFFSET);
        assert!(TX_BUFFER_OFFSET + 10 + 1514 <= 64 * 1024);
    }

    #[test]
    fn rejects_zero_and_oversized_queues() {
        assert!(queue_layout(0).is_none());
        assert!(queue_layout(257).is_none());
    }

    #[test]
    fn rejects_undersized_and_oversized_ethernet_frames() {
        assert_eq!(
            super::transmit(&[0; 13]),
            Err(super::VirtioNetError::InvalidFrameLength)
        );
        assert_eq!(
            super::transmit(&[0; 1515]),
            Err(super::VirtioNetError::InvalidFrameLength)
        );
    }
}
