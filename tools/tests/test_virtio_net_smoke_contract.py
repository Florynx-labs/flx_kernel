"""Source contracts for the QEMU VirtIO network RX smoke fixture."""

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
RUNNER = (ROOT / "tools/runner/src/main.rs").read_text(encoding="utf-8")
KERNEL = (ROOT / "kernel/src/main.rs").read_text(encoding="utf-8")
DRIVER = (ROOT / "kernel/src/drivers/virtio_net.rs").read_text(encoding="utf-8")
BOOT = (ROOT / "tools/ci/check_boot.sh").read_text(encoding="utf-8")


class VirtioNetSmokeContractTests(unittest.TestCase):
    def test_qemu_serves_a_deterministic_read_only_tftp_fixture(self):
        self.assertIn('"user,id=flxnet,net=10.0.2.0/24,host=10.0.2.2,tftp={}"', RUNNER)
        self.assertIn('"user,id=flxnet2,net=10.0.3.0/24,host=10.0.3.2,tftp={}"', RUNNER)
        self.assertIn('"virtio-net-pci,netdev=flxnet2,disable-modern=on,mac=52:54:00:12:34:57"', RUNNER)
        self.assertIn('tftp_root.join("flx-probe.bin")', RUNNER)
        self.assertIn('b"flx-qemu-rx-probe-v1"', RUNNER)

    def test_kernel_requests_and_verifies_the_udp_response(self):
        self.assertIn('b"\\x00\\x01flx-probe.bin\\x00octet\\x00"', KERNEL)
        self.assertIn('b"\\x00\\x03\\x00\\x01flx-qemu-rx-probe-v1"', KERNEL)
        self.assertIn('"VirtIO net (IPv4 UDP request/reply validated)"', KERNEL)
        self.assertIn('"VirtIO net instances (2 isolated IPv4/UDP stacks validated)"', KERNEL)
        self.assertIn("pub fn init_all(physical_memory_offset: u64)", DRIVER)
        self.assertIn("pub fn transmit_from(id: VirtioNetId", DRIVER)

    def test_ci_requires_the_guest_rx_success_marker(self):
        self.assertIn('require "[OK   ] VirtIO net (IPv4 UDP request/reply validated)"', BOOT)
        self.assertIn('require "[OK   ] VirtIO net instances (2 isolated IPv4/UDP stacks validated)"', BOOT)

    def test_network_tx_enqueues_without_a_completion_spin_loop(self):
        self.assertIn("Enqueues one Ethernet frame without waiting", DRIVER)
        self.assertIn("reap_transmit_completions", DRIVER)
        self.assertIn("QueueFull", DRIVER)
        self.assertNotIn("spin_loop", DRIVER)
        self.assertLess(KERNEL.index("if rx_verified {"), KERNEL.index("TX 2 frames completed"))


if __name__ == "__main__":
    unittest.main(verbosity=2)
