"""Source contracts for the first DMA-backed PCI driver."""

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
DRIVER = (ROOT / "kernel/src/drivers/virtio_rng.rs").read_text(encoding="utf-8")
MAIN = (ROOT / "kernel/src/main.rs").read_text(encoding="utf-8")
RUNNER = (ROOT / "tools/runner/src/main.rs").read_text(encoding="utf-8")
BOOT = (ROOT / "tools/ci/check_boot.sh").read_text(encoding="utf-8")


class VirtioRngContractTests(unittest.TestCase):
    def test_dma_mapping_is_checked_before_bus_master_is_enabled(self):
        self.assertIn("const DMA_ARENA_SIZE: usize = 16 * 1024;", DRIVER)
        self.assertIn("if actual != expected", DRIVER)
        self.assertIn("if arena_end > u32::MAX as u64", DRIVER)
        self.assertLess(
            DRIVER.index("if arena_end > u32::MAX as u64"),
            DRIVER.index("pci_device.enable_bus_mastering();"),
        )
        self.assertIn("pub fn enable_io_decode", (ROOT / "kernel/src/drivers/pci.rs").read_text())

    def test_split_queue_is_bounded_and_polling_does_not_use_interrupts(self):
        self.assertIn("const QUEUE_SIZE_LIMIT: usize = 256;", DRIVER)
        self.assertIn("const POLL_LIMIT: usize = 10_000_000;", DRIVER)
        self.assertIn("flags: 1, // VIRTQ_AVAIL_F_NO_INTERRUPT", DRIVER)
        self.assertIn("device.used_index % device.queue_size", DRIVER)
        self.assertIn("length > output.len()", DRIVER)
        self.assertIn("offset += received", DRIVER)
        self.assertIn("shutdown(io_base, &pci_device)", DRIVER)
        self.assertIn("shutdown(io_base, &pci_device);\n                *device_state = None;", DRIVER)

    def test_qemu_and_boot_smoke_exercise_two_rng_requests(self):
        self.assertIn('"virtio-rng-pci,disable-modern=on"', RUNNER)
        self.assertIn("drivers::virtio_rng::init_all(offset)", MAIN)
        self.assertIn("VirtioRngId(instance)", MAIN)
        self.assertIn('"VirtIO RNG instances ({} isolated DMA queues)"', MAIN)
        self.assertGreaterEqual(RUNNER.count('"virtio-rng-pci,disable-modern=on"'), 2)
        self.assertIn('require "[OK   ] VirtIO RNG (legacy PCI, 64-byte probe + 16-byte read)"', BOOT)


if __name__ == "__main__":
    unittest.main(verbosity=2)
