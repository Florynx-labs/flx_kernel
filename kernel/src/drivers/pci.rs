//! Minimal PCI configuration-space scanner for x86 legacy configuration mechanism #1.
//!
//! This discovers PCI functions for later driver binding. It does not enable bus mastering,
//! assign BARs, configure MSI, or claim that any discovered device has a working driver.

use alloc::vec::Vec;

use crate::arch::x86_64::port::Port;
use crate::sync::Spinlock;

const CONFIG_ADDRESS: u16 = 0x0cf8;
const CONFIG_DATA: u16 = 0x0cfc;
const MAX_DEVICES: usize = 128;
const MAX_BUSES: usize = 256;
const MAX_BARS: usize = 6;
const MAX_PCI_CAPABILITIES: usize = 48;
const PCI_STATUS_CAPABILITY_LIST: u16 = 1 << 4;
const PCI_CLASS_BRIDGE: u8 = 0x06;
const PCI_SUBCLASS_PCI_BRIDGE: u8 = 0x04;

/// One enumerated PCI function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PciDevice {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub programming_interface: u8,
    pub header_type: u8,
    /// Raw BAR register values. They are read-only discovery data; this scanner never probes
    /// sizes by writing all ones and never changes the device command register.
    pub bars: [u32; MAX_BARS],
    /// Bounded conventional capability chain. A malformed chain is retained as an error and
    /// never exposed as a partially valid list.
    pub capabilities: PciCapabilityList,
    pub capability_error: Option<PciCapabilityError>,
}

/// One conventional PCI capability header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PciCapability {
    pub id: u8,
    pub offset: u8,
    pub next: u8,
}

/// Errors in a device-provided conventional capability chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PciCapabilityError {
    InvalidOffset(u8),
    InvalidId(u8),
    Cycle(u8),
    TooMany,
}

/// Validated fixed-size list of standard PCI capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciCapabilityList {
    entries: [PciCapability; MAX_PCI_CAPABILITIES],
    count: usize,
}

impl PciCapabilityList {
    pub const EMPTY: Self = Self {
        entries: [PciCapability {
            id: 0,
            offset: 0,
            next: 0,
        }; MAX_PCI_CAPABILITIES],
        count: 0,
    };

    /// Walks the conventional list using aligned config-space reads supplied by the PCI backend.
    fn parse(
        mut offset: u8,
        mut read_word: impl FnMut(u8) -> u32,
    ) -> Result<Self, PciCapabilityError> {
        let mut list = Self::EMPTY;
        let mut visited = [false; MAX_PCI_CAPABILITIES];

        while offset != 0 {
            if !(0x40..=0xfc).contains(&offset) || offset & 0x3 != 0 {
                return Err(PciCapabilityError::InvalidOffset(offset));
            }
            let index = ((offset - 0x40) / 4) as usize;
            if visited[index] {
                return Err(PciCapabilityError::Cycle(offset));
            }
            visited[index] = true;
            if list.count == MAX_PCI_CAPABILITIES {
                return Err(PciCapabilityError::TooMany);
            }

            let header = read_word(offset);
            let id = header as u8;
            if id == 0 || id == 0xff {
                return Err(PciCapabilityError::InvalidId(id));
            }
            let capability = PciCapability {
                id,
                offset,
                next: (header >> 8) as u8,
            };
            list.entries[list.count] = capability;
            list.count += 1;
            offset = capability.next;
        }
        Ok(list)
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = PciCapability> + '_ {
        self.entries[..self.count].iter().copied()
    }

    pub fn find(&self, id: u8) -> Option<PciCapability> {
        self.iter().find(|capability| capability.id == id)
    }
}

impl Default for PciCapabilityList {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Width and address class of a decoded PCI BAR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PciBar {
    /// PCI encodes a 32-bit I/O base even though x86 port instructions accept 16-bit ports.
    /// Keep all address bits here so later driver binding can reject unsupported ranges safely.
    Io {
        base: u32,
    },
    Memory32 {
        base: u32,
        prefetchable: bool,
    },
    Memory64 {
        base: u64,
        prefetchable: bool,
    },
}

impl PciDevice {
    /// Returns the first validated conventional capability with the requested identifier.
    pub fn capability(&self, id: u8) -> Option<PciCapability> {
        self.capabilities.find(id)
    }

    /// Reads one aligned dword from conventional PCI configuration space.
    ///
    /// This read-only accessor is intended for capability decoders. It does not alter command
    /// bits or device state; offsets beyond the 256-byte conventional header are unsupported.
    pub fn read_config_dword(&self, offset: u8) -> Option<u32> {
        if offset & 0x3 != 0 || offset > 0xfc {
            return None;
        }
        Some(read_config(self.bus, self.device, self.function, offset))
    }

    /// Enables I/O-space decoding and suppresses legacy INTx for a device with an I/O BAR.
    ///
    /// The driver must validate every BAR it will use before calling this method. It never
    /// enables bus mastering; DMA-capable drivers need a separate, explicitly reviewed path.
    pub fn enable_io_decode(&self) -> bool {
        if !(0..self.bar_count()).any(|index| matches!(self.bar(index), Some(PciBar::Io { .. }))) {
            return false;
        }

        let command = read_config(self.bus, self.device, self.function, 0x04) as u16;
        // Write only the 16-bit command field. The adjacent status field is write-one-to-clear.
        write_config(
            self.bus,
            self.device,
            self.function,
            0x04,
            (command | (1 << 10) | 1) as u32,
        );
        true
    }

    /// Enables memory-space decoding for a device with at least one validated memory BAR.
    ///
    /// This does not enable bus mastering; it only makes assigned MMIO BARs respond to CPU
    /// accesses. The caller must reserve and map the BAR before probing device registers.
    pub fn enable_memory_decode(&self) -> bool {
        if !(0..self.bar_count()).any(|index| {
            matches!(
                self.bar(index),
                Some(PciBar::Memory32 { .. } | PciBar::Memory64 { .. })
            )
        }) {
            return false;
        }

        let command = read_config(self.bus, self.device, self.function, 0x04) as u16;
        // Write only the command field; the adjacent status field is write-one-to-clear.
        write_config(
            self.bus,
            self.device,
            self.function,
            0x04,
            (command | (1 << 1)) as u32,
        );
        true
    }

    /// Enables PCI bus mastering for this device.
    ///
    /// Call only after a bound driver has prepared and validated every DMA address it exposes.
    /// This kernel does not yet provide an IOMMU or general DMA isolation.
    pub fn enable_bus_mastering(&self) {
        let command = read_config(self.bus, self.device, self.function, 0x04) as u16;
        // Write only the 16-bit command field; preserve I/O decode and INTx-disable state.
        write_config(
            self.bus,
            self.device,
            self.function,
            0x04,
            (command | (1 << 2)) as u32,
        );
    }

    /// Disables PCI bus mastering after a driver has stopped its device queues.
    pub fn disable_bus_mastering(&self) {
        let command = read_config(self.bus, self.device, self.function, 0x04) as u16;
        write_config(
            self.bus,
            self.device,
            self.function,
            0x04,
            (command & !(1 << 2)) as u32,
        );
    }

    /// Reports whether PCI bus mastering is currently enabled.
    pub fn bus_mastering_enabled(&self) -> bool {
        read_config(self.bus, self.device, self.function, 0x04) as u16 & (1 << 2) != 0
    }

    /// Decodes one implemented BAR without touching PCI configuration state.
    ///
    /// A 64-bit BAR consumes the following register, so that following index returns `None`.
    pub fn bar(&self, index: usize) -> Option<PciBar> {
        if index >= self.bar_count() || self.bars[index] == 0 {
            return None;
        }
        if index != 0 && self.is_64bit_memory_bar(index - 1) {
            return None;
        }

        let raw = self.bars[index];
        if raw & 1 != 0 {
            return Some(PciBar::Io { base: raw & !0x3 });
        }

        let prefetchable = raw & 0x8 != 0;
        match (raw >> 1) & 0x3 {
            0 => Some(PciBar::Memory32 {
                base: raw & !0xf,
                prefetchable,
            }),
            2 if index + 1 < self.bar_count() => {
                let base = ((self.bars[index + 1] as u64) << 32) | ((raw & !0xf) as u64);
                Some(PciBar::Memory64 { base, prefetchable })
            }
            // Reserved memory BAR types and truncated 64-bit BARs are not usable.
            _ => None,
        }
    }

    fn bar_count(&self) -> usize {
        match self.header_type & 0x7f {
            0 => 6,
            1 => 2,
            _ => 0,
        }
    }

    fn is_64bit_memory_bar(&self, index: usize) -> bool {
        index < self.bar_count() && self.bars[index] & 1 == 0 && (self.bars[index] >> 1) & 0x3 == 2
    }
}

#[derive(Clone, Copy)]
struct DeviceInventory {
    devices: Vec<PciDevice>,
    count: usize,
    buses_scanned: usize,
    overflow: bool,
}

impl DeviceInventory {
    const EMPTY: Self = Self {
        devices: Vec::new(),
        count: 0,
        buses_scanned: 0,
        overflow: false,
    };

    fn allocate() -> Result<Self, alloc::collections::TryReserveError> {
        let mut devices = Vec::new();
        devices.try_reserve_exact(MAX_DEVICES)?;
        devices.resize(MAX_DEVICES, PciDevice::default());
        Ok(Self {
            devices,
            count: 0,
            buses_scanned: 0,
            overflow: false,
        })
    }
}

static CONFIG_LOCK: Spinlock<()> = Spinlock::new(());
static INVENTORY: Spinlock<DeviceInventory> = Spinlock::new(DeviceInventory::EMPTY);

/// Reads an aligned 32-bit PCI configuration register using mechanism #1.
fn read_config(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    debug_assert!(device < 32);
    debug_assert!(function < 8);
    debug_assert_eq!(offset & 3, 0);

    let _guard = CONFIG_LOCK.lock();
    let address = config_address(bus, device, function, offset);
    let mut address_port = Port::<u32>::new(CONFIG_ADDRESS);
    let data_port = Port::<u32>::new(CONFIG_DATA);
    // SAFETY: x86 PCI mechanism #1 reserves CF8/CFC for configuration access; the global
    // lock keeps the address and data phases atomic with respect to other kernel callers.
    unsafe {
        address_port.write(address);
        data_port.read()
    }
}

fn write_config(bus: u8, device: u8, function: u8, offset: u8, value: u32) {
    debug_assert!(device < 32);
    debug_assert!(function < 8);
    debug_assert_eq!(offset & 3, 0);

    let _guard = CONFIG_LOCK.lock();
    let address = config_address(bus, device, function, offset);
    let mut address_port = Port::<u32>::new(CONFIG_ADDRESS);
    let mut data_port = Port::<u32>::new(CONFIG_DATA);
    // SAFETY: The same configuration lock covers this mechanism #1 address/data sequence.
    unsafe {
        address_port.write(address);
        data_port.write(value);
    }
}

const fn config_address(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    0x8000_0000
        | ((bus as u32) << 16)
        | ((device as u32) << 11)
        | ((function as u32) << 8)
        | ((offset as u32) & 0xfc)
}

fn read_device(bus: u8, device: u8, function: u8) -> Option<PciDevice> {
    let identity = read_config(bus, device, function, 0x00);
    let vendor_id = identity as u16;
    if vendor_id == 0xffff {
        return None;
    }

    let class = read_config(bus, device, function, 0x08);
    let header = read_config(bus, device, function, 0x0c);
    let status = (read_config(bus, device, function, 0x04) >> 16) as u16;
    let header_type = (header >> 16) as u8;
    let bar_count = match header_type & 0x7f {
        0 => 6,
        1 => 2,
        _ => 0,
    };
    let mut bars = [0; MAX_BARS];
    for (index, bar) in bars.iter_mut().take(bar_count).enumerate() {
        *bar = read_config(bus, device, function, 0x10 + (index as u8 * 4));
    }
    let (capabilities, capability_error) = if status & PCI_STATUS_CAPABILITY_LIST != 0
        && matches!(header_type & 0x7f, 0 | 1)
    {
        let first = read_config(bus, device, function, 0x34) as u8;
        match PciCapabilityList::parse(first, |offset| read_config(bus, device, function, offset)) {
            Ok(list) => (list, None),
            Err(error) => (PciCapabilityList::EMPTY, Some(error)),
        }
    } else {
        (PciCapabilityList::EMPTY, None)
    };
    Some(PciDevice {
        bus,
        device,
        function,
        vendor_id,
        device_id: (identity >> 16) as u16,
        programming_interface: (class >> 8) as u8,
        subclass: (class >> 16) as u8,
        class_code: (class >> 24) as u8,
        header_type,
        bars,
        capabilities,
        capability_error,
    })
}

/// Scans reachable PCI buses and publishes a bounded inventory.
///
/// PCI-to-PCI bridges contribute their secondary bus to the traversal. Unknown or absent
/// functions are skipped; inventory overflow is reported while the scan continues.
pub fn init() -> (usize, usize, bool) {
    // The fixed inventory is sizeable because each device carries a bounded capability list.
    // Allocate it after heap initialization rather than consuming the small boot stack.
    let Ok(mut inventory) = DeviceInventory::allocate() else {
        return (0, 0, true);
    };
    let mut pending = [0u8; MAX_BUSES];
    let mut queued = [false; MAX_BUSES];
    let mut pending_len = 1usize;
    pending[0] = 0;
    queued[0] = true;

    while pending_len != 0 {
        pending_len -= 1;
        let bus = pending[pending_len];
        inventory.buses_scanned += 1;

        for device in 0..32u8 {
            let Some(first) = read_device(bus, device, 0) else {
                continue;
            };
            let function_count = if first.header_type & 0x80 != 0 { 8 } else { 1 };
            for function in 0..function_count {
                let candidate = if function == 0 {
                    Some(first)
                } else {
                    read_device(bus, device, function)
                };
                let Some(found) = candidate else {
                    continue;
                };
                record_device(&mut inventory, found);

                if found.class_code == PCI_CLASS_BRIDGE && found.subclass == PCI_SUBCLASS_PCI_BRIDGE
                {
                    let buses = read_config(bus, device, function, 0x18);
                    let secondary = (buses >> 8) as u8;
                    queue_secondary_bus(&mut pending, &mut pending_len, &mut queued, secondary);
                }
            }
        }
    }

    let result = (inventory.count, inventory.buses_scanned, inventory.overflow);
    *INVENTORY.lock() = inventory;
    result
}

fn record_device(inventory: &mut DeviceInventory, device: PciDevice) {
    if inventory.count < MAX_DEVICES && inventory.count < inventory.devices.len() {
        inventory.devices[inventory.count] = device;
        inventory.count += 1;
    } else {
        inventory.overflow = true;
    }
}

fn queue_secondary_bus(
    pending: &mut [u8; MAX_BUSES],
    pending_len: &mut usize,
    queued: &mut [bool; MAX_BUSES],
    secondary: u8,
) {
    if secondary == 0 || queued[secondary as usize] || *pending_len == MAX_BUSES {
        return;
    }
    queued[secondary as usize] = true;
    pending[*pending_len] = secondary;
    *pending_len += 1;
}

/// Number of devices retained in the inventory from the last scan.
pub fn device_count() -> usize {
    INVENTORY.lock().count
}

/// Returns one device by its inventory index.
pub fn device(index: usize) -> Option<PciDevice> {
    let inventory = INVENTORY.lock();
    inventory
        .devices
        .get(index)
        .copied()
        .filter(|_| index < inventory.count)
}

/// Finds the first device with a matching vendor and device ID.
pub fn find(vendor_id: u16, device_id: u16) -> Option<PciDevice> {
    let inventory = INVENTORY.lock();
    inventory.devices[..inventory.count]
        .iter()
        .find(|device| device.vendor_id == vendor_id && device.device_id == device_id)
        .copied()
}

#[cfg(test)]
mod tests {
    use super::{config_address, queue_secondary_bus, PciBar, PciDevice, MAX_BARS, MAX_BUSES};

    #[test]
    fn encodes_pci_configuration_address_fields() {
        assert_eq!(
            config_address(2, 3, 1, 0x0d),
            0x8000_0000 | (2 << 16) | (3 << 11) | (1 << 8) | 0x0c,
        );
    }

    #[test]
    fn pci_device_record_keeps_location_and_classification() {
        let device = PciDevice {
            bus: 4,
            device: 7,
            function: 2,
            vendor_id: 0x1234,
            device_id: 0xabcd,
            class_code: 0x02,
            subclass: 0x00,
            programming_interface: 0x01,
            header_type: 0x80,
            bars: [0; MAX_BARS],
            ..PciDevice::default()
        };
        assert_eq!((device.bus, device.device, device.function), (4, 7, 2));
        assert_eq!((device.vendor_id, device.device_id), (0x1234, 0xabcd));
        assert_eq!(
            (
                device.class_code,
                device.subclass,
                device.programming_interface
            ),
            (2, 0, 1)
        );
    }

    #[test]
    fn bridge_bus_queue_skips_root_and_duplicate_buses() {
        let mut pending = [0u8; MAX_BUSES];
        let mut queued = [false; MAX_BUSES];
        let mut count = 1;
        pending[0] = 0;
        queued[0] = true;

        queue_secondary_bus(&mut pending, &mut count, &mut queued, 0);
        queue_secondary_bus(&mut pending, &mut count, &mut queued, 4);
        queue_secondary_bus(&mut pending, &mut count, &mut queued, 4);

        assert_eq!(count, 2);
        assert_eq!(pending[1], 4);
    }

    #[test]
    fn bridge_bus_queue_stays_within_fixed_capacity() {
        let mut pending = [0u8; MAX_BUSES];
        let mut queued = [false; MAX_BUSES];
        let mut count = MAX_BUSES;

        queue_secondary_bus(&mut pending, &mut count, &mut queued, 7);

        assert_eq!(count, MAX_BUSES);
        assert!(!queued[7]);
    }

    #[test]
    fn decodes_io_and_32_bit_memory_bars() {
        let mut device = PciDevice {
            header_type: 0,
            ..PciDevice::default()
        };
        device.bars[0] = 0xc001;
        device.bars[1] = 0xabc0_0008;

        assert_eq!(device.bar(0), Some(PciBar::Io { base: 0xc000 }));
        assert_eq!(
            device.bar(1),
            Some(PciBar::Memory32 {
                base: 0xabc0_0000,
                prefetchable: true,
            })
        );
    }

    #[test]
    fn preserves_upper_bits_of_io_bar_instead_of_truncating_to_x86_port_width() {
        let mut device = PciDevice {
            header_type: 0,
            ..PciDevice::default()
        };
        device.bars[0] = 0x0001_c001;

        assert_eq!(device.bar(0), Some(PciBar::Io { base: 0x0001_c000 }));
    }

    #[test]
    fn decodes_64_bit_bar_and_hides_its_upper_register() {
        let mut device = PciDevice {
            header_type: 0,
            ..PciDevice::default()
        };
        device.bars[2] = 0x1234_5004;
        device.bars[3] = 0x0000_0001;

        assert_eq!(
            device.bar(2),
            Some(PciBar::Memory64 {
                base: 0x0000_0001_1234_5000,
                prefetchable: false,
            })
        );
        assert_eq!(device.bar(3), None);
    }

    #[test]
    fn rejects_reserved_and_truncated_bars() {
        let mut reserved = PciDevice {
            header_type: 0,
            ..PciDevice::default()
        };
        reserved.bars[0] = 0x1002; // Reserved memory BAR type 1.
        assert_eq!(reserved.bar(0), None);

        let mut truncated = PciDevice {
            header_type: 1, // PCI-to-PCI bridge header has only two BAR registers.
            ..PciDevice::default()
        };
        truncated.bars[1] = 0x2004;
        assert_eq!(truncated.bar(1), None);
    }

    #[test]
    fn parses_bounded_conventional_capability_chains_and_finds_by_id() {
        use super::{PciCapabilityError, PciCapabilityList};
        let mut config = [0u32; 64];
        config[0x40 / 4] = 0x44_09; // vendor-specific capability, followed by 0x44
        config[0x44 / 4] = 0x05; // MSI capability, end of list
        let list = PciCapabilityList::parse(0x40, |offset| config[offset as usize / 4]).unwrap();

        assert_eq!(list.len(), 2);
        assert_eq!(list.find(0x05).unwrap().offset, 0x44);
        assert_eq!(list.find(0x09).unwrap().next, 0x44);
        assert_eq!(list.find(0x11), None);
        assert_eq!(
            PciCapabilityList::parse(0x41, |_| 0),
            Err(PciCapabilityError::InvalidOffset(0x41))
        );
    }

    #[test]
    fn rejects_out_of_range_and_cyclic_capability_pointers() {
        use super::{PciCapabilityError, PciCapabilityList};
        assert_eq!(
            PciCapabilityList::parse(0x38, |_| 0),
            Err(PciCapabilityError::InvalidOffset(0x38))
        );
        assert_eq!(
            PciCapabilityList::parse(0xff, |_| 0),
            Err(PciCapabilityError::InvalidOffset(0xff))
        );
        assert_eq!(
            PciCapabilityList::parse(0x40, |_| 0),
            Err(PciCapabilityError::InvalidId(0))
        );

        let mut config = [0u32; 64];
        config[0x40 / 4] = 0x44_01;
        config[0x44 / 4] = 0x40_05;
        assert_eq!(
            PciCapabilityList::parse(0x40, |offset| config[offset as usize / 4]),
            Err(PciCapabilityError::Cycle(0x40))
        );
    }

    #[test]
    fn accepts_a_fully_bounded_capability_chain() {
        use super::{PciCapabilityList, MAX_PCI_CAPABILITIES};
        let mut config = [0u32; 64];
        for index in 0..MAX_PCI_CAPABILITIES {
            let offset = 0x40 + (index as u8 * 4);
            let next = if index + 1 == MAX_PCI_CAPABILITIES {
                0
            } else {
                offset + 4
            };
            config[offset as usize / 4] = ((index as u32 + 1) & 0xff) | ((next as u32) << 8);
        }
        let list = PciCapabilityList::parse(0x40, |offset| config[offset as usize / 4]).unwrap();
        assert_eq!(list.len(), MAX_PCI_CAPABILITIES);
    }
}
