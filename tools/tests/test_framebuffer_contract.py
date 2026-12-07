"""Source contracts for safe writes to firmware-provided framebuffer modes."""

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
WRITER = (ROOT / "kernel/src/framebuffer/writer.rs").read_text(encoding="utf-8")


class FramebufferContractTests(unittest.TestCase):
    def test_pixel_address_arithmetic_is_checked(self):
        self.assertIn("stride < self.width() || bpp == 0", WRITER)
        self.assertIn("y.checked_mul(stride).and_then(|row| row.checked_add(x))", WRITER)
        self.assertIn("pixel_index.checked_mul(bpp)", WRITER)

    def test_color_formats_check_pixel_width_and_buffer_bounds(self):
        self.assertGreaterEqual(WRITER.count("bpp < 3"), 3)
        self.assertGreaterEqual(WRITER.count(".checked_add(3)"), 3)
        self.assertIn("if byte_offset >= self.buffer.len()", WRITER)

    def test_scroll_size_arithmetic_is_checked(self):
        self.assertIn("stride.checked_mul(bpp)", WRITER)
        self.assertIn("height.checked_mul(row_bytes)", WRITER)


if __name__ == "__main__":
    unittest.main(verbosity=2)
