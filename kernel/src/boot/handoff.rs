//! Architecture-neutral contract between a firmware/loader entry and kernel init.
//!
//! Platform entry code translates firmware-specific descriptors into these borrowed
//! records. The backing memory map must remain immutable and valid for the lifetime of
//! the handoff; adapters should prefer zero-copy views over early heap allocations.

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
///
/// Implementations must return a stable count and identical entries for the complete
/// lifetime of every handoff borrowing the map. Entries must be ordered by physical
/// address and must not overlap; `BootHandoff::new` validates these properties.
pub trait BootMemoryMap {
    fn region_count(&self) -> usize;
    fn region_at(&self, index: usize) -> Option<BootMemoryRegion>;
}

impl<const N: usize> BootMemoryMap for [BootMemoryRegion; N] {
    fn region_count(&self) -> usize {
        N
    }

    fn region_at(&self, index: usize) -> Option<BootMemoryRegion> {
        self.get(index).copied()
    }
}

/// Sized borrowed-slice adapter for APIs that accept `&dyn BootMemoryMap`.
impl BootMemoryMap for &[BootMemoryRegion] {
    fn region_count(&self) -> usize {
        self.len()
    }

    fn region_at(&self, index: usize) -> Option<BootMemoryRegion> {
        self.get(index).copied()
    }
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
    InvalidPhysicalMemoryOffset,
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
        let region_count = memory_map.region_count();
        if region_count == 0 {
            return Err(HandoffError::EmptyMemoryMap);
        }

        let mut previous_end = 0;
        let mut highest_end = 0;
        for index in 0..region_count {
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
            highest_end = highest_end.max(region.end);
        }

        // Reject an unrepresentable direct-map address before later allocator mappings.
        if let Some(offset) = physical_memory_offset {
            offset
                .checked_add(highest_end - 1)
                .ok_or(HandoffError::InvalidPhysicalMemoryOffset)?;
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

#[cfg(test)]
mod tests {
    use super::{
        BootFramebuffer, BootHandoff, BootMemoryKind, BootMemoryRegion, BootSource,
        FirmwareTables, HandoffError,
    };

    const RAM: [BootMemoryRegion; 2] = [
        BootMemoryRegion {
            start: 0x1000,
            end: 0x9000,
            kind: BootMemoryKind::Usable,
        },
        BootMemoryRegion {
            start: 0x9000,
            end: 0xA000,
            kind: BootMemoryKind::Reserved,
        },
    ];

    fn create<'a, const N: usize>(
        regions: &'a [BootMemoryRegion; N],
        offset: Option<u64>,
        tables: FirmwareTables,
        framebuffer: Option<BootFramebuffer>,
    ) -> Result<BootHandoff<'a>, HandoffError> {
        BootHandoff::new(BootSource::Uefi, regions, offset, tables, framebuffer)
    }

    #[test]
    fn accepts_sorted_disjoint_memory_map_and_optional_devices() {
        let handoff = create(&RAM, Some(0xffff_8000_0000_0000), FirmwareTables::default(), None)
            .expect("valid handoff");
        assert_eq!(handoff.memory_map.region_count(), 2);
        assert_eq!(handoff.memory_map.region_at(0), Some(RAM[0]));
    }

    #[test]
    fn rejects_empty_memory_map() {
        assert_eq!(
            create(&[], None, FirmwareTables::default(), None).err(),
            Some(HandoffError::EmptyMemoryMap)
        );
    }

    #[test]
    fn rejects_zero_length_or_reversed_regions() {
        let invalid = [BootMemoryRegion {
            start: 0x4000,
            end: 0x4000,
            kind: BootMemoryKind::Usable,
        }];
        assert_eq!(
            create(&invalid, None, FirmwareTables::default(), None).err(),
            Some(HandoffError::InvalidMemoryRange)
        );
    }

    #[test]
    fn rejects_unsorted_and_overlapping_regions() {
        let unsorted = [RAM[1], RAM[0]];
        let overlapping = [
            RAM[0],
            BootMemoryRegion {
                start: 0x8000,
                end: 0xA000,
                kind: BootMemoryKind::Reserved,
            },
        ];
        assert_eq!(
            create(&unsorted, None, FirmwareTables::default(), None).err(),
            Some(HandoffError::UnsortedOrOverlappingMemoryMap)
        );
        assert_eq!(
            create(&overlapping, None, FirmwareTables::default(), None).err(),
            Some(HandoffError::UnsortedOrOverlappingMemoryMap)
        );
    }

    #[test]
    fn rejects_missing_or_empty_device_tree_length() {
        let missing_len = FirmwareTables {
            device_tree: Some(0x4000),
            device_tree_len: None,
            ..FirmwareTables::default()
        };
        let empty_len = FirmwareTables {
            device_tree: Some(0x4000),
            device_tree_len: Some(0),
            ..FirmwareTables::default()
        };
        for tables in [missing_len, empty_len] {
            assert_eq!(
                create(&RAM, None, tables, None).err(),
                Some(HandoffError::InvalidDeviceTreeDescriptor)
            );
        }
    }

    #[test]
    fn rejects_device_tree_address_overflow() {
        let tables = FirmwareTables {
            device_tree: Some(u64::MAX - 7),
            device_tree_len: Some(16),
            ..FirmwareTables::default()
        };
        assert_eq!(
            create(&RAM, None, tables, None).err(),
            Some(HandoffError::InvalidDeviceTreeDescriptor)
        );
    }

    #[test]
    fn rejects_linear_map_address_overflow_before_boot() {
        assert_eq!(
            create(&RAM, Some(u64::MAX - 0x9ffe), FirmwareTables::default(), None).err(),
            Some(HandoffError::InvalidPhysicalMemoryOffset)
        );
    }

    #[test]
    fn accepts_well_formed_framebuffer_geometry() {
        let framebuffer = BootFramebuffer {
            physical_address: 0xE000_0000,
            byte_len: 800 * 600 * 4,
            width: 800,
            height: 600,
            bytes_per_pixel: 4,
            stride_bytes: 800 * 4,
        };
        assert!(create(&RAM, None, FirmwareTables::default(), Some(framebuffer)).is_ok());
    }

    #[test]
    fn rejects_short_framebuffer_stride_and_buffer() {
        let short_stride = BootFramebuffer {
            physical_address: 0xE000_0000,
            byte_len: 800 * 600 * 4,
            width: 800,
            height: 600,
            bytes_per_pixel: 4,
            stride_bytes: 799 * 4,
        };
        let short_buffer = BootFramebuffer {
            stride_bytes: 800 * 4,
            byte_len: 800 * 600 * 4 - 1,
            ..short_stride
        };
        for framebuffer in [short_stride, short_buffer] {
            assert_eq!(
                create(&RAM, None, FirmwareTables::default(), Some(framebuffer)).err(),
                Some(HandoffError::InvalidFramebuffer)
            );
        }
    }

    #[test]
    fn rejects_framebuffer_size_and_address_overflow() {
        let size_overflow = BootFramebuffer {
            physical_address: 0xE000_0000,
            byte_len: usize::MAX,
            width: usize::MAX,
            height: 2,
            bytes_per_pixel: 4,
            stride_bytes: usize::MAX,
        };
        let address_overflow = BootFramebuffer {
            physical_address: u64::MAX - 15,
            byte_len: 32,
            width: 1,
            height: 1,
            bytes_per_pixel: 4,
            stride_bytes: 4,
        };
        for framebuffer in [size_overflow, address_overflow] {
            assert_eq!(
                create(&RAM, None, FirmwareTables::default(), Some(framebuffer)).err(),
                Some(HandoffError::InvalidFramebuffer)
            );
        }
    }
}
