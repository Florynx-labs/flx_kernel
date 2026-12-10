//! AArch64 firmware handoff adapters.
use crate::arch::aarch64::psci;
use crate::boot::dtb::{DeviceTree, DtbError, RegisterRange};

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
    let redistributor = ranges.next().ok_or(GicDiscoveryError::MissingRedistributor)?;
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
    Ok(GicV3PhysicalRanges { distributor, redistributor })
}

/// Initialize PSCI using the conduit declared by a validated firmware device tree.
pub fn initialize_psci(tree: &DeviceTree<'_>) -> bool {
    let method = tree.compatible_property("arm,psci-1.0", "method")
        .or_else(|| tree.compatible_property("arm,psci-0.2", "method"))
        .or_else(|| tree.compatible_property("arm,psci", "method"));
    method.is_some_and(psci::init_from_method)
}
