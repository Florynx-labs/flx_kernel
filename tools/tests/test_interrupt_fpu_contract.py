"""Regression contracts for nested NMI handling during x86_64 context switches."""

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
INTERRUPTS = (ROOT / "kernel/src/arch/x86_64/interrupts.rs").read_text(encoding="utf-8")
CONTEXT = (ROOT / "kernel/src/arch/x86_64/context.rs").read_text(encoding="utf-8")


class InterruptFpuContractTests(unittest.TestCase):
    def test_nmi_restore_uses_its_private_area(self):
        self.assertIn("cmp qword ptr [rsp + 120], 2", INTERRUPTS)
        self.assertIn("lea rcx, [rip + {nmi_fpu_scratch}]", INTERRUPTS)
        self.assertIn("mov rcx, qword ptr [rip + {irq_fpu_restore}]", INTERRUPTS)

    def test_nmi_does_not_overwrite_the_outer_irq_restore_target(self):
        selector = CONTEXT[
            CONTEXT.index("pub(super) fn select_fpu_scratch"):CONTEXT.index("fn context_map_index")
        ]
        self.assertIn("if vector != 2", selector)
        self.assertIn("IRQ_FPU_RESTORE.store", selector)
        self.assertNotIn("NMI_FPU_SCRATCH", selector)


if __name__ == "__main__":
    unittest.main(verbosity=2)
