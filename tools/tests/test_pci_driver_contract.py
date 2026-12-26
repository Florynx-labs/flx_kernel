"""Source contracts for safe PCI discovery and explicit device-driver controls."""

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
PCI = (ROOT / "kernel/src/drivers/pci.rs").read_text(encoding="utf-8")
PORT = (ROOT / "kernel/src/arch/x86_64/port.rs").read_text(encoding="utf-8")
MAIN = (ROOT / "kernel/src/main.rs").read_text(encoding="utf-8")
BOOT = (ROOT / "tools/ci/check_boot.sh").read_text(encoding="utf-8")


class PciDriverContractTests(unittest.TestCase):
    def test_scanner_serializes_config_address_and_data_phases(self):
        self.assertIn("static CONFIG_LOCK: Spinlock<()>", PCI)
        self.assertIn("CONFIG_ADDRESS", PCI)
        self.assertIn("CONFIG_DATA", PCI)
        self.assertIn("address_port.write(address);", PCI)
        self.assertIn("data_port.read()", PCI)
        self.assertIn('"in eax, dx"', PORT)
        self.assertIn('"out dx, eax"', PORT)

    def test_inventory_is_bounded_and_uses_pci_bridge_secondary_buses(self):
        self.assertIn("const MAX_DEVICES: usize = 128;", PCI)
        self.assertIn("const MAX_BUSES: usize = 256;", PCI)
        self.assertIn("PCI_SUBCLASS_PCI_BRIDGE", PCI)
        self.assertIn("let secondary = (buses >> 8) as u8;", PCI)
        self.assertIn("pub fn find(vendor_id: u16, device_id: u16)", PCI)
        self.assertIn("pub fn bar(&self, index: usize) -> Option<PciBar>", PCI)
        self.assertRegex(PCI, r"Memory64\s*\{\s*base:\s*u64")
        self.assertIn("PciCapabilityList::parse", PCI)
        self.assertIn("PciCapabilityError::Cycle", PCI)
        self.assertIn("MAX_PCI_CAPABILITIES: usize = 48", PCI)

    def test_large_inventory_is_heap_allocated_not_placed_on_boot_stack(self):
        self.assertIn("devices: Vec<PciDevice>", PCI)
        self.assertIn("fn allocate()", PCI)
        self.assertIn("try_reserve_exact(MAX_DEVICES)", PCI)
        self.assertIn("DeviceInventory::allocate()", PCI)
        self.assertIn("return (0, 0, true)", PCI)
        self.assertNotIn("devices: [PciDevice;", PCI)

    def test_scanner_never_writes_config_and_driver_enables_dma_explicitly(self):
        scanner = PCI[PCI.index("pub fn init()"):PCI.index("fn record_device")]
        self.assertNotIn("write_config", scanner)
        self.assertIn("fn write_config(", PCI)
        self.assertIn("pub fn enable_io_decode", PCI)
        self.assertIn("pub fn enable_bus_mastering", PCI)
        self.assertIn("does not enable bus mastering", PCI)

    def test_boot_path_runs_and_checks_pci_discovery(self):
        self.assertIn("drivers::pci::init()", MAIN)
        self.assertIn('"PCI capabilities ({} conventional entries; malformed lists: 0)"', MAIN)
        self.assertIn("device.bar(bar_index).is_some()", MAIN)
        self.assertIn("device.class_code == 0x03", MAIN)
        self.assertIn("GOP console only", MAIN)
        self.assertIn('require "[OK   ] PCI inventory ("', BOOT)
        self.assertIn('require "[OK   ] PCI capabilities ("', BOOT)
        self.assertIn('require "[OK   ] PCI BAR decode ("', BOOT)


if __name__ == "__main__":
    unittest.main(verbosity=2)
