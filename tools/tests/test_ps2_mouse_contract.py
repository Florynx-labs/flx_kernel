"""Contracts for the bounded PS/2 mouse IRQ and packet path."""

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
DRIVER = (ROOT / "kernel/src/drivers/ps2_mouse.rs").read_text(encoding="utf-8")
MAIN = (ROOT / "kernel/src/main.rs").read_text(encoding="utf-8")
BOOT = (ROOT / "tools/ci/check_boot.sh").read_text(encoding="utf-8")


class Ps2MouseContractTests(unittest.TestCase):
    def test_irq_is_registered_and_controller_polls_are_bounded(self):
        self.assertIn("register_handler(IRQ_VECTOR, on_mouse)", DRIVER)
        self.assertIn("pic::unmask(12)", DRIVER)
        self.assertIn("const CONTROLLER_POLL_LIMIT: usize = 100_000", DRIVER)
        self.assertIn("const EVENT_CAPACITY: usize = 64", DRIVER)

    def test_packet_queue_and_failure_are_visible_in_boot_validation(self):
        self.assertIn("delta_y: -raw_y", DRIVER)
        self.assertIn("self.dropped = self.dropped.saturating_add(1)", DRIVER)
        self.assertIn("drivers::ps2_mouse::init()", MAIN)
        self.assertIn('require "[OK   ] PS/2 mouse (IRQ12, bounded packet queue ready)"', BOOT)


if __name__ == "__main__":
    unittest.main(verbosity=2)
