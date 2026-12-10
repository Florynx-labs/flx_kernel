//! Modern VirtIO PCI transport discovery and bounded common-config setup.
//!
//! This module decodes vendor-specific PCI capabilities into checked MMIO windows and provides
//! feature and split-queue setup. It never enables bus mastering; the caller owns BAR mapping and
//! DMA arena validation.

use crate::drivers::pci::{PciBar, PciCapability, PciDevice};
use crate::mm::mmio::{MmioError, MmioMapping};

const PCI_CAP_VENDOR_SPECIFIC: u8 = 0x09;
const VIRTIO_VENDOR_ID: u16 = 0x1af4;
const CAP_COMMON: u8 = 1;
const CAP_NOTIFY: u8 = 2;
const CAP_ISR: u8 = 3;
const CAP_DEVICE: u8 = 4;
const CAP_PCI_CONFIG: u8 = 5;
const BASE_CAP_LEN: u8 = 16;
const NOTIFY_CAP_LEN: u8 = 20;
const COMMON_CFG_MIN_LENGTH: u32 = 0x38;

/// Byte offsets in the VirtIO PCI common configuration structure.
pub mod common_cfg_offset {
    pub const DEVICE_FEATURE_SELECT: u32 = 0x00;
    pub const DEVICE_FEATURE: u32 = 0x04;
    pub const DRIVER_FEATURE_SELECT: u32 = 0x08;
    pub const DRIVER_FEATURE: u32 = 0x0c;
    pub const NUM_QUEUES: u32 = 0x12;
    pub const DEVICE_STATUS: u32 = 0x14;
    pub const CONFIG_GENERATION: u32 = 0x15;
    pub const QUEUE_SELECT: u32 = 0x16;
    pub const QUEUE_SIZE: u32 = 0x18;
    pub const QUEUE_ENABLE: u32 = 0x1c;
    pub const QUEUE_NOTIFY_OFF: u32 = 0x1e;
    pub const QUEUE_DESC: u32 = 0x20;
    pub const QUEUE_DRIVER: u32 = 0x28;
    pub const QUEUE_DEVICE: u32 = 0x30;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioFeaturePlan {
    pub offered: u64,
    pub accepted: u64,
    pub required: u64,
}

pub const VIRTIO_F_VERSION_1: u64 = 1 << 32;
const STATUS_ACKNOWLEDGE: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_FEATURES_OK: u8 = 8;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FAILED: u8 = 128;
const STATUS_POLL_LIMIT: usize = 10_000;
const MODERN_QUEUE_SIZE_LIMIT: u16 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioTransportError {
    InvalidCommonMapping,
    Mmio(MmioError),
    FeaturePlan(VirtioPciError),
    ResetTimeout,
    FeaturesRejected,
    QueueUnavailable,
    QueueAlreadyEnabled,
    QueueSizeUnsupported,
    InvalidQueueMemory,
    QueueEnableRejected,
    QueueAddressRejected,
    DriverReadyRejected,
    BusMasterAlreadyEnabled,
    BusMasterEnableFailed,
    QueueTimeout,
    InvalidQueueCompletion,
    InvalidGpuResponse,
    GpuNotInitialized,
    GpuAlreadyInitialized,
    InvalidGpuRectangle,
    InvalidGpuMode,
    DmaMappingFailed,
    DmaPageTranslationFailed(u32),
    NotifyRegion(VirtioPciError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioSplitQueueLayout {
    pub size: u16,
    pub descriptor_address: u64,
    pub driver_address: u64,
    pub device_address: u64,
    pub required_bytes: usize,
}

impl VirtioSplitQueueLayout {
    /// Plans an event-index-disabled split ring in one physically contiguous DMA arena.
    pub fn new(
        physical_base: u64,
        maximum_size: u16,
        arena_bytes: usize,
    ) -> Result<Self, VirtioTransportError> {
        if physical_base & 0xf != 0 || maximum_size == 0 {
            return Err(VirtioTransportError::InvalidQueueMemory);
        }
        let bounded_max = maximum_size.min(MODERN_QUEUE_SIZE_LIMIT);
        let shift = 15 - bounded_max.leading_zeros();
        let size = 1u16
            .checked_shl(shift)
            .ok_or(VirtioTransportError::QueueSizeUnsupported)?;
        let descriptor_bytes = (size as usize)
            .checked_mul(16)
            .ok_or(VirtioTransportError::InvalidQueueMemory)?;
        let driver_offset = descriptor_bytes;
        let driver_bytes = 4usize
            .checked_add(size as usize * 2)
            .ok_or(VirtioTransportError::InvalidQueueMemory)?;
        let before_device = driver_offset
            .checked_add(driver_bytes)
            .ok_or(VirtioTransportError::InvalidQueueMemory)?;
        let device_offset = before_device
            .checked_add(3)
            .map(|value| value & !3)
            .ok_or(VirtioTransportError::InvalidQueueMemory)?;
        let device_bytes = 4usize
            .checked_add(size as usize * 8)
            .ok_or(VirtioTransportError::InvalidQueueMemory)?;
        let required_bytes = device_offset
            .checked_add(device_bytes)
            .ok_or(VirtioTransportError::InvalidQueueMemory)?;
        if required_bytes > arena_bytes
            || physical_base.checked_add(required_bytes as u64).is_none()
        {
            return Err(VirtioTransportError::InvalidQueueMemory);
        }
        Ok(Self {
            size,
            descriptor_address: physical_base,
            driver_address: physical_base
                .checked_add(driver_offset as u64)
                .ok_or(VirtioTransportError::InvalidQueueMemory)?,
            device_address: physical_base
                .checked_add(device_offset as u64)
                .ok_or(VirtioTransportError::InvalidQueueMemory)?,
            required_bytes,
        })
    }
}

/// Validated access to one mapped modern VirtIO PCI common-config region.
pub struct VirtioCommonConfig<'a> {
    mapping: &'a MmioMapping,
}

impl<'a> VirtioCommonConfig<'a> {
    pub fn new(
        region: &VirtioMmioRegion,
        mapping: &'a MmioMapping,
    ) -> Result<Self, VirtioTransportError> {
        if region.kind != VirtioRegionKind::Common
            || region.length < COMMON_CFG_MIN_LENGTH
            || mapping.physical_start() != region.physical_start
            || mapping.len() < region.length as usize
        {
            return Err(VirtioTransportError::InvalidCommonMapping);
        }
        Ok(Self { mapping })
    }

    /// Performs the VirtIO status and feature handshake, stopping at FEATURES_OK.
    ///
    /// The device is deliberately not marked DRIVER_OK. VERSION_1 should be included in
    /// `required` for modern PCI transports; queue setup is a separate operation.
    pub fn negotiate_features(
        &self,
        requested: u64,
        required: u64,
    ) -> Result<VirtioFeaturePlan, VirtioTransportError> {
        negotiate_features_with_io(self, requested, required)
    }

    /// Resets the transport to status zero before unmapping or abandoning the device.
    pub fn reset(&self) -> Result<(), VirtioTransportError> {
        reset_with_io(self)
    }

    /// Marks a fully configured device ready after all queues and DMA memory are prepared.
    pub fn mark_driver_ready(&self) -> Result<(), VirtioTransportError> {
        let status = self
            .read_u8(common_cfg_offset::DEVICE_STATUS)
            .map_err(VirtioTransportError::Mmio)?;
        if status & STATUS_FEATURES_OK == 0 {
            return Err(VirtioTransportError::DriverReadyRejected);
        }
        self.write_u8(common_cfg_offset::DEVICE_STATUS, status | STATUS_DRIVER_OK)
            .map_err(VirtioTransportError::Mmio)?;
        if self
            .read_u8(common_cfg_offset::DEVICE_STATUS)
            .map_err(VirtioTransportError::Mmio)?
            & STATUS_DRIVER_OK
            == 0
        {
            return Err(VirtioTransportError::DriverReadyRejected);
        }
        Ok(())
    }

    /// Configures and enables an empty split queue without notifying the device or enabling DMA.
    pub fn configure_split_queue(
        &self,
        queue_index: u16,
        layout: VirtioSplitQueueLayout,
    ) -> Result<u16, VirtioTransportError> {
        configure_split_queue_with_io(self, queue_index, layout)
    }

    /// Reads the queue's device-selected maximum and plans a bounded split ring.
    pub fn plan_split_queue(
        &self,
        queue_index: u16,
        physical_base: u64,
        arena_bytes: usize,
    ) -> Result<VirtioSplitQueueLayout, VirtioTransportError> {
        let queue_count = self
            .read_u16(common_cfg_offset::NUM_QUEUES)
            .map_err(VirtioTransportError::Mmio)?;
        if queue_index >= queue_count {
            return Err(VirtioTransportError::QueueUnavailable);
        }
        self.write_u16(common_cfg_offset::QUEUE_SELECT, queue_index)
            .map_err(VirtioTransportError::Mmio)?;
        let maximum_size = self
            .read_u16(common_cfg_offset::QUEUE_SIZE)
            .map_err(VirtioTransportError::Mmio)?;
        VirtioSplitQueueLayout::new(physical_base, maximum_size, arena_bytes)
    }
}

trait CommonConfigIo {
    fn read_u8(&self, offset: u32) -> Result<u8, MmioError>;
    fn read_u16(&self, offset: u32) -> Result<u16, MmioError>;
    fn read_u32(&self, offset: u32) -> Result<u32, MmioError>;
    fn read_u64(&self, offset: u32) -> Result<u64, MmioError>;
    fn write_u8(&self, offset: u32, value: u8) -> Result<(), MmioError>;
    fn write_u16(&self, offset: u32, value: u16) -> Result<(), MmioError>;
    fn write_u32(&self, offset: u32, value: u32) -> Result<(), MmioError>;
    fn write_u64(&self, offset: u32, value: u64) -> Result<(), MmioError>;
}

impl CommonConfigIo for VirtioCommonConfig<'_> {
    fn read_u8(&self, offset: u32) -> Result<u8, MmioError> {
        self.mapping.read_u8(offset as usize)
    }

    fn read_u16(&self, offset: u32) -> Result<u16, MmioError> {
        self.mapping.read_u16(offset as usize)
    }

    fn read_u32(&self, offset: u32) -> Result<u32, MmioError> {
        self.mapping.read_u32(offset as usize)
    }

    fn read_u64(&self, offset: u32) -> Result<u64, MmioError> {
        self.mapping.read_u64(offset as usize)
    }

    fn write_u8(&self, offset: u32, value: u8) -> Result<(), MmioError> {
        self.mapping.write_u8(offset as usize, value)
    }

    fn write_u16(&self, offset: u32, value: u16) -> Result<(), MmioError> {
        self.mapping.write_u16(offset as usize, value)
    }

    fn write_u32(&self, offset: u32, value: u32) -> Result<(), MmioError> {
        self.mapping.write_u32(offset as usize, value)
    }

    fn write_u64(&self, offset: u32, value: u64) -> Result<(), MmioError> {
        self.mapping.write_u64(offset as usize, value)
    }
}

fn configure_split_queue_with_io(
    io: &impl CommonConfigIo,
    queue_index: u16,
    layout: VirtioSplitQueueLayout,
) -> Result<u16, VirtioTransportError> {
    use common_cfg_offset as offset;
    let queue_count = io
        .read_u16(offset::NUM_QUEUES)
        .map_err(VirtioTransportError::Mmio)?;
    if queue_index >= queue_count {
        return Err(VirtioTransportError::QueueUnavailable);
    }
    io.write_u16(offset::QUEUE_SELECT, queue_index)
        .map_err(VirtioTransportError::Mmio)?;
    let queue_enabled = io
        .read_u16(offset::QUEUE_ENABLE)
        .map_err(VirtioTransportError::Mmio)?;
    if queue_enabled != 0 {
        return Err(VirtioTransportError::QueueAlreadyEnabled);
    }
    let maximum_size = io
        .read_u16(offset::QUEUE_SIZE)
        .map_err(VirtioTransportError::Mmio)?;
    if layout.size == 0 || layout.size > maximum_size || !layout.size.is_power_of_two() {
        return Err(VirtioTransportError::QueueSizeUnsupported);
    }
    io.write_u16(offset::QUEUE_SIZE, layout.size)
        .map_err(VirtioTransportError::Mmio)?;
    if io
        .read_u16(offset::QUEUE_SIZE)
        .map_err(VirtioTransportError::Mmio)?
        != layout.size
    {
        return Err(VirtioTransportError::QueueSizeUnsupported);
    }
    io.write_u64(offset::QUEUE_DESC, layout.descriptor_address)
        .map_err(VirtioTransportError::Mmio)?;
    io.write_u64(offset::QUEUE_DRIVER, layout.driver_address)
        .map_err(VirtioTransportError::Mmio)?;
    io.write_u64(offset::QUEUE_DEVICE, layout.device_address)
        .map_err(VirtioTransportError::Mmio)?;
    if io
        .read_u64(offset::QUEUE_DESC)
        .map_err(VirtioTransportError::Mmio)?
        != layout.descriptor_address
        || io
            .read_u64(offset::QUEUE_DRIVER)
            .map_err(VirtioTransportError::Mmio)?
            != layout.driver_address
        || io
            .read_u64(offset::QUEUE_DEVICE)
            .map_err(VirtioTransportError::Mmio)?
            != layout.device_address
    {
        return Err(VirtioTransportError::QueueAddressRejected);
    }
    let notify_offset = io
        .read_u16(offset::QUEUE_NOTIFY_OFF)
        .map_err(VirtioTransportError::Mmio)?;
    io.write_u16(offset::QUEUE_ENABLE, 1)
        .map_err(VirtioTransportError::Mmio)?;
    let enabled = io
        .read_u16(offset::QUEUE_ENABLE)
        .map_err(VirtioTransportError::Mmio)?;
    if enabled != 1 {
        return Err(VirtioTransportError::QueueEnableRejected);
    }
    Ok(notify_offset)
}

fn negotiate_features_with_io(
    io: &impl CommonConfigIo,
    requested: u64,
    required: u64,
) -> Result<VirtioFeaturePlan, VirtioTransportError> {
    use common_cfg_offset as offset;

    reset_with_io(io)?;
    io.write_u8(offset::DEVICE_STATUS, STATUS_ACKNOWLEDGE)
        .map_err(VirtioTransportError::Mmio)?;
    io.write_u8(offset::DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER)
        .map_err(VirtioTransportError::Mmio)?;

    let device_features = read_feature_words(io, offset::DEVICE_FEATURE_SELECT)?;
    let plan = match VirtioFeaturePlan::new(device_features, requested, required) {
        Ok(plan) => plan,
        Err(error) => {
            set_failed(io);
            return Err(VirtioTransportError::FeaturePlan(error));
        }
    };

    for selector in 0..=1 {
        io.write_u32(offset::DRIVER_FEATURE_SELECT, selector)
            .map_err(VirtioTransportError::Mmio)?;
        io.write_u32(offset::DRIVER_FEATURE, plan.word(selector).unwrap())
            .map_err(VirtioTransportError::Mmio)?;
    }
    io.write_u8(
        offset::DEVICE_STATUS,
        STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK,
    )
    .map_err(VirtioTransportError::Mmio)?;
    let status = io
        .read_u8(offset::DEVICE_STATUS)
        .map_err(VirtioTransportError::Mmio)?;
    if status & STATUS_FEATURES_OK == 0 {
        set_failed(io);
        return Err(VirtioTransportError::FeaturesRejected);
    }
    Ok(plan)
}

fn read_feature_words(
    io: &impl CommonConfigIo,
    selector_offset: u32,
) -> Result<u64, VirtioTransportError> {
    let mut words = [0u32; 2];
    for selector in 0..=1 {
        io.write_u32(selector_offset, selector)
            .map_err(VirtioTransportError::Mmio)?;
        let feature_offset = if selector_offset == common_cfg_offset::DEVICE_FEATURE_SELECT {
            common_cfg_offset::DEVICE_FEATURE
        } else {
            common_cfg_offset::DRIVER_FEATURE
        };
        words[selector as usize] = io
            .read_u32(feature_offset)
            .map_err(VirtioTransportError::Mmio)?;
    }
    Ok(words[0] as u64 | ((words[1] as u64) << 32))
}

fn reset_with_io(io: &impl CommonConfigIo) -> Result<(), VirtioTransportError> {
    use common_cfg_offset::DEVICE_STATUS;
    io.write_u8(DEVICE_STATUS, 0)
        .map_err(VirtioTransportError::Mmio)?;
    for _ in 0..STATUS_POLL_LIMIT {
        if io
            .read_u8(DEVICE_STATUS)
            .map_err(VirtioTransportError::Mmio)?
            == 0
        {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(VirtioTransportError::ResetTimeout)
}

fn set_failed(io: &impl CommonConfigIo) {
    if let Ok(status) = io.read_u8(common_cfg_offset::DEVICE_STATUS) {
        let _ = io.write_u8(common_cfg_offset::DEVICE_STATUS, status | STATUS_FAILED);
    }
}

impl VirtioFeaturePlan {
    /// Selects only features requested by the driver and offered by the device.
    pub fn new(offered: u64, requested: u64, required: u64) -> Result<Self, VirtioPciError> {
        if required & !requested != 0 {
            return Err(VirtioPciError::RequiredFeatureNotRequested);
        }
        if required & !offered != 0 {
            return Err(VirtioPciError::RequiredFeatureUnavailable);
        }
        Ok(Self {
            offered,
            accepted: offered & requested,
            required,
        })
    }

    /// Returns the 32-bit feature word for selector 0 or 1.
    pub fn word(self, selector: u32) -> Result<u32, VirtioPciError> {
        match selector {
            0 => Ok(self.accepted as u32),
            1 => Ok((self.accepted >> 32) as u32),
            _ => Err(VirtioPciError::InvalidFeatureSelector),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioRegionKind {
    Common,
    Notify,
    Isr,
    Device,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioMmioRegion {
    pub kind: VirtioRegionKind,
    pub capability_offset: u8,
    pub bar_index: u8,
    pub physical_start: u64,
    pub length: u32,
    pub notify_multiplier: Option<u32>,
}

/// A validated 16-bit VirtIO queue notification target. This describes the write only;
/// the caller must still map and own the BAR before touching it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioNotifyDoorbell {
    pub address: u64,
    pub queue_index: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioPciConfigAccess {
    pub capability_offset: u8,
    pub data_offset: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioPciError {
    ConfigReadOutOfRange,
    InvalidCapabilityLength,
    InvalidCapabilityBounds,
    InvalidRegionLength,
    MissingBar(u8),
    NonMemoryBar(u8),
    AddressOverflow,
    DuplicateRegion(VirtioRegionKind),
    DuplicatePciConfigAccess,
    NotNotifyRegion,
    MissingNotifyMultiplier,
    NotifyOutsideRegion,
    UnalignedNotifyAddress,
    NotCommonRegion,
    CommonConfigTooSmall,
    InvalidRegisterAccess,
    InvalidFeatureSelector,
    RequiredFeatureNotRequested,
    RequiredFeatureUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VirtioPciRegions {
    pub common: Option<VirtioMmioRegion>,
    pub notify: Option<VirtioMmioRegion>,
    pub isr: Option<VirtioMmioRegion>,
    pub device: Option<VirtioMmioRegion>,
    pub pci_config: Option<VirtioPciConfigAccess>,
}

impl VirtioPciRegions {
    pub fn discover(device: &PciDevice) -> Result<Option<Self>, VirtioPciError> {
        if device.vendor_id != VIRTIO_VENDOR_ID {
            return Ok(None);
        }
        let mut regions = Self::default();
        let mut found = false;
        for capability in device.capabilities.iter() {
            if capability.id != PCI_CAP_VENDOR_SPECIFIC {
                continue;
            }
            let header = read_cap_dword(device, capability.offset, 0)?;
            let cap_len = ((header >> 16) & 0xff) as u8;
            let config_type = (header >> 24) as u8;
            if cap_len < BASE_CAP_LEN {
                return Err(VirtioPciError::InvalidCapabilityLength);
            }
            let cap_end = (capability.offset as u16)
                .checked_add(cap_len as u16)
                .ok_or(VirtioPciError::InvalidCapabilityBounds)?;
            if cap_end > 0x100 {
                return Err(VirtioPciError::InvalidCapabilityBounds);
            }
            if config_type == CAP_PCI_CONFIG {
                let access = decode_pci_config_access(capability, cap_len)?;
                if regions.pci_config.replace(access).is_some() {
                    return Err(VirtioPciError::DuplicatePciConfigAccess);
                }
                found = true;
                continue;
            }
            let Some(kind) = region_kind(config_type) else {
                continue;
            };
            if kind == VirtioRegionKind::Notify && cap_len < NOTIFY_CAP_LEN {
                return Err(VirtioPciError::InvalidCapabilityLength);
            }

            let bar_word = read_cap_dword(device, capability.offset, 4)?;
            let offset = read_cap_dword(device, capability.offset, 8)?;
            let length = read_cap_dword(device, capability.offset, 12)?;
            let notify_multiplier = if kind == VirtioRegionKind::Notify {
                Some(read_cap_dword(device, capability.offset, 16)?)
            } else {
                None
            };
            let region = decode_region(
                device,
                capability,
                cap_len,
                kind,
                bar_word as u8,
                offset,
                length,
                notify_multiplier,
            )?;
            if regions.slot_mut(kind).replace(region).is_some() {
                return Err(VirtioPciError::DuplicateRegion(kind));
            }
            found = true;
        }
        Ok(found.then_some(regions))
    }

    fn slot_mut(&mut self, kind: VirtioRegionKind) -> &mut Option<VirtioMmioRegion> {
        match kind {
            VirtioRegionKind::Common => &mut self.common,
            VirtioRegionKind::Notify => &mut self.notify,
            VirtioRegionKind::Isr => &mut self.isr,
            VirtioRegionKind::Device => &mut self.device,
        }
    }

    pub fn queue_transport_ready(&self) -> bool {
        self.common.is_some() && self.notify.is_some()
    }
}

impl VirtioMmioRegion {
    /// Validates and resolves a common-config register before a future MMIO access.
    pub fn common_register_address(
        &self,
        register_offset: u32,
        width_bytes: u32,
    ) -> Result<u64, VirtioPciError> {
        if self.kind != VirtioRegionKind::Common {
            return Err(VirtioPciError::NotCommonRegion);
        }
        if self.length < COMMON_CFG_MIN_LENGTH {
            return Err(VirtioPciError::CommonConfigTooSmall);
        }
        if !matches!(width_bytes, 1 | 2 | 4 | 8) || register_offset % width_bytes != 0 {
            return Err(VirtioPciError::InvalidRegisterAccess);
        }
        let end = register_offset
            .checked_add(width_bytes)
            .ok_or(VirtioPciError::InvalidRegisterAccess)?;
        if end > self.length {
            return Err(VirtioPciError::InvalidRegisterAccess);
        }
        let address = self
            .physical_start
            .checked_add(register_offset as u64)
            .ok_or(VirtioPciError::AddressOverflow)?;
        if address % width_bytes as u64 != 0 {
            return Err(VirtioPciError::InvalidRegisterAccess);
        }
        Ok(address)
    }

    /// Computes the queue doorbell from `queue_notify_off` and the transport multiplier.
    /// VirtIO PCI queue notifications are 16-bit writes of the queue index.
    pub fn queue_doorbell(
        &self,
        queue_notify_off: u16,
        queue_index: u16,
    ) -> Result<VirtioNotifyDoorbell, VirtioPciError> {
        if self.kind != VirtioRegionKind::Notify {
            return Err(VirtioPciError::NotNotifyRegion);
        }
        let multiplier = self
            .notify_multiplier
            .ok_or(VirtioPciError::MissingNotifyMultiplier)?;
        let byte_offset = (queue_notify_off as u32)
            .checked_mul(multiplier)
            .ok_or(VirtioPciError::NotifyOutsideRegion)?;
        let write_end = byte_offset
            .checked_add(core::mem::size_of::<u16>() as u32)
            .ok_or(VirtioPciError::NotifyOutsideRegion)?;
        if write_end > self.length {
            return Err(VirtioPciError::NotifyOutsideRegion);
        }
        let address = self
            .physical_start
            .checked_add(byte_offset as u64)
            .ok_or(VirtioPciError::AddressOverflow)?;
        if address & 1 != 0 {
            return Err(VirtioPciError::UnalignedNotifyAddress);
        }
        Ok(VirtioNotifyDoorbell {
            address,
            queue_index,
        })
    }
}

fn read_cap_dword(
    device: &PciDevice,
    capability_offset: u8,
    relative_offset: u8,
) -> Result<u32, VirtioPciError> {
    let offset = capability_offset
        .checked_add(relative_offset)
        .filter(|offset| *offset & 3 == 0 && *offset <= 0xfc)
        .ok_or(VirtioPciError::ConfigReadOutOfRange)?;
    device
        .read_config_dword(offset)
        .ok_or(VirtioPciError::ConfigReadOutOfRange)
}

fn region_kind(config_type: u8) -> Option<VirtioRegionKind> {
    match config_type {
        CAP_COMMON => Some(VirtioRegionKind::Common),
        CAP_NOTIFY => Some(VirtioRegionKind::Notify),
        CAP_ISR => Some(VirtioRegionKind::Isr),
        CAP_DEVICE => Some(VirtioRegionKind::Device),
        _ => None,
    }
}

fn decode_pci_config_access(
    capability: PciCapability,
    cap_len: u8,
) -> Result<VirtioPciConfigAccess, VirtioPciError> {
    if cap_len < NOTIFY_CAP_LEN {
        return Err(VirtioPciError::InvalidCapabilityLength);
    }
    let data_offset = capability
        .offset
        .checked_add(BASE_CAP_LEN)
        .ok_or(VirtioPciError::ConfigReadOutOfRange)?;
    if data_offset > 0xfc {
        return Err(VirtioPciError::ConfigReadOutOfRange);
    }
    Ok(VirtioPciConfigAccess {
        capability_offset: capability.offset,
        data_offset,
    })
}

fn decode_region(
    device: &PciDevice,
    capability: PciCapability,
    cap_len: u8,
    kind: VirtioRegionKind,
    bar_index: u8,
    offset: u32,
    length: u32,
    notify_multiplier: Option<u32>,
) -> Result<VirtioMmioRegion, VirtioPciError> {
    if cap_len < BASE_CAP_LEN || (kind == VirtioRegionKind::Notify && cap_len < NOTIFY_CAP_LEN) {
        return Err(VirtioPciError::InvalidCapabilityLength);
    }
    if offset > u32::MAX - length {
        return Err(VirtioPciError::InvalidCapabilityBounds);
    }
    if length == 0 {
        return Err(VirtioPciError::InvalidRegionLength);
    }
    let bar = device
        .bar(bar_index as usize)
        .ok_or(VirtioPciError::MissingBar(bar_index))?;
    let (base, address_limit) = match bar {
        PciBar::Memory32 { base, .. } => (base as u64, 1u64 << 32),
        PciBar::Memory64 { base, .. } => (base, u64::MAX),
        PciBar::Io { .. } => return Err(VirtioPciError::NonMemoryBar(bar_index)),
    };
    let physical_start = base
        .checked_add(offset as u64)
        .ok_or(VirtioPciError::AddressOverflow)?;
    let physical_end = physical_start
        .checked_add(length as u64)
        .ok_or(VirtioPciError::AddressOverflow)?;
    if physical_end > address_limit {
        return Err(VirtioPciError::AddressOverflow);
    }
    Ok(VirtioMmioRegion {
        kind,
        capability_offset: capability.offset,
        bar_index,
        physical_start,
        length,
        notify_multiplier,
    })
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;

    use super::{
        decode_pci_config_access, decode_region, negotiate_features_with_io, region_kind,
        CommonConfigIo, VirtioPciError, VirtioRegionKind, VirtioTransportError, STATUS_ACKNOWLEDGE,
        STATUS_DRIVER, STATUS_FAILED, STATUS_FEATURES_OK,
    };
    use crate::drivers::pci::{PciCapability, PciDevice};
    use crate::mm::mmio::MmioError;

    struct FakeCommonConfig {
        status: Cell<u8>,
        device_features: u64,
        device_selector: Cell<u32>,
        driver_selector: Cell<u32>,
        driver_features: Cell<u64>,
        reject_features: bool,
        queue_count: u16,
        queue_select: Cell<u16>,
        queue_size: Cell<u16>,
        queue_enable: Cell<u16>,
        queue_notify_off: u16,
        queue_addresses: [Cell<u64>; 3],
    }

    impl FakeCommonConfig {
        fn new(device_features: u64, reject_features: bool) -> Self {
            Self {
                status: Cell::new(0),
                device_features,
                device_selector: Cell::new(0),
                driver_selector: Cell::new(0),
                driver_features: Cell::new(0),
                reject_features,
                queue_count: 1,
                queue_select: Cell::new(0),
                queue_size: Cell::new(128),
                queue_enable: Cell::new(0),
                queue_notify_off: 5,
                queue_addresses: [Cell::new(0), Cell::new(0), Cell::new(0)],
            }
        }
    }

    impl CommonConfigIo for FakeCommonConfig {
        fn read_u8(&self, offset: u32) -> Result<u8, MmioError> {
            assert_eq!(offset, super::common_cfg_offset::DEVICE_STATUS);
            Ok(self.status.get())
        }

        fn read_u16(&self, offset: u32) -> Result<u16, MmioError> {
            match offset {
                super::common_cfg_offset::NUM_QUEUES => Ok(self.queue_count),
                super::common_cfg_offset::QUEUE_SELECT => Ok(self.queue_select.get()),
                super::common_cfg_offset::QUEUE_SIZE => Ok(self.queue_size.get()),
                super::common_cfg_offset::QUEUE_ENABLE => Ok(self.queue_enable.get()),
                super::common_cfg_offset::QUEUE_NOTIFY_OFF => Ok(self.queue_notify_off),
                _ => Err(MmioError::OutOfBounds),
            }
        }

        fn read_u32(&self, offset: u32) -> Result<u32, MmioError> {
            if offset == super::common_cfg_offset::DEVICE_FEATURE {
                Ok((self.device_features >> (self.device_selector.get() * 32)) as u32)
            } else if offset == super::common_cfg_offset::DRIVER_FEATURE {
                Ok((self.driver_features.get() >> (self.driver_selector.get() * 32)) as u32)
            } else {
                Err(MmioError::OutOfBounds)
            }
        }

        fn read_u64(&self, offset: u32) -> Result<u64, MmioError> {
            let index = match offset {
                super::common_cfg_offset::QUEUE_DESC => 0,
                super::common_cfg_offset::QUEUE_DRIVER => 1,
                super::common_cfg_offset::QUEUE_DEVICE => 2,
                _ => return Err(MmioError::OutOfBounds),
            };
            Ok(self.queue_addresses[index].get())
        }

        fn write_u8(&self, offset: u32, value: u8) -> Result<(), MmioError> {
            assert_eq!(offset, super::common_cfg_offset::DEVICE_STATUS);
            self.status.set(if value == 0 {
                0
            } else if self.reject_features && value & STATUS_FEATURES_OK != 0 {
                value & !STATUS_FEATURES_OK
            } else {
                value
            });
            Ok(())
        }

        fn write_u16(&self, offset: u32, value: u16) -> Result<(), MmioError> {
            match offset {
                super::common_cfg_offset::QUEUE_SELECT => {
                    self.queue_select.set(value);
                    Ok(())
                }
                super::common_cfg_offset::QUEUE_SIZE => {
                    self.queue_size.set(value);
                    Ok(())
                }
                super::common_cfg_offset::QUEUE_ENABLE => {
                    self.queue_enable.set(value);
                    Ok(())
                }
                _ => Err(MmioError::OutOfBounds),
            }
        }

        fn write_u32(&self, offset: u32, value: u32) -> Result<(), MmioError> {
            match offset {
                super::common_cfg_offset::DEVICE_FEATURE_SELECT => {
                    self.device_selector.set(value);
                    Ok(())
                }
                super::common_cfg_offset::DRIVER_FEATURE_SELECT => {
                    self.driver_selector.set(value);
                    Ok(())
                }
                super::common_cfg_offset::DRIVER_FEATURE if value != 0 => {
                    let shift = self.driver_selector.get() * 32;
                    self.driver_features
                        .set(self.driver_features.get() | ((value as u64) << shift));
                    Ok(())
                }
                super::common_cfg_offset::DRIVER_FEATURE => Ok(()),
                _ => Err(MmioError::OutOfBounds),
            }
        }

        fn write_u64(&self, offset: u32, value: u64) -> Result<(), MmioError> {
            let index = match offset {
                super::common_cfg_offset::QUEUE_DESC => 0,
                super::common_cfg_offset::QUEUE_DRIVER => 1,
                super::common_cfg_offset::QUEUE_DEVICE => 2,
                _ => return Err(MmioError::OutOfBounds),
            };
            self.queue_addresses[index].set(value);
            Ok(())
        }
    }

    fn device_with_bar(raw_bar: u32) -> PciDevice {
        let mut device = PciDevice {
            header_type: 0,
            ..PciDevice::default()
        };
        device.bars[0] = raw_bar;
        device
    }

    fn decode(
        device: &PciDevice,
        kind: VirtioRegionKind,
        cap_len: u8,
        offset: u32,
        length: u32,
        notify_multiplier: Option<u32>,
    ) -> Result<super::VirtioMmioRegion, VirtioPciError> {
        decode_region(
            device,
            PciCapability {
                id: 9,
                offset: 0x40,
                next: 0,
            },
            cap_len,
            kind,
            0,
            offset,
            length,
            notify_multiplier,
        )
    }

    #[test]
    fn decodes_regions_from_32_and_64_bit_memory_bars() {
        let device = device_with_bar(0x8000_0000);
        let region = decode(&device, VirtioRegionKind::Common, 16, 0x1000, 0x100, None).unwrap();
        assert_eq!(region.physical_start, 0x8000_1000);
        assert_eq!(region.length, 0x100);
        assert_eq!(region.capability_offset, 0x40);

        let mut device64 = device_with_bar(0x1234_5004);
        device64.bars[1] = 1;
        let region = decode(
            &device64,
            VirtioRegionKind::Notify,
            20,
            0x2000,
            0x100,
            Some(4),
        )
        .unwrap();
        assert_eq!(region.physical_start, 0x1_1234_7000);
        assert_eq!(region.notify_multiplier, Some(4));
    }

    #[test]
    fn rejects_missing_io_and_overflowing_bar_resources() {
        assert_eq!(
            decode(
                &PciDevice::default(),
                VirtioRegionKind::Common,
                16,
                0,
                1,
                None,
            ),
            Err(VirtioPciError::MissingBar(0))
        );
        assert_eq!(
            decode(
                &device_with_bar(0x1001),
                VirtioRegionKind::Common,
                16,
                0,
                1,
                None,
            ),
            Err(VirtioPciError::NonMemoryBar(0))
        );
        assert_eq!(
            decode(
                &device_with_bar(0xffff_fff0),
                VirtioRegionKind::Common,
                16,
                0x20,
                1,
                None,
            ),
            Err(VirtioPciError::AddressOverflow)
        );
        assert_eq!(
            decode(
                &device_with_bar(0x8000_0000),
                VirtioRegionKind::Common,
                16,
                u32::MAX,
                2,
                None,
            ),
            Err(VirtioPciError::InvalidCapabilityBounds)
        );
    }

    #[test]
    fn maps_known_regions_and_requires_extended_notify_layout() {
        assert_eq!(region_kind(1), Some(VirtioRegionKind::Common));
        assert_eq!(region_kind(2), Some(VirtioRegionKind::Notify));
        assert_eq!(region_kind(5), None);
        assert_eq!(region_kind(0xff), None);
        assert_eq!(
            decode(
                &device_with_bar(0x8000_0000),
                VirtioRegionKind::Notify,
                16,
                0,
                4,
                None,
            ),
            Err(VirtioPciError::InvalidCapabilityLength)
        );
    }

    #[test]
    fn decodes_pci_config_access_as_config_space_not_an_mmio_window() {
        let capability = PciCapability {
            id: 9,
            offset: 0xe0,
            next: 0,
        };
        assert_eq!(
            decode_pci_config_access(capability, 20),
            Ok(super::VirtioPciConfigAccess {
                capability_offset: 0xe0,
                data_offset: 0xf0,
            })
        );
        assert_eq!(
            decode_pci_config_access(capability, 16),
            Err(VirtioPciError::InvalidCapabilityLength)
        );
    }

    #[test]
    fn computes_queue_doorbell_with_bounds_and_alignment_checks() {
        let notify = decode(
            &device_with_bar(0x8000_0000),
            VirtioRegionKind::Notify,
            20,
            0x1000,
            0x100,
            Some(4),
        )
        .unwrap();
        assert_eq!(
            notify.queue_doorbell(3, 7),
            Ok(super::VirtioNotifyDoorbell {
                address: 0x8000_100c,
                queue_index: 7,
            })
        );
        assert_eq!(
            notify.queue_doorbell(0x40, 7),
            Err(VirtioPciError::NotifyOutsideRegion)
        );

        let unaligned = super::VirtioMmioRegion {
            physical_start: 0x8000_0001,
            ..notify
        };
        assert_eq!(
            unaligned.queue_doorbell(0, 1),
            Err(VirtioPciError::UnalignedNotifyAddress)
        );
        assert_eq!(
            super::VirtioMmioRegion {
                kind: VirtioRegionKind::Common,
                ..notify
            }
            .queue_doorbell(0, 0),
            Err(VirtioPciError::NotNotifyRegion)
        );
    }

    #[test]
    fn validates_common_config_register_addresses() {
        use super::common_cfg_offset;

        let common = decode(
            &device_with_bar(0x8000_0000),
            VirtioRegionKind::Common,
            16,
            0x1000,
            0x100,
            None,
        )
        .unwrap();
        assert_eq!(
            common.common_register_address(common_cfg_offset::DEVICE_STATUS, 1),
            Ok(0x8000_1014)
        );
        assert_eq!(
            common.common_register_address(common_cfg_offset::QUEUE_DESC, 8),
            Ok(0x8000_1020)
        );
        assert_eq!(
            common.common_register_address(0x37, 2),
            Err(VirtioPciError::InvalidRegisterAccess)
        );
        assert_eq!(
            super::VirtioMmioRegion {
                length: 0x20,
                ..common
            }
            .common_register_address(0, 4),
            Err(VirtioPciError::CommonConfigTooSmall)
        );
        assert_eq!(
            super::VirtioMmioRegion {
                kind: VirtioRegionKind::Notify,
                ..common
            }
            .common_register_address(0, 4),
            Err(VirtioPciError::NotCommonRegion)
        );
    }

    #[test]
    fn feature_plan_selects_supported_bits_and_checks_required_features() {
        let plan = super::VirtioFeaturePlan::new(
            0x8000_0001_0000_0005,
            0x8000_0003_0000_0001,
            0x8000_0000_0000_0001,
        )
        .unwrap();
        assert_eq!(plan.accepted, 0x8000_0001_0000_0001);
        assert_eq!(plan.word(0), Ok(1));
        assert_eq!(plan.word(1), Ok(0x8000_0001));
        assert_eq!(plan.word(2), Err(VirtioPciError::InvalidFeatureSelector));
        assert_eq!(
            super::VirtioFeaturePlan::new(1, 1, 2),
            Err(VirtioPciError::RequiredFeatureNotRequested)
        );
        assert_eq!(
            super::VirtioFeaturePlan::new(1, 3, 3),
            Err(VirtioPciError::RequiredFeatureUnavailable)
        );
    }

    #[test]
    fn negotiates_modern_features_and_leaves_driver_not_ready() {
        let fake = FakeCommonConfig::new(0x8000_0001_0000_0005, false);
        let requested = super::VIRTIO_F_VERSION_1 | 1;
        let plan = negotiate_features_with_io(&fake, requested, super::VIRTIO_F_VERSION_1).unwrap();
        assert_eq!(plan.accepted, requested);
        assert_eq!(fake.driver_features.get(), requested);
        assert_eq!(
            fake.status.get(),
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK
        );
        super::reset_with_io(&fake).unwrap();
        assert_eq!(fake.status.get(), 0);
    }

    #[test]
    fn rejects_missing_required_feature_and_device_feature_rejection() {
        let missing = FakeCommonConfig::new(1, false);
        assert_eq!(
            negotiate_features_with_io(
                &missing,
                super::VIRTIO_F_VERSION_1,
                super::VIRTIO_F_VERSION_1
            ),
            Err(VirtioTransportError::FeaturePlan(
                VirtioPciError::RequiredFeatureUnavailable
            ))
        );
        assert_eq!(missing.status.get() & STATUS_FAILED, STATUS_FAILED);

        let rejected = FakeCommonConfig::new(super::VIRTIO_F_VERSION_1, true);
        assert_eq!(
            negotiate_features_with_io(
                &rejected,
                super::VIRTIO_F_VERSION_1,
                super::VIRTIO_F_VERSION_1
            ),
            Err(VirtioTransportError::FeaturesRejected)
        );
        assert_eq!(rejected.status.get() & STATUS_FAILED, STATUS_FAILED);
    }

    #[test]
    fn plans_and_configures_bounded_split_queue_layout() {
        let layout = super::VirtioSplitQueueLayout::new(0x1234_0000, 96, 16 * 1024).unwrap();
        assert_eq!(layout.size, 64);
        assert_eq!(layout.descriptor_address, 0x1234_0000);
        assert_eq!(layout.driver_address, 0x1234_0400);
        assert_eq!(layout.device_address & 3, 0);
        assert!(layout.required_bytes <= 16 * 1024);
        assert_eq!(
            super::VirtioSplitQueueLayout::new(0x1234_0001, 64, 16 * 1024),
            Err(VirtioTransportError::InvalidQueueMemory)
        );
        assert_eq!(
            super::VirtioSplitQueueLayout::new(0x1234_0000, 0, 16 * 1024),
            Err(VirtioTransportError::InvalidQueueMemory)
        );
        assert_eq!(
            super::VirtioSplitQueueLayout::new(0x1234_0000, 256, 1024),
            Err(VirtioTransportError::InvalidQueueMemory)
        );

        let fake = FakeCommonConfig::new(super::VIRTIO_F_VERSION_1, false);
        let notify_off = super::configure_split_queue_with_io(&fake, 0, layout).unwrap();
        assert_eq!(notify_off, 5);
        assert_eq!(fake.queue_size.get(), 64);
        assert_eq!(fake.queue_enable.get(), 1);
        assert_eq!(fake.queue_addresses[0].get(), layout.descriptor_address);
        assert_eq!(fake.queue_addresses[1].get(), layout.driver_address);
        assert_eq!(fake.queue_addresses[2].get(), layout.device_address);
    }
}
