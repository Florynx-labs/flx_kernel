//! Bounded DMA preparation for the modern VirtIO PCI transport.
//!
//! This milestone initializes one VirtIO-GPU control queue, builds a bounded 2D scanout and keeps
//! the validated device active behind a serialized rectangle-drawing API.

use crate::drivers::{
    pci::PciDevice,
    virtio_pci::{
        VirtioCommonConfig, VirtioMmioRegion, VirtioNotifyDoorbell, VirtioSplitQueueLayout,
        VirtioTransportError,
    },
    virtio_queue::used_delta,
};
use crate::mm::{frame::FRAME_SIZE, mmio::MmioMapping, paging::ActivePageTable};
use crate::sync::Spinlock;
use core::hint::spin_loop;
use core::sync::atomic::{compiler_fence, fence, Ordering};

const GPU_CONTROL_ARENA_BYTES: usize = 16 * 1024;
const GPU_FRAMEBUFFER_BYTES: usize = 4_096_000;
const GPU_RESOURCE_WIDTH: u32 = 1280;
const GPU_RESOURCE_HEIGHT: u32 = 800;
const GPU_COMMAND_BYTES: usize = 4096;
const GPU_CONTROL_QUEUE: u16 = 0;
const GPU_RESOURCE_ID: u32 = 1;
const GPU_COMMAND_OFFSET: usize = 4096;
const GPU_RESPONSE_OFFSET: usize = 8192;
const GPU_RESPONSE_BYTES: usize = 512;
const GPU_GET_DISPLAY_INFO: u32 = 0x0100;
const GPU_RESP_OK_DISPLAY_INFO: u32 = 0x1101;
const GPU_DISPLAY_COUNT: usize = 16;
const GPU_DISPLAY_INFO_BYTES: usize = 24 + GPU_DISPLAY_COUNT * 24;
const GPU_RESOURCE_CREATE_2D: u32 = 0x0101;
const GPU_SET_SCANOUT: u32 = 0x0103;
const GPU_RESOURCE_FLUSH: u32 = 0x0104;
const GPU_TRANSFER_TO_HOST_2D: u32 = 0x0105;
const GPU_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const GPU_RESP_OK_NODATA: u32 = 0x1100;
const GPU_QUEUE_POLL_LIMIT: usize = 10_000_000;

#[repr(C, align(4096))]
struct DmaArena([u8; GPU_CONTROL_ARENA_BYTES]);

static mut GPU_CONTROL_ARENA: DmaArena = DmaArena([0; GPU_CONTROL_ARENA_BYTES]);

#[repr(C, align(4096))]
struct Framebuffer([u8; GPU_FRAMEBUFFER_BYTES]);

static mut GPU_FRAMEBUFFER: Framebuffer = Framebuffer([0; GPU_FRAMEBUFFER_BYTES]);

#[repr(C)]
struct VirtqueueDescriptor {
    address: u64,
    length: u32,
    flags: u16,
    next: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreparedVirtioQueue {
    pub layout: VirtioSplitQueueLayout,
    pub doorbell: VirtioNotifyDoorbell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuDisplayInfo {
    pub queue_size: u16,
    pub accepted_features: u64,
    pub mode: Option<(u32, u32)>,
    pub scanout_active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuScanout {
    pub scanout: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuScanoutList {
    pub scanouts: [Option<GpuScanout>; GPU_DISPLAY_COUNT],
    pub count: u8,
}

/// Initializes the QEMU VirtIO-GPU control queue and leaves its test-pattern scanout active.
///
/// # Safety
/// Call only for an exclusively owned VirtIO-GPU function (`1af4:1050`) while no other driver
/// controls it. The DMA arenas are validated, and the device's mappings must remain reserved while
/// initialized. Bus mastering stays enabled until `shutdown_gpu` resets the transport.
pub unsafe fn probe_gpu_display_info(
    device: &PciDevice,
    common_region: &VirtioMmioRegion,
    notify_region: &VirtioMmioRegion,
    physical_memory_offset: u64,
) -> Result<GpuDisplayInfo, VirtioTransportError> {
    if ACTIVE_GPU.lock().is_some() {
        return Err(VirtioTransportError::GpuAlreadyInitialized);
    }
    if device.vendor_id != 0x1af4 || device.device_id != 0x1050 {
        return Err(VirtioTransportError::InvalidCommonMapping);
    }
    if !device.enable_memory_decode() {
        return Err(VirtioTransportError::InvalidCommonMapping);
    }

    // SAFETY: the validated VirtIO vendor capability identifies both BAR ranges.
    let common_mapping = unsafe {
        MmioMapping::map(
            physical_memory_offset,
            common_region.physical_start,
            common_region.length as usize,
        )
    }
    .map_err(|_| VirtioTransportError::InvalidCommonMapping)?;
    let config = match VirtioCommonConfig::new(common_region, &common_mapping) {
        Ok(config) => config,
        Err(error) => {
            if device.bus_mastering_enabled() {
                core::mem::forget(common_mapping);
            }
            return Err(error);
        }
    };

    // UEFI may leave bus mastering enabled for its GOP driver. ExitBootServices has ended
    // firmware use, so reset this identified GPU first, then remove the inherited DMA grant.
    if let Err(error) = config.reset() {
        core::mem::forget(common_mapping);
        return Err(error);
    }
    if device.bus_mastering_enabled() {
        device.disable_bus_mastering();
        if device.bus_mastering_enabled() {
            core::mem::forget(common_mapping);
            return Err(VirtioTransportError::BusMasterEnableFailed);
        }
    }
    // SAFETY: the validated notify capability belongs to the now-quiesced, exclusively owned GPU.
    let notify_mapping = unsafe {
        MmioMapping::map(
            physical_memory_offset,
            notify_region.physical_start,
            notify_region.length as usize,
        )
    }
    .map_err(|_| VirtioTransportError::InvalidCommonMapping)?;

    let request = (|| {
        let features = config.negotiate_features(
            crate::drivers::virtio_pci::VIRTIO_F_VERSION_1,
            crate::drivers::virtio_pci::VIRTIO_F_VERSION_1,
        )?;
        // SAFETY: single-threaded boot, exclusive device ownership, and bus mastering is off.
        let queue =
            unsafe { prepare_gpu_control_queue(&config, notify_region, physical_memory_offset) }?;
        let mut runtime = QueueRuntime::new(queue);
        let mode = submit_display_info(
            device,
            &config,
            &notify_mapping,
            notify_region,
            &mut runtime,
        )?;
        let scanout_active = if let Some((width, height)) = mode {
            configure_scanout(
                device,
                &config,
                &notify_mapping,
                notify_region,
                &mut runtime,
                physical_memory_offset,
                width,
                height,
            )?
        } else {
            false
        };
        Ok((
            GpuDisplayInfo {
                queue_size: runtime.queue.layout.size,
                accepted_features: features.accepted,
                mode,
                scanout_active,
            },
            runtime,
        ))
    })();
    match request {
        Ok((info, runtime)) if info.scanout_active => {
            let (width, height) = info.mode.expect("active scanout has a mode");
            drop(config);
            *ACTIVE_GPU.lock() = Some(ActiveVirtioGpu {
                device: *device,
                common_region: *common_region,
                notify_region: *notify_region,
                common_mapping,
                notify_mapping,
                runtime,
                width,
                height,
            });
            Ok(info)
        }
        Ok((info, _runtime)) => {
            let reset = config.reset();
            drop(config);
            if let Err(error) = reset {
                core::mem::forget(common_mapping);
                core::mem::forget(notify_mapping);
                return Err(error);
            }
            if device.bus_mastering_enabled() {
                device.disable_bus_mastering();
                if device.bus_mastering_enabled() {
                    core::mem::forget(common_mapping);
                    core::mem::forget(notify_mapping);
                    return Err(VirtioTransportError::BusMasterEnableFailed);
                }
            }
            Ok(info)
        }
        Err(error) => {
            let reset = config.reset();
            drop(config);
            if let Err(reset_error) = reset {
                core::mem::forget(common_mapping);
                core::mem::forget(notify_mapping);
                return Err(reset_error);
            }
            if device.bus_mastering_enabled() {
                device.disable_bus_mastering();
                if device.bus_mastering_enabled() {
                    core::mem::forget(common_mapping);
                    core::mem::forget(notify_mapping);
                    return Err(VirtioTransportError::BusMasterEnableFailed);
                }
            }
            Err(error)
        }
    }
}

/// Prepares, enables, and validates an empty modern VirtIO-GPU control queue.
///
/// # Safety
/// Call only during single-threaded boot with the device exclusively owned, features negotiated,
/// memory decoding enabled, and PCI bus mastering disabled. The caller must reset the device
/// before this static arena is reused or its MMIO window is released.
pub unsafe fn prepare_gpu_control_queue(
    common: &VirtioCommonConfig<'_>,
    notify_region: &VirtioMmioRegion,
    physical_memory_offset: u64,
) -> Result<PreparedVirtioQueue, VirtioTransportError> {
    // SAFETY: the function's contract requires one-time initialization before any queue is active.
    let arena = core::ptr::addr_of_mut!(GPU_CONTROL_ARENA).cast::<u8>();
    let virtual_base = arena as u64;
    if virtual_base & (FRAME_SIZE - 1) != 0 {
        return Err(VirtioTransportError::DmaMappingFailed);
    }

    // SAFETY: the caller supplies the bootloader's active physical-memory mapping.
    let page_table = unsafe { ActivePageTable::current(physical_memory_offset) };
    let first = page_table
        .translate(virtual_base)
        .map_err(|_| VirtioTransportError::DmaMappingFailed)?
        .ok_or(VirtioTransportError::DmaMappingFailed)?
        & !(FRAME_SIZE - 1);
    for offset in (0..GPU_CONTROL_ARENA_BYTES).step_by(FRAME_SIZE as usize) {
        let expected = first
            .checked_add(offset as u64)
            .ok_or(VirtioTransportError::DmaMappingFailed)?;
        let actual = page_table
            .translate(virtual_base + offset as u64)
            .map_err(|_| VirtioTransportError::DmaMappingFailed)?
            .ok_or(VirtioTransportError::DmaMappingFailed)?
            & !(FRAME_SIZE - 1);
        if actual != expected {
            return Err(VirtioTransportError::DmaMappingFailed);
        }
    }

    // SAFETY: the arena is exclusively owned by this driver during this boot-time probe.
    unsafe { core::ptr::write_bytes(arena, 0, GPU_CONTROL_ARENA_BYTES) };
    let layout = common.plan_split_queue(GPU_CONTROL_QUEUE, first, GPU_CONTROL_ARENA_BYTES)?;
    compiler_fence(Ordering::Release);
    let notify_offset = common.configure_split_queue(GPU_CONTROL_QUEUE, layout)?;
    let doorbell = notify_region
        .queue_doorbell(notify_offset, GPU_CONTROL_QUEUE)
        .map_err(VirtioTransportError::NotifyRegion)?;
    Ok(PreparedVirtioQueue { layout, doorbell })
}

struct GpuPacket {
    bytes: [u8; GPU_COMMAND_BYTES],
    length: usize,
}

impl GpuPacket {
    fn new(command_type: u32) -> Self {
        let mut packet = Self {
            bytes: [0; GPU_COMMAND_BYTES],
            length: 24,
        };
        packet.bytes[..4].copy_from_slice(&command_type.to_le_bytes());
        packet
    }

    fn push_u32(&mut self, value: u32) -> Result<(), VirtioTransportError> {
        let end = self
            .length
            .checked_add(4)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(VirtioTransportError::InvalidGpuResponse)?;
        self.bytes[self.length..end].copy_from_slice(&value.to_le_bytes());
        self.length = end;
        Ok(())
    }

    fn push_u64(&mut self, value: u64) -> Result<(), VirtioTransportError> {
        let end = self
            .length
            .checked_add(8)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(VirtioTransportError::InvalidGpuResponse)?;
        self.bytes[self.length..end].copy_from_slice(&value.to_le_bytes());
        self.length = end;
        Ok(())
    }

    fn set_u32(&mut self, offset: usize, value: u32) -> Result<(), VirtioTransportError> {
        let end = offset
            .checked_add(4)
            .filter(|end| *end <= self.length)
            .ok_or(VirtioTransportError::InvalidGpuResponse)?;
        self.bytes[offset..end].copy_from_slice(&value.to_le_bytes());
        Ok(())
    }

    fn push_rect_at(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<(), VirtioTransportError> {
        self.push_u32(x)?;
        self.push_u32(y)?;
        self.push_u32(width)?;
        self.push_u32(height)
    }

    fn push_rect(&mut self, width: u32, height: u32) -> Result<(), VirtioTransportError> {
        self.push_rect_at(0, 0, width, height)
    }
}

struct QueueRuntime {
    queue: PreparedVirtioQueue,
    available_index: u16,
    used_index: u16,
    last_response_length: usize,
    ready: bool,
}

impl QueueRuntime {
    fn new(queue: PreparedVirtioQueue) -> Self {
        Self {
            queue,
            available_index: 0,
            used_index: 0,
            last_response_length: 0,
            ready: false,
        }
    }
}

struct ActiveVirtioGpu {
    device: PciDevice,
    common_region: VirtioMmioRegion,
    notify_region: VirtioMmioRegion,
    common_mapping: MmioMapping,
    notify_mapping: MmioMapping,
    runtime: QueueRuntime,
    width: u32,
    height: u32,
}

static ACTIVE_GPU: Spinlock<Option<ActiveVirtioGpu>> = Spinlock::new(None);

/// Queries the active display information for each bounded VirtIO-GPU scanout.
pub fn active_scanouts() -> Result<GpuScanoutList, VirtioTransportError> {
    let mut active = ACTIVE_GPU.lock();
    let gpu = active
        .as_mut()
        .ok_or(VirtioTransportError::GpuNotInitialized)?;
    let common = VirtioCommonConfig::new(&gpu.common_region, &gpu.common_mapping)?;
    let packet = GpuPacket::new(GPU_GET_DISPLAY_INFO);
    let response_type = submit_packet(
        &gpu.device,
        &common,
        &gpu.notify_mapping,
        &gpu.notify_region,
        &mut gpu.runtime,
        &packet,
    )?;
    if response_type != GPU_RESP_OK_DISPLAY_INFO
        || last_response_length(&gpu.runtime)? < GPU_DISPLAY_INFO_BYTES
    {
        return Err(VirtioTransportError::InvalidGpuResponse);
    }
    // SAFETY: the queue completion bounded the response to the dedicated response buffer.
    let response = unsafe {
        core::ptr::addr_of_mut!(GPU_CONTROL_ARENA)
            .cast::<u8>()
            .add(GPU_RESPONSE_OFFSET)
            .cast_const()
    };
    let mut scanouts = [None; GPU_DISPLAY_COUNT];
    let mut count = 0u8;
    for (scanout, slot) in scanouts.iter_mut().enumerate() {
        let offset = 24 + scanout * 24;
        if read_response_u32(response, offset + 16) == 0 {
            continue;
        }
        let width = read_response_u32(response, offset + 8);
        let height = read_response_u32(response, offset + 12);
        if width == 0 || height == 0 {
            continue;
        }
        *slot = Some(GpuScanout {
            scanout: scanout as u32,
            width,
            height,
        });
        count += 1;
    }
    Ok(GpuScanoutList { scanouts, count })
}

/// Fills a bounded rectangle on the active QEMU VirtIO-GPU scanout.
/// Pixels use ARGB `0xAARRGGBB`; the framebuffer is converted to BGRA bytes.
pub fn fill_rect(
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    argb: u32,
) -> Result<(), VirtioTransportError> {
    let mut active = ACTIVE_GPU.lock();
    let gpu = active
        .as_mut()
        .ok_or(VirtioTransportError::GpuNotInitialized)?;
    if width == 0
        || height == 0
        || x.checked_add(width).is_none_or(|right| right > gpu.width)
        || y.checked_add(height)
            .is_none_or(|bottom| bottom > gpu.height)
    {
        return Err(VirtioTransportError::InvalidGpuRectangle);
    }
    let pixel = argb.to_le_bytes();
    // SAFETY: framebuffer capacity and mode were bounded during initialization. The GPU lock
    // serializes CPU writes with queue submission, and the device remains active until shutdown.
    unsafe {
        let framebuffer = core::ptr::addr_of_mut!(GPU_FRAMEBUFFER).cast::<u8>();
        for row in y..y + height {
            for column in x..x + width {
                let offset = ((row * GPU_RESOURCE_WIDTH + column) as usize) * 4;
                core::ptr::copy_nonoverlapping(pixel.as_ptr(), framebuffer.add(offset), 4);
            }
        }
    }

    let common = VirtioCommonConfig::new(&gpu.common_region, &gpu.common_mapping)?;
    let mut transfer = GpuPacket::new(GPU_TRANSFER_TO_HOST_2D);
    transfer.push_rect_at(x, y, width, height)?;
    transfer.push_u64(0)?;
    transfer.push_u32(GPU_RESOURCE_ID)?;
    transfer.push_u32(0)?;
    expect_nodata(submit_packet(
        &gpu.device,
        &common,
        &gpu.notify_mapping,
        &gpu.notify_region,
        &mut gpu.runtime,
        &transfer,
    )?)?;

    let mut flush = GpuPacket::new(GPU_RESOURCE_FLUSH);
    flush.push_rect_at(x, y, width, height)?;
    flush.push_u32(GPU_RESOURCE_ID)?;
    flush.push_u32(0)?;
    expect_nodata(submit_packet(
        &gpu.device,
        &common,
        &gpu.notify_mapping,
        &gpu.notify_region,
        &mut gpu.runtime,
        &flush,
    )?)
}

/// Changes the visible scanout rectangle within the preallocated 1280x800 resource.
/// This changes the source region attached to scanout 0; it does not request a physical monitor
/// timing mode. Framebuffer storage and DMA mappings remain fixed during the operation.
pub fn set_scanout_region(width: u32, height: u32) -> Result<(), VirtioTransportError> {
    if width == 0 || height == 0 || width > GPU_RESOURCE_WIDTH || height > GPU_RESOURCE_HEIGHT {
        return Err(VirtioTransportError::InvalidGpuMode);
    }
    let mut active = ACTIVE_GPU.lock();
    let gpu = active
        .as_mut()
        .ok_or(VirtioTransportError::GpuNotInitialized)?;
    let common = VirtioCommonConfig::new(&gpu.common_region, &gpu.common_mapping)?;
    let mut set_scanout = GpuPacket::new(GPU_SET_SCANOUT);
    set_scanout.push_rect(width, height)?;
    set_scanout.push_u32(0)?;
    set_scanout.push_u32(GPU_RESOURCE_ID)?;
    expect_nodata(submit_packet(
        &gpu.device,
        &common,
        &gpu.notify_mapping,
        &gpu.notify_region,
        &mut gpu.runtime,
        &set_scanout,
    )?)?;
    gpu.width = width;
    gpu.height = height;

    let mut transfer = GpuPacket::new(GPU_TRANSFER_TO_HOST_2D);
    transfer.push_rect(width, height)?;
    transfer.push_u64(0)?;
    transfer.push_u32(GPU_RESOURCE_ID)?;
    transfer.push_u32(0)?;
    expect_nodata(submit_packet(
        &gpu.device,
        &common,
        &gpu.notify_mapping,
        &gpu.notify_region,
        &mut gpu.runtime,
        &transfer,
    )?)?;

    let mut flush = GpuPacket::new(GPU_RESOURCE_FLUSH);
    flush.push_rect(width, height)?;
    flush.push_u32(GPU_RESOURCE_ID)?;
    flush.push_u32(0)?;
    expect_nodata(submit_packet(
        &gpu.device,
        &common,
        &gpu.notify_mapping,
        &gpu.notify_region,
        &mut gpu.runtime,
        &flush,
    )?)
}

/// Resets the GPU, revokes PCI bus mastering, then releases its MMIO mappings.
pub fn shutdown_gpu() -> Result<(), VirtioTransportError> {
    let mut active = ACTIVE_GPU.lock();
    let Some(gpu) = active.as_ref() else {
        return Ok(());
    };
    let common = VirtioCommonConfig::new(&gpu.common_region, &gpu.common_mapping)?;
    common.reset()?;
    drop(common);
    if gpu.device.bus_mastering_enabled() {
        gpu.device.disable_bus_mastering();
        if gpu.device.bus_mastering_enabled() {
            return Err(VirtioTransportError::BusMasterEnableFailed);
        }
    }
    active.take();
    Ok(())
}

fn submit_display_info(
    device: &PciDevice,
    common: &VirtioCommonConfig<'_>,
    notify_mapping: &MmioMapping,
    notify_region: &VirtioMmioRegion,
    runtime: &mut QueueRuntime,
) -> Result<Option<(u32, u32)>, VirtioTransportError> {
    let packet = GpuPacket::new(GPU_GET_DISPLAY_INFO);
    let response_type = submit_packet(
        device,
        common,
        notify_mapping,
        notify_region,
        runtime,
        &packet,
    )?;
    if response_type != GPU_RESP_OK_DISPLAY_INFO {
        return Err(VirtioTransportError::InvalidGpuResponse);
    }
    // SAFETY: the completed DMA response lies inside the owned static control arena.
    let arena = core::ptr::addr_of_mut!(GPU_CONTROL_ARENA).cast::<u8>();
    let response = unsafe { arena.add(GPU_RESPONSE_OFFSET).cast_const() };
    let response_length = last_response_length(runtime)?;
    if response_length < 44 {
        return Err(VirtioTransportError::InvalidGpuResponse);
    }
    let enabled = read_response_u32(response, 40);
    let width = read_response_u32(response, 32);
    let height = read_response_u32(response, 36);
    Ok((enabled != 0 && width != 0 && height != 0).then_some((width, height)))
}

fn configure_scanout(
    device: &PciDevice,
    common: &VirtioCommonConfig<'_>,
    notify_mapping: &MmioMapping,
    notify_region: &VirtioMmioRegion,
    runtime: &mut QueueRuntime,
    physical_memory_offset: u64,
    width: u32,
    height: u32,
) -> Result<bool, VirtioTransportError> {
    if width == 0 || height == 0 || width > GPU_RESOURCE_WIDTH || height > GPU_RESOURCE_HEIGHT {
        return Err(VirtioTransportError::InvalidQueueMemory);
    }
    // SAFETY: this dedicated, page-aligned framebuffer is exclusively owned by the GPU driver.
    let framebuffer = core::ptr::addr_of_mut!(GPU_FRAMEBUFFER).cast::<u8>();
    let framebuffer_virtual = framebuffer as u64;
    if framebuffer_virtual & (FRAME_SIZE - 1) != 0 {
        return Err(VirtioTransportError::DmaMappingFailed);
    }
    // SAFETY: the caller supplied the active bootloader physical-memory mapping.
    let page_table = unsafe { ActivePageTable::current(physical_memory_offset) };
    let backing_bytes = GPU_FRAMEBUFFER_BYTES;
    let covered = backing_bytes
        .checked_add(FRAME_SIZE as usize - 1)
        .ok_or(VirtioTransportError::DmaMappingFailed)?;
    let pages = covered / FRAME_SIZE as usize;
    for page in 0..pages {
        let offset = page * FRAME_SIZE as usize;
        page_table
            .translate(framebuffer_virtual + offset as u64)
            .map_err(|_| VirtioTransportError::DmaPageTranslationFailed(offset as u32))?
            .ok_or(VirtioTransportError::DmaPageTranslationFailed(
                offset as u32,
            ))?;
    }
    paint_test_pattern(framebuffer, GPU_RESOURCE_WIDTH, GPU_RESOURCE_HEIGHT);

    let mut create = GpuPacket::new(GPU_RESOURCE_CREATE_2D);
    create.push_u32(GPU_RESOURCE_ID)?;
    create.push_u32(1)?; // B8G8R8A8_UNORM
    create.push_u32(GPU_RESOURCE_WIDTH)?;
    create.push_u32(GPU_RESOURCE_HEIGHT)?;
    expect_nodata(submit_packet(
        device,
        common,
        notify_mapping,
        notify_region,
        runtime,
        &create,
    )?)?;

    let mut attach = GpuPacket::new(GPU_RESOURCE_ATTACH_BACKING);
    attach.push_u32(GPU_RESOURCE_ID)?;
    attach.push_u32(0)?; // entry count is filled after coalescing adjacent physical pages
    append_framebuffer_backing(
        &mut attach,
        framebuffer_virtual,
        GPU_FRAMEBUFFER_BYTES,
        physical_memory_offset,
    )?;
    expect_nodata(submit_packet(
        device,
        common,
        notify_mapping,
        notify_region,
        runtime,
        &attach,
    )?)?;

    let mut set_scanout = GpuPacket::new(GPU_SET_SCANOUT);
    set_scanout.push_rect(width, height)?;
    set_scanout.push_u32(0)?; // scanout 0
    set_scanout.push_u32(GPU_RESOURCE_ID)?;
    expect_nodata(submit_packet(
        device,
        common,
        notify_mapping,
        notify_region,
        runtime,
        &set_scanout,
    )?)?;

    let mut transfer = GpuPacket::new(GPU_TRANSFER_TO_HOST_2D);
    transfer.push_rect(width, height)?;
    transfer.push_u64(0)?;
    transfer.push_u32(GPU_RESOURCE_ID)?;
    transfer.push_u32(0)?;
    expect_nodata(submit_packet(
        device,
        common,
        notify_mapping,
        notify_region,
        runtime,
        &transfer,
    )?)?;

    let mut flush = GpuPacket::new(GPU_RESOURCE_FLUSH);
    flush.push_rect(width, height)?;
    flush.push_u32(GPU_RESOURCE_ID)?;
    flush.push_u32(0)?;
    expect_nodata(submit_packet(
        device,
        common,
        notify_mapping,
        notify_region,
        runtime,
        &flush,
    )?)?;
    Ok(true)
}

fn submit_packet(
    device: &PciDevice,
    common: &VirtioCommonConfig<'_>,
    notify_mapping: &MmioMapping,
    notify_region: &VirtioMmioRegion,
    runtime: &mut QueueRuntime,
    packet: &GpuPacket,
) -> Result<u32, VirtioTransportError> {
    // SAFETY: the arena remains exclusively owned while the active GPU retains this queue.
    let arena = core::ptr::addr_of_mut!(GPU_CONTROL_ARENA).cast::<u8>();
    let arena_physical = runtime.queue.layout.descriptor_address;
    let driver_offset = usize::try_from(runtime.queue.layout.driver_address - arena_physical)
        .map_err(|_| VirtioTransportError::DmaMappingFailed)?;
    let device_offset = usize::try_from(runtime.queue.layout.device_address - arena_physical)
        .map_err(|_| VirtioTransportError::DmaMappingFailed)?;
    let command_physical = arena_physical
        .checked_add(GPU_COMMAND_OFFSET as u64)
        .ok_or(VirtioTransportError::DmaMappingFailed)?;
    let response_physical = arena_physical
        .checked_add(GPU_RESPONSE_OFFSET as u64)
        .ok_or(VirtioTransportError::DmaMappingFailed)?;
    // SAFETY: fixed command/response buffers and descriptor entries are within the 16 KiB arena.
    unsafe {
        core::ptr::copy_nonoverlapping(
            packet.bytes.as_ptr(),
            arena.add(GPU_COMMAND_OFFSET),
            packet.length,
        );
        core::ptr::write_bytes(arena.add(GPU_RESPONSE_OFFSET), 0xa5, GPU_RESPONSE_BYTES);
        let descriptors = arena.cast::<VirtqueueDescriptor>();
        core::ptr::write_volatile(
            descriptors,
            VirtqueueDescriptor {
                address: command_physical,
                length: packet.length as u32,
                flags: 1,
                next: 1,
            },
        );
        core::ptr::write_volatile(
            descriptors.add(1),
            VirtqueueDescriptor {
                address: response_physical,
                length: GPU_RESPONSE_BYTES as u32,
                flags: 2,
                next: 0,
            },
        );
        let available = arena.add(driver_offset);
        let slot = runtime.available_index % runtime.queue.layout.size;
        core::ptr::write_volatile(available.add(4 + slot as usize * 2).cast::<u16>(), 0);
        runtime.available_index = runtime.available_index.wrapping_add(1);
        compiler_fence(Ordering::Release);
        core::ptr::write_volatile(available.add(2).cast::<u16>(), runtime.available_index);
    }
    compiler_fence(Ordering::Release);
    fence(Ordering::SeqCst);
    if !runtime.ready {
        common.mark_driver_ready()?;
        device.enable_bus_mastering();
        if !device.bus_mastering_enabled() {
            return Err(VirtioTransportError::BusMasterEnableFailed);
        }
        runtime.ready = true;
    }
    let notify_offset = runtime
        .queue
        .doorbell
        .address
        .checked_sub(notify_region.physical_start)
        .and_then(|offset| usize::try_from(offset).ok())
        .ok_or(VirtioTransportError::InvalidQueueMemory)?;
    notify_mapping
        .write_u16(notify_offset, runtime.queue.doorbell.queue_index)
        .map_err(VirtioTransportError::Mmio)?;

    let used_index = unsafe { arena.add(device_offset + 2).cast::<u16>() };
    let expected = runtime.used_index.wrapping_add(1);
    let mut observed = runtime.used_index;
    for _ in 0..GPU_QUEUE_POLL_LIMIT {
        compiler_fence(Ordering::SeqCst);
        observed = unsafe { core::ptr::read_volatile(used_index) };
        if observed != runtime.used_index {
            break;
        }
        spin_loop();
    }
    if observed != expected
        || used_delta(observed, runtime.used_index, runtime.queue.layout.size) != Some(1)
    {
        return Err(VirtioTransportError::QueueTimeout);
    }
    fence(Ordering::SeqCst);
    let used_slot = runtime.used_index % runtime.queue.layout.size;
    runtime.used_index = observed;
    let used_element = unsafe {
        arena
            .add(device_offset + 4 + used_slot as usize * 8)
            .cast::<u32>()
    };
    let descriptor_id = u32::from_le(unsafe { core::ptr::read_volatile(used_element) });
    let response_length = u32::from_le(unsafe { core::ptr::read_volatile(used_element.add(1)) });
    if descriptor_id != 0 || response_length < 24 || response_length as usize > GPU_RESPONSE_BYTES {
        return Err(VirtioTransportError::InvalidQueueCompletion);
    }
    runtime.last_response_length = response_length as usize;
    let response = unsafe { arena.add(GPU_RESPONSE_OFFSET).cast_const() };
    Ok(read_response_u32(response, 0))
}

fn append_framebuffer_backing(
    packet: &mut GpuPacket,
    virtual_base: u64,
    length: usize,
    physical_memory_offset: u64,
) -> Result<(), VirtioTransportError> {
    // The bootloader can back adjacent kernel virtual pages with separate physical runs. Coalesce
    // only consecutive frames and describe each run as a separate VirtIO GPU memory entry.
    // SAFETY: the caller provides the active bootloader physical page-table mapping.
    let page_table = unsafe { ActivePageTable::current(physical_memory_offset) };
    let pages = length.div_ceil(FRAME_SIZE as usize);
    let mut run_start: Option<u64> = None;
    let mut run_length = 0usize;
    let mut entries = 0u32;
    for page in 0..pages {
        let offset = page * FRAME_SIZE as usize;
        let valid_bytes = (length - offset).min(FRAME_SIZE as usize);
        let physical = page_table
            .translate(virtual_base + offset as u64)
            .map_err(|_| VirtioTransportError::DmaPageTranslationFailed(offset as u32))?
            .ok_or(VirtioTransportError::DmaPageTranslationFailed(
                offset as u32,
            ))?
            & !(FRAME_SIZE - 1);
        let continues =
            run_start.and_then(|start| start.checked_add(run_length as u64)) == Some(physical);
        if !continues {
            if let Some(start) = run_start {
                packet.push_u64(start)?;
                packet.push_u32(run_length as u32)?;
                packet.push_u32(0)?;
                entries = entries
                    .checked_add(1)
                    .ok_or(VirtioTransportError::InvalidQueueMemory)?;
            }
            run_start = Some(physical);
            run_length = valid_bytes;
        } else {
            run_length = run_length
                .checked_add(valid_bytes)
                .ok_or(VirtioTransportError::InvalidQueueMemory)?;
        }
    }
    if let Some(start) = run_start {
        packet.push_u64(start)?;
        packet.push_u32(run_length as u32)?;
        packet.push_u32(0)?;
        entries = entries
            .checked_add(1)
            .ok_or(VirtioTransportError::InvalidQueueMemory)?;
    }
    packet.set_u32(28, entries)
}

fn last_response_length(runtime: &QueueRuntime) -> Result<usize, VirtioTransportError> {
    if runtime.last_response_length < 24 {
        return Err(VirtioTransportError::InvalidQueueCompletion);
    }
    Ok(runtime.last_response_length)
}

fn read_response_u32(response: *const u8, offset: usize) -> u32 {
    // SAFETY: callers check the response length and every queried field lies within that response.
    u32::from_le(unsafe { core::ptr::read_volatile(response.add(offset).cast::<u32>()) })
}

fn expect_nodata(response_type: u32) -> Result<(), VirtioTransportError> {
    (response_type == GPU_RESP_OK_NODATA)
        .then_some(())
        .ok_or(VirtioTransportError::InvalidGpuResponse)
}

fn paint_test_pattern(framebuffer: *mut u8, width: u32, height: u32) {
    // SAFETY: the caller validated the pixel count against the dedicated framebuffer capacity.
    unsafe {
        for y in 0..height {
            for x in 0..width {
                let red = 32 + (x * 160 / width.max(1));
                let green = 48 + (y * 144 / height.max(1));
                let blue = if (x / 80 + y / 80) & 1 == 0 { 36 } else { 72 };
                let pixel = 0xff00_0000 | (red << 16) | (green << 8) | blue;
                framebuffer
                    .add(((y * width + x) as usize) * 4)
                    .cast::<u32>()
                    .write(pixel.to_le());
            }
        }
    }
}
