"""Source contracts for the read-only legacy VirtIO block driver."""

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
DRIVER = (ROOT / "kernel/src/drivers/virtio_block.rs").read_text(encoding="utf-8")
MAIN = (ROOT / "kernel/src/main.rs").read_text(encoding="utf-8")
RUNNER = (ROOT / "tools/runner/src/main.rs").read_text(encoding="utf-8")
BOOT = (ROOT / "tools/ci/check_boot.sh").read_text(encoding="utf-8")
REGISTRY = (ROOT / "kernel/src/drivers/registry.rs").read_text(encoding="utf-8")


class VirtioBlockContractTests(unittest.TestCase):
    def test_driver_binds_legacy_block_and_only_exposes_sector_reads(self):
        self.assertIn("device_id: 0x1001,", REGISTRY)
        self.assertIn("DriverId::VirtioBlockLegacy", REGISTRY)
        self.assertIn("pub fn init_all(physical_memory_offset: u64)", DRIVER)
        self.assertIn("static mut DMA_ARENAS: [DmaArena; MAX_INSTANCES]", DRIVER)
        self.assertIn("pub fn read_sectors_from(", DRIVER)
        self.assertIn("pub fn read_sector(sector: u64", DRIVER)
        self.assertIn("pub fn read_sectors(first_sector: u64", DRIVER)
        self.assertIn("const MAX_TRANSFER_BYTES: usize = 8 * SECTOR_SIZE;", DRIVER)
        self.assertIn("InvalidTransferLength", DRIVER)
        self.assertNotIn("pub fn write_sector", DRIVER)
        self.assertIn("if end_sector > device.sectors", DRIVER)
        self.assertIn("REQUEST_READ: u32 = 0", DRIVER)

    def test_three_descriptor_dma_chain_is_bounded_before_bus_master(self):
        self.assertIn("const DMA_ARENA_SIZE: usize = 16 * 1024;", DRIVER)
        self.assertIn("if actual != expected", DRIVER)
        self.assertIn("if arena_end > u32::MAX as u64", DRIVER)
        self.assertIn("flags: 1, // VIRTQ_DESC_F_NEXT", DRIVER)
        self.assertIn("flags: 1 | 2", DRIVER)
        self.assertIn("response_len != (output.len() + 1) as u32", DRIVER)
        self.assertLess(
            DRIVER.index("if arena_end > u32::MAX as u64"),
            DRIVER.index("pci_device.enable_bus_mastering();"),
        )

    def test_qemu_uses_read_only_deterministic_fixture_and_checks_data(self):
        self.assertIn("flx-virtio-test-disk.img", RUNNER)
        self.assertIn("flx-virtio-test-disk-secondary.img", RUNNER)
        self.assertIn("virtio-blk-pci,drive=flxblk2,disable-modern=on", RUNNER)
        self.assertIn("readonly=on", RUNNER)
        self.assertIn("FLX FAT16 says hello from QEMU.", RUNNER)
        self.assertIn("read_sectors(0, &mut first)", MAIN)
        self.assertIn("read_sectors(8, &mut second)", MAIN)
        self.assertIn("read_sectors_from(", MAIN)
        self.assertIn('"VirtIO block instances ({} isolated DMA queues)"', MAIN)
        self.assertIn("VirtIO block (read-only MBR window verified / {} sectors)", MAIN)
        self.assertIn('require "[OK   ] VirtIO block (read-only MBR window verified / 10240 sectors)"', BOOT)


if __name__ == "__main__":
    unittest.main(verbosity=2)
