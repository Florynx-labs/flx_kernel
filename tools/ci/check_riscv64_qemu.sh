#!/usr/bin/env bash
# Boots the standalone RISC-V S-mode smoke image under QEMU virt/OpenSBI.
set -uo pipefail

TIMEOUT="${1:-30}"
QEMU_BIN="${QEMU_RISCV64:-qemu-system-riscv64}"
LOG="${RISCV64_QEMU_LOG:-riscv64-qemu-serial.log}"

if ! command -v "$QEMU_BIN" >/dev/null 2>&1; then
  echo "::error::RISC-V QEMU binary not found: $QEMU_BIN"
  exit 1
fi

RUSTC_BOOTSTRAP=1 cargo build --package flx-riscv64-smoke \
  --bin flx-riscv64-qemu-smoke \
  --target riscv64gc-unknown-none-elf --release --color never || exit $?

set +e
timeout --signal=TERM --kill-after=5s "$TIMEOUT" "$QEMU_BIN" \
  -machine virt -m 512M -nographic -no-reboot -bios default \
  -kernel target/riscv64gc-unknown-none-elf/release/flx-riscv64-qemu-smoke \
  -serial stdio -monitor none >"$LOG" 2>&1
status=$?
set -e

cat "$LOG"
if [[ "$status" -ne 124 ]]; then
  echo "::error::RISC-V QEMU should remain in its smoke idle loop until timeout (status $status)"
  exit 1
fi
for marker in \
  "FLX RISCV64 QEMU SMOKE: S-MODE ENTRY PASS" \
  "FLX RISCV64 DTB MEMORY: PASS" \
  "FLX RISCV64 SBI TIME: PASS" \
  "FLX RISCV64 QEMU SMOKE: PASS"; do
  if [[ "$(grep -cF "$marker" "$LOG")" -ne 1 ]]; then
    echo "::error::Expected exactly one runtime marker: $marker"
    exit 1
  fi
done
if grep -qF "FLX RISCV64 QEMU SMOKE: FAIL" "$LOG" \
  || grep -qF "FLX RISCV64 QEMU SMOKE: PANIC" "$LOG" \
  || grep -qF "FLX RISCV64 DTB MEMORY: FAIL" "$LOG" \
  || grep -qF "FLX RISCV64 SBI TIME: FAIL" "$LOG"; then
  echo "::error::RISC-V runtime smoke reported failure"
  exit 1
fi

echo "FLX RISC-V QEMU S-mode/SBI smoke validation: PASSED"
