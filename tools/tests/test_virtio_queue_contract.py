"""Contracts ensuring all legacy VirtIO drivers share split-ring validation."""

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
QUEUE = (ROOT / "kernel/src/drivers/virtio_queue.rs").read_text(encoding="utf-8")
DRIVERS = {
    name: (ROOT / f"kernel/src/drivers/{name}.rs").read_text(encoding="utf-8")
    for name in ("virtio_rng", "virtio_block", "virtio_net")
}


class VirtioQueueContractTests(unittest.TestCase):
    def test_shared_helper_checks_wrapping_distance_against_capacity(self):
        self.assertIn("observed.wrapping_sub(consumed)", QUEUE)
        self.assertIn("pending <= queue_size", QUEUE)
        self.assertIn("queue_size == 0", QUEUE)

    def test_all_virtio_drivers_reject_invalid_completion_distance(self):
        for name, source in DRIVERS.items():
            with self.subTest(driver=name):
                self.assertIn("use crate::drivers::virtio_queue::used_delta;", source)
                self.assertIn("used_delta(observed, device.", source)

    def test_network_errors_reset_before_bus_mastering_is_revoked(self):
        source = DRIVERS["virtio_net"]
        shutdown = source.split("fn fail_locked", 1)[1].split("\n}", 1)[0]
        self.assertLess(shutdown.index("DEVICE_STATUS, 0"), shutdown.index("disable_bus_mastering"))
        self.assertIn("rx_device_owned_mask", source)


if __name__ == "__main__":
    unittest.main(verbosity=2)
