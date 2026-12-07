"""Source contracts for safe, read-only IO-APIC MMIO probing."""

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
IOAPIC = (ROOT / "kernel/src/drivers/io_apic.rs").read_text(encoding="utf-8")
PAGING = (ROOT / "kernel/src/mm/paging.rs").read_text(encoding="utf-8")
MAIN = (ROOT / "kernel/src/main.rs").read_text(encoding="utf-8")
BOOT = (ROOT / "tools/ci/check_boot.sh").read_text(encoding="utf-8")


class IoApicContractTests(unittest.TestCase):
    def test_device_pages_are_uncached_and_probe_is_bounded(self):
        self.assertIn("WRITE_THROUGH | CACHE_DISABLE", PAGING)
        self.assertIn("map_4k_device(virtual_address", IOAPIC)
        self.assertIn("MAX_REDIRECTION_ENTRIES: u32 = 120", IOAPIC)
        self.assertIn("OverlappingGsiRanges", IOAPIC)

    def test_probe_only_reads_id_and_version_and_ci_requires_success(self):
        self.assertIn("read_register(virtual_address, IOAPICID)", IOAPIC)
        self.assertIn("read_register(virtual_address, IOAPICVER)", IOAPIC)
        self.assertIn("drivers::io_apic::probe(topology, offset)", MAIN)
        self.assertIn("route_legacy_irq(", MAIN)
        self.assertIn("drivers::io_apic::unmask_gsi(inventory, gsi)", MAIN)
        self.assertIn("drivers::pic::mask(0)", MAIN)
        self.assertIn('require "[OK   ] PIT IRQ routed via IO-APIC (GSI "', BOOT)
        self.assertIn('require "[OK   ] PS/2 keyboard IRQ routed via IO-APIC (GSI "', BOOT)
        self.assertIn('require "[OK   ] PS/2 mouse IRQ routed via IO-APIC (GSI "', BOOT)
        self.assertIn('require "[OK   ] IO-APIC MMIO probe ("', BOOT)
        self.assertIn("drivers::keyboard::register_ioapic_handler()", MAIN)
        self.assertIn("drivers::ps2_mouse::register_ioapic_handler()", MAIN)
        self.assertIn("PS2_KEYBOARD_VECTOR", IOAPIC)
        self.assertIn("PS2_MOUSE_VECTOR", IOAPIC)
        self.assertIn("local_apic::end_of_interrupt()", (ROOT / "kernel/src/drivers/keyboard.rs").read_text(encoding="utf-8"))
        self.assertIn("local_apic::end_of_interrupt()", (ROOT / "kernel/src/drivers/ps2_mouse.rs").read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main(verbosity=2)
