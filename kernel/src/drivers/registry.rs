//! Compile-time PCI driver matching for the currently supported x86_64 devices.
//!
//! The registry is deliberately static: it allocates no memory and only returns devices from
//! the read-only PCI inventory. A match is not a successful attachment; each driver must still
//! validate its BARs, DMA mapping and device state before enabling bus mastering.

use crate::drivers::pci::{self, PciDevice};
use crate::drivers::bus::{find_driver, DeviceIdentity, DeviceMatch, DriverRegistration};

const VIRTIO_VENDOR_ID: u16 = 0x1af4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverId {
    VirtioBlockLegacy = 1,
    VirtioNetLegacy = 2,
    VirtioRngLegacy = 3,
}

const BLOCK_MATCHES: [DeviceMatch; 1] = [DeviceMatch::pci(VIRTIO_VENDOR_ID, 0x1001)];
const NET_MATCHES: [DeviceMatch; 1] = [DeviceMatch::pci(VIRTIO_VENDOR_ID, 0x1000)];
const RNG_MATCHES: [DeviceMatch; 1] = [DeviceMatch::pci(VIRTIO_VENDOR_ID, 0x1005)];
const DRIVERS: [DriverRegistration; 3] = [
    DriverRegistration { id: DriverId::VirtioBlockLegacy as u16, name: "virtio-block-legacy", matches: &BLOCK_MATCHES },
    DriverRegistration { id: DriverId::VirtioNetLegacy as u16, name: "virtio-net-legacy", matches: &NET_MATCHES },
    DriverRegistration { id: DriverId::VirtioRngLegacy as u16, name: "virtio-rng-legacy", matches: &RNG_MATCHES },
];

/// Copies every matching function into caller-owned bounded storage and returns the total
/// number of matches. If `output` is smaller than the match set, only its prefix is copied;
/// the returned total lets the caller detect truncation without allocating memory.
pub fn find_all(id: DriverId, output: &mut [PciDevice]) -> usize {
    if !DRIVERS.iter().any(|entry| entry.id == id as u16) {
        return 0;
    }
    collect_matches(
        id,
        (0..pci::device_count()).filter_map(pci::device),
        output,
    )
}

/// Returns the first device matched by this driver's static registration.
///
/// This convenience API remains for the current single-instance drivers. New multi-instance
/// attach paths should use `find_all` and give each BDF independent queue and DMA state.
pub fn find(id: DriverId) -> Option<PciDevice> {
    let mut first = [PciDevice::default(); 1];
    (find_all(id, &mut first) > 0).then_some(first[0])
}

#[cfg(test)]
mod tests {
    use super::{collect_matches, matching_driver, DriverId, DRIVERS, VIRTIO_VENDOR_ID};
    use crate::drivers::pci::PciDevice;

    #[test]
    fn registrations_are_unique_and_match_only_the_declared_legacy_ids() {
        assert_eq!(DRIVERS.len(), 3);
        for (index, entry) in DRIVERS.iter().enumerate() {
            assert!(DRIVERS[index + 1..].iter().all(|other| other.id != entry.id));
            assert!(entry.matches.iter().all(|rule| rule.vendor_id == Some(VIRTIO_VENDOR_ID)));
            assert!(entry.matches.iter().all(|rule| {
                rule.bus == crate::drivers::bus::DeviceBus::Pci
                    && rule.vendor_id == Some(VIRTIO_VENDOR_ID)
            }));
        }

        let rng = PciDevice {
            vendor_id: VIRTIO_VENDOR_ID,
            device_id: 0x1005,
            ..PciDevice::default()
        };
        let block = PciDevice {
            device_id: 0x1001,
            ..rng
        };
        let modern_rng = PciDevice {
            device_id: 0x1044,
            ..rng
        };
        let net = PciDevice {
            device_id: 0x1000,
            ..rng
        };
        let modern_net = PciDevice {
            device_id: 0x1041,
            ..rng
        };
        assert!(matches!(matching_driver(&rng), Some(DriverId::VirtioRngLegacy)));
        assert!(matches!(matching_driver(&block), Some(DriverId::VirtioBlockLegacy)));
        assert!(matches!(matching_driver(&net), Some(DriverId::VirtioNetLegacy)));
        assert_eq!(matching_driver(&modern_rng), None);
        assert_eq!(matching_driver(&modern_net), None);
    }

    #[test]
    fn bounded_discovery_returns_all_matches_and_reports_truncation() {
        let first = PciDevice {
            bus: 0,
            device: 3,
            vendor_id: VIRTIO_VENDOR_ID,
            device_id: 0x1001,
            ..PciDevice::default()
        };
        let second = PciDevice {
            bus: 2,
            device: 7,
            ..first
        };
        let other = PciDevice {
            device_id: 0x1000,
            ..first
        };
        let mut output = [PciDevice::default(); 2];
        let total = collect_matches(
            DriverId::VirtioBlockLegacy,
            [first, other, second],
            &mut output,
        );
        assert_eq!(total, 2);
        assert_eq!((output[0].bus, output[0].device), (0, 3));
        assert_eq!((output[1].bus, output[1].device), (2, 7));

        let mut truncated = [PciDevice::default(); 1];
        let total = collect_matches(
            DriverId::VirtioBlockLegacy,
            [first, other, second],
            &mut truncated,
        );
        assert_eq!(total, 2);
        assert_eq!((truncated[0].bus, truncated[0].device), (0, 3));
    }

    #[test]
    fn unmatched_device_type_produces_no_candidates() {
        let modern = PciDevice {
            vendor_id: VIRTIO_VENDOR_ID,
            device_id: 0x1041,
            ..PciDevice::default()
        };
        let mut output = [PciDevice::default(); 2];
        assert_eq!(
            collect_matches(DriverId::VirtioNetLegacy, [modern], &mut output),
            0
        );
    }
}

fn collect_matches(
    id: DriverId,
    devices: impl IntoIterator<Item = PciDevice>,
    output: &mut [PciDevice],
) -> usize {
    let mut total = 0;
    for device in devices {
        if matching_driver(&device) != Some(id) {
            continue;
        }
        if let Some(slot) = output.get_mut(total) {
            *slot = device;
        }
        total += 1;
    }
    total
}

fn matching_driver(device: &PciDevice) -> Option<DriverId> {
    let identity = DeviceIdentity::pci(
        device.vendor_id,
        device.device_id,
        device.class_code,
        device.subclass,
    );
    let id = find_driver(&DRIVERS, &identity)?.id;
    match id {
        value if value == DriverId::VirtioBlockLegacy as u16 => Some(DriverId::VirtioBlockLegacy),
        value if value == DriverId::VirtioNetLegacy as u16 => Some(DriverId::VirtioNetLegacy),
        value if value == DriverId::VirtioRngLegacy as u16 => Some(DriverId::VirtioRngLegacy),
        _ => None,
    }
    let identity = DeviceIdentity::pci(
        device.vendor_id,
        device.device_id,
        device.class_code,
        device.subclass,
    );
    match find_driver(&DRIVERS, &identity)?.id {
        value if value == DriverId::VirtioBlockLegacy as u16 => Some(DriverId::VirtioBlockLegacy),
        value if value == DriverId::VirtioNetLegacy as u16 => Some(DriverId::VirtioNetLegacy),
        value if value == DriverId::VirtioRngLegacy as u16 => Some(DriverId::VirtioRngLegacy),
        _ => None,
    }
}
