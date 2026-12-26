//! AArch64 firmware handoff adapters.
use crate::arch::aarch64::{gic::GicV3MmioBases, psci};
use crate::boot::dtb::{DeviceTree, DtbError, RegisterRange};
use core::ptr::NonNull;

/// Physical GICv3 register windows discovered from the firmware device tree.
///
/// These are physical ranges only. They must be mapped as Device memory before they are
/// converted into GicV3MmioBases and passed to the interrupt-controller driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GicV3PhysicalRanges {
    pub distributor: RegisterRange,
    pub redistributor: RegisterRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GicDiscoveryError {
    Dtb(DtbError),
    MissingDistributor,
    MissingRedistributor,
    UnsupportedAdditionalRegion,
    InvalidRegisterWindow,
    MappingFailed,
}

/// Platform contract for mapping physical MMIO windows into the kernel virtual address space.
///
/// # Safety
/// Implementations must return a stable, writable mapping of exactly the requested device
/// range, using Device memory attributes (never Normal cacheable RAM attributes). The mapping
/// must remain valid for the lifetime of every driver that retains the returned address.
pub unsafe trait DeviceMmioMapper {
    fn map_device(&self, physical_address: u64, size: usize) -> Option<NonNull<u8>>;
}

/// Map discovered GICv3 physical windows and produce the virtual bases consumed by the driver.
///
/// The mapper implementation owns page-table construction, memory attributes and mapping
/// lifetime. This adapter only validates representability and alignment before exposing bases.
pub fn map_gicv3_mmio<M: DeviceMmioMapper>(
    ranges: GicV3PhysicalRanges,
    mapper: &M,
) -> Result<GicV3MmioBases, GicDiscoveryError> {
    let distributor_size =
        usize::try_from(ranges.distributor.size).map_err(|_| GicDiscoveryError::MappingFailed)?;
    let redistributor_size =
        usize::try_from(ranges.redistributor.size).map_err(|_| GicDiscoveryError::MappingFailed)?;
    let distributor = mapper
        .map_device(ranges.distributor.address, distributor_size)
        .ok_or(GicDiscoveryError::MappingFailed)?;
    let redistributor = mapper
        .map_device(ranges.redistributor.address, redistributor_size)
        .ok_or(GicDiscoveryError::MappingFailed)?;
    if distributor.as_ptr() as usize & 3 != 0 || redistributor.as_ptr() as usize & 3 != 0 {
        return Err(GicDiscoveryError::MappingFailed);
    }
    Ok(GicV3MmioBases {
        distributor: distributor.as_ptr() as usize,
        redistributor: redistributor.as_ptr() as usize,
    })
}

/// Discover the standard two-window GICv3 layout on the root physical bus.
///
/// The first reg tuple is the distributor and the second is the redistributor region.
/// Multiple redistributor regions and nested bus address translation are deliberately
/// rejected until platform memory mapping and multi-region redistributor discovery exist.
pub fn discover_gicv3_ranges(
    tree: &DeviceTree<'_>,
) -> Result<GicV3PhysicalRanges, GicDiscoveryError> {
    let mut ranges = tree
        .compatible_register_ranges("arm,gic-v3")
        .map_err(GicDiscoveryError::Dtb)?;
    let distributor = ranges.next().ok_or(GicDiscoveryError::MissingDistributor)?;
    let redistributor = ranges
        .next()
        .ok_or(GicDiscoveryError::MissingRedistributor)?;
    if ranges.next().is_some() {
        return Err(GicDiscoveryError::UnsupportedAdditionalRegion);
    }
    // GICD needs at least its first register page. The boot CPU redistributor frame
    // occupies 128 KiB; platform-specific stride/affinity discovery is a later step.
    if distributor.address & 0xffff != 0
        || redistributor.address & 0xffff != 0
        || distributor.size < 0x1000
        || redistributor.size < 0x2_0000
    {
        return Err(GicDiscoveryError::InvalidRegisterWindow);
    }
    Ok(GicV3PhysicalRanges {
        distributor,
        redistributor,
    })
}

/// Initialize PSCI using the conduit declared by a validated firmware device tree.
pub fn initialize_psci(tree: &DeviceTree<'_>) -> bool {
    let method = tree
        .compatible_property("arm,psci-1.0", "method")
        .or_else(|| tree.compatible_property("arm,psci-0.2", "method"))
        .or_else(|| tree.compatible_property("arm,psci", "method"));
    method.is_some_and(psci::init_from_method)
}
