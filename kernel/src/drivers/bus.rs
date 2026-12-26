//! Bus-neutral device identities and static driver matching.
//!
//! PCI and Device Tree describe hardware differently. This small common layer normalizes the
//! identifiers used for driver selection while leaving resource discovery and probing to each
//! bus backend. It is allocation-free and never grants MMIO or DMA access by itself.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceBus {
    Pci,
    DeviceTree,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceIdentity<'a> {
    pub bus: DeviceBus,
    pub vendor_id: Option<u16>,
    pub device_id: Option<u16>,
    pub class_code: Option<u8>,
    pub subclass: Option<u8>,
    pub compatible: Option<&'a str>,
}

impl<'a> DeviceIdentity<'a> {
    pub const fn pci(vendor_id: u16, device_id: u16, class_code: u8, subclass: u8) -> Self {
        Self {
            bus: DeviceBus::Pci,
            vendor_id: Some(vendor_id),
            device_id: Some(device_id),
            class_code: Some(class_code),
            subclass: Some(subclass),
            compatible: None,
        }
    }

    pub const fn device_tree(compatible: &'a str) -> Self {
        Self {
            bus: DeviceBus::DeviceTree,
            vendor_id: None,
            device_id: None,
            class_code: None,
            subclass: None,
            compatible: Some(compatible),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceMatch {
    pub bus: DeviceBus,
    pub vendor_id: Option<u16>,
    pub device_id: Option<u16>,
    pub class_code: Option<u8>,
    pub subclass: Option<u8>,
    pub compatible: Option<&'static str>,
}

impl DeviceMatch {
    pub const fn pci(vendor_id: u16, device_id: u16) -> Self {
        Self {
            bus: DeviceBus::Pci,
            vendor_id: Some(vendor_id),
            device_id: Some(device_id),
            class_code: None,
            subclass: None,
            compatible: None,
        }
    }

    pub const fn pci_class(class_code: u8, subclass: u8) -> Self {
        Self {
            bus: DeviceBus::Pci,
            vendor_id: None,
            device_id: None,
            class_code: Some(class_code),
            subclass: Some(subclass),
            compatible: None,
        }
    }

    pub const fn device_tree(compatible: &'static str) -> Self {
        Self {
            bus: DeviceBus::DeviceTree,
            vendor_id: None,
            device_id: None,
            class_code: None,
            subclass: None,
            compatible: Some(compatible),
        }
    }

    /// Matches only within the same bus and requires at least one concrete identity selector.
    pub fn matches(&self, device: &DeviceIdentity<'_>) -> bool {
        let has_selector = self.vendor_id.is_some()
            || self.device_id.is_some()
            || self.class_code.is_some()
            || self.subclass.is_some()
            || self.compatible.is_some();
        has_selector
            && self.bus == device.bus
            && self
                .vendor_id
                .is_none_or(|expected| device.vendor_id == Some(expected))
            && self
                .device_id
                .is_none_or(|expected| device.device_id == Some(expected))
            && self
                .class_code
                .is_none_or(|expected| device.class_code == Some(expected))
            && self
                .subclass
                .is_none_or(|expected| device.subclass == Some(expected))
            && self
                .compatible
                .is_none_or(|expected| device.compatible == Some(expected))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverRegistration {
    pub id: u16,
    pub name: &'static str,
    pub matches: &'static [DeviceMatch],
}

pub fn find_driver<'a>(
    registrations: &'a [DriverRegistration],
    device: &DeviceIdentity<'_>,
) -> Option<&'a DriverRegistration> {
    registrations
        .iter()
        .find(|driver| driver.matches.iter().any(|entry| entry.matches(device)))
}

/// Matches the first registered Device Tree driver against a NUL-separated compatible list.
/// Invalid UTF-8 entries are ignored, and no allocation is performed.
pub fn find_device_tree_driver<'a>(
    registrations: &'a [DriverRegistration],
    compatible_list: &[u8],
) -> Option<&'a DriverRegistration> {
    compatible_list
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| core::str::from_utf8(entry).ok())
        .find_map(|compatible| find_driver(registrations, &DeviceIdentity::device_tree(compatible)))
}

#[cfg(test)]
mod tests {
    use super::{
        find_device_tree_driver, find_driver, DeviceBus, DeviceIdentity, DeviceMatch,
        DriverRegistration,
    };

    static MATCHES: [DeviceMatch; 2] = [
        DeviceMatch::pci(0x1af4, 0x1000),
        DeviceMatch::device_tree("arm,pl011"),
    ];
    static DRIVERS: [DriverRegistration; 1] = [DriverRegistration {
        id: 7,
        name: "console",
        matches: &MATCHES,
    }];

    #[test]
    fn one_catalog_matches_pci_and_device_tree_without_cross_bus_matches() {
        assert_eq!(
            find_driver(&DRIVERS, &DeviceIdentity::pci(0x1af4, 0x1000, 2, 0))
                .map(|driver| driver.name),
            Some("console")
        );
        assert_eq!(
            find_driver(&DRIVERS, &DeviceIdentity::device_tree("arm,pl011"))
                .map(|driver| driver.id),
            Some(7)
        );
        assert_eq!(
            find_driver(&DRIVERS, &DeviceIdentity::device_tree("snps,dw-apb-uart")),
            None
        );
        assert_eq!(DeviceBus::Pci, DeviceIdentity::pci(1, 2, 3, 4).bus);
    }

    #[test]
    fn rejects_empty_match_rules_and_requires_all_declared_fields() {
        let empty = DeviceMatch {
            bus: DeviceBus::Pci,
            vendor_id: None,
            device_id: None,
            class_code: None,
            subclass: None,
            compatible: None,
        };
        assert!(!empty.matches(&DeviceIdentity::pci(0x1af4, 0x1000, 2, 0)));
        assert!(!DeviceMatch::pci_class(1, 6).matches(&DeviceIdentity::pci(0x1af4, 0x1000, 2, 0)));
    }

    #[test]
    fn matches_null_separated_device_tree_compatible_property_without_allocating() {
        let candidate = b"vendor,unknown\0arm,pl011\0";
        assert_eq!(
            find_device_tree_driver(&DRIVERS, candidate).map(|driver| driver.name),
            Some("console")
        );
        assert_eq!(
            find_device_tree_driver(&DRIVERS, b"\xff\0vendor,unknown\0"),
            None
        );
    }
}
