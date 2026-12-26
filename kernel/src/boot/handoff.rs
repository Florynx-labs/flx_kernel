//! Architecture-neutral contract between a firmware/loader entry and kernel init.
//!
//! Platform entry code translates firmware-specific descriptors into these borrowed
//! records. It owns the backing storage for the lifetime of kernel initialization.

use crate::mm::frame::{FrameMemoryMap, FrameMemoryRegion};

/// Origin and privilege contract of the firmware handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum BootSource {
    Uefi = 1,
    SbiSupervisor = 2,
}

/// Normalized memory classification shared by firmware adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum BootMemoryKind {
    Usable = 1,
    Bootloader = 2,
    Reserved = 3,
    Device = 4,
}

/// Half-open physical address range from the firmware memory map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct BootMemoryRegion {
    pub start: u64,
    pub end: u64,
    pub kind: BootMemoryKind,
}

/// Indexed view over a firmware memory map, allowing adapters to avoid an early heap copy.
pub trait BootMemoryMap {
    fn region_count(&self) -> usize;
    fn region_at(&self, index: usize) -> Option<BootMemoryRegion>;
}

impl BootMemoryMap for [BootMemoryRegion] {
    fn region_count(&self) -> usize {
        self.len()
    }

    fn region_at(&self, index: usize) -> Option<BootMemoryRegion> {
        self.get(index).copied()
    }
}

impl FrameMemoryRegion for BootMemoryRegion {
    fn start(&self) -> u64 {
        self.start
    }

    fn end(&self) -> u64 {
        self.end
    }

    fn is_usable(&self) -> bool {
        self.kind == BootMemoryKind::Usable
    }
}

/// Validated framebuffer geometry; the platform entry retains ownership of the mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootFramebuffer {
    pub physical_address: u64,
    pub byte_len: usize,
    pub width: usize,
    pub height: usize,
    pub bytes_per_pixel: usize,
    pub stride_bytes: usize,
}

/// Firmware table locations that remain meaningful after leaving firmware services.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FirmwareTables {
    pub acpi_rsdp: Option<u64>,
    pub device_tree: Option<u64>,
    pub device_tree_len: Option<usize>,
}

/// Borrowed, architecture-neutral boot data consumed by early common initialization.
#[derive(Clone, Copy)]
pub struct BootHandoff<'a> {
    pub source: BootSource,
    pub memory_map: &'a dyn BootMemoryMap,
    /// Virtual minus physical offset for a permanent linear RAM mapping, if provided.
    pub physical_memory_offset: Option<u64>,
    pub firmware_tables: FirmwareTables,
    pub framebuffer: Option<BootFramebuffer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffError {
    EmptyMemoryMap,
    InvalidMemoryRange,
    UnsortedOrOverlappingMemoryMap,
    InvalidDeviceTreeDescriptor,
    InvalidFramebuffer,
}

impl<'a> BootHandoff<'a> {
    /// Construct and validate the normalized handoff before common kernel initialization.
    pub fn new(
        source: BootSource,
        memory_map: &'a dyn BootMemoryMap,
        physical_memory_offset: Option<u64>,
        firmware_tables: FirmwareTables,
        framebuffer: Option<BootFramebuffer>,
    ) -> Result<Self, HandoffError> {
        if memory_map.region_count() == 0 {
            return Err(HandoffError::EmptyMemoryMap);
        }
        let mut previous_end = 0;
        for index in 0..memory_map.region_count() {
            let region = memory_map
                .region_at(index)
                .ok_or(HandoffError::InvalidMemoryRange)?;
            if region.start >= region.end {
                return Err(HandoffError::InvalidMemoryRange);
            }
            if index != 0 && region.start < previous_end {
                return Err(HandoffError::UnsortedOrOverlappingMemoryMap);
            }
            previous_end = region.end;
        }
        if firmware_tables.device_tree.is_some() != firmware_tables.device_tree_len.is_some()
            || firmware_tables.device_tree_len == Some(0)
        {
            return Err(HandoffError::InvalidDeviceTreeDescriptor);
        }
        if let (Some(address), Some(len)) =
            (firmware_tables.device_tree, firmware_tables.device_tree_len)
        {
            let len = u64::try_from(len).map_err(|_| HandoffError::InvalidDeviceTreeDescriptor)?;
            if address == 0 || address.checked_add(len).is_none() {
                return Err(HandoffError::InvalidDeviceTreeDescriptor);
            }
        }
        if let Some(fb) = framebuffer {
            let min_stride = fb
                .width
                .checked_mul(fb.bytes_per_pixel)
                .ok_or(HandoffError::InvalidFramebuffer)?;
            let required_len = fb
                .stride_bytes
                .checked_mul(fb.height)
                .ok_or(HandoffError::InvalidFramebuffer)?;
            let byte_len =
                u64::try_from(fb.byte_len).map_err(|_| HandoffError::InvalidFramebuffer)?;
            if fb.physical_address == 0
                || fb.width == 0
                || fb.height == 0
                || fb.bytes_per_pixel == 0
                || fb.stride_bytes < min_stride
                || fb.byte_len < required_len
                || fb.physical_address.checked_add(byte_len).is_none()
            {
                return Err(HandoffError::InvalidFramebuffer);
            }
        }

        Ok(Self {
            source,
            memory_map,
            physical_memory_offset,
            firmware_tables,
            framebuffer,
        })
    }
}

impl FrameMemoryMap for BootHandoff<'_> {
    type Region = BootMemoryRegion;

    fn region_count(&self) -> usize {
        self.memory_map.region_count()
    }

    fn region_at(&self, index: usize) -> Option<Self::Region> {
        self.memory_map.region_at(index)
    }
}
