//! AArch64 firmware handoff adapters.
use crate::arch::aarch64::psci;
use crate::boot::dtb::DeviceTree;

/// Initialize PSCI using the conduit declared by a validated firmware device tree.
pub fn initialize_psci(tree: &DeviceTree<'_>) -> bool {
    let method = tree.compatible_property("arm,psci-1.0", "method")
        .or_else(|| tree.compatible_property("arm,psci-0.2", "method"))
        .or_else(|| tree.compatible_property("arm,psci", "method"));
    method.is_some_and(psci::init_from_method)
}
