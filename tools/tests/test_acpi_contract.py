"""Source contracts for bounded, read-only ACPI MADT discovery."""

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
ACPI = (ROOT / "kernel/src/arch/x86_64/acpi.rs").read_text(encoding="utf-8")
MAIN = (ROOT / "kernel/src/main.rs").read_text(encoding="utf-8")
BOOT = (ROOT / "tools/ci/check_boot.sh").read_text(encoding="utf-8")


class AcpiContractTests(unittest.TestCase):
    def test_parser_checks_checksums_and_bounded_table_lengths(self):
        self.assertIn("checksum_ok(&rsdp[..RSDP_V1_LEN])", ACPI)
        self.assertIn("checksum_ok(&full)", ACPI)
        self.assertIn("checksum_ok(&bytes[..length])", ACPI)
        self.assertIn("try_reserve_exact(length)", ACPI)
        self.assertIn("try_reserve_exact(MAX_TABLE_LEN)", ACPI)
        self.assertIn("AcpiError::AllocationFailed", ACPI)
        self.assertIn("MAX_TABLE_LEN: usize = 4096", ACPI)
        self.assertIn("length < 2 || length > bytes.len() - cursor", ACPI)

    def test_madt_rejects_inconsistent_lengths_and_reserved_irq_flags(self):
        self.assertIn("le_u32(&bytes[4..8]) as usize != bytes.len()", ACPI)
        self.assertIn("2 if length == 10 && entry[2] == 0", ACPI)
        self.assertIn("flags & !0b1111 != 0 || polarity == 0b10 || trigger == 0b10", ACPI)
        self.assertIn("fn rejects_inconsistent_lengths_and_reserved_irq_flags()", ACPI)

    def test_madt_is_read_only_and_runtime_boot_requires_discovery(self):
        self.assertIn("pub unsafe fn discover(", ACPI)
        self.assertNotIn("Port::<", ACPI)
        self.assertIn("arch::x86_64::acpi::discover(rsdp, offset)", MAIN)
        self.assertIn('require "[OK   ] ACPI MADT ("', BOOT)


if __name__ == "__main__":
    unittest.main(verbosity=2)
