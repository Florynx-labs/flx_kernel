"""Source contracts for x2APIC capability checks and PIC fallback."""

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
APIC = (ROOT / "kernel/src/drivers/local_apic.rs").read_text(encoding="utf-8")
CONTEXT = (ROOT / "kernel/src/arch/x86_64/context.rs").read_text(encoding="utf-8")
MAIN = (ROOT / "kernel/src/main.rs").read_text(encoding="utf-8")
BOOT = (ROOT / "tools/ci/check_boot.sh").read_text(encoding="utf-8")


class LocalApicContractTests(unittest.TestCase):
    def test_x2apic_is_capability_checked_and_self_ipi_uses_free_vector(self):
        self.assertIn("features.ecx & (1 << 21)", APIC)
        self.assertIn("const SELF_IPI_VECTOR: u8 = 0xf2", APIC)
        self.assertIn("pub const TASK_EXIT_VECTOR: u8 = 0xF1", CONTEXT)
        self.assertIn("IA32_X2APIC_EOI", APIC)
        self.assertIn("calibrate_and_test_timer", APIC)
        self.assertIn("PIT_CALIBRATION_TICKS", APIC)
        self.assertIn("TIMER_PERIODIC", APIC)

    def test_pic_fallback_is_retained_and_ci_exercises_x2apic(self):
        self.assertIn("retaining PIC", MAIN)
        self.assertIn('QEMU_CPU="qemu64,+x2apic"', BOOT)
        self.assertIn('QEMU_CPU="qemu64"', BOOT)
        self.assertIn('require "[OK   ] Local APIC self-IPI dispatch and EOI validated"', BOOT)
        self.assertIn('require "[OK   ] Local APIC timer (calibrated "', BOOT)
        self.assertIn('PROFILE="${2:-x2apic}"', BOOT)
        self.assertIn("qemu64", BOOT)


if __name__ == "__main__":
    unittest.main(verbosity=2)
