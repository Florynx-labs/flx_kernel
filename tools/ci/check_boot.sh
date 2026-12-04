#!/usr/bin/env bash
# Boots FLX Kernel headless under QEMU/OVMF and validates the serial log.
# Usage: tools/ci/check_boot.sh [timeout_seconds]
set -uo pipefail

TIMEOUT="${1:-90}"
LOG_RAW="boot-serial.raw.log"
LOG="boot-serial.log"

# The runner builds the kernel, creates the UEFI image and launches QEMU (serial on stdout).
# -no-reboot: a triple fault makes QEMU exit instead of looping forever.
timeout --signal=TERM --kill-after=5s "${TIMEOUT}" cargo run --package flx-runner -- -display none -no-reboot > "${LOG_RAW}" 2>&1
status=$?

# Strip ANSI color codes and carriage returns for stable matching.
sed -e 's/\x1b\[[0-9;]*m//g' -e 's/\r//g' "${LOG_RAW}" > "${LOG}"

echo "================ serial log ================"
cat "${LOG}"
echo "============================================"

# `timeout` kills QEMU after the idle loop is reached: 124 is the expected exit status.
if [ "${status}" -ne 124 ]; then
  python3 tools/ci/annotate.py "${LOG}" "boot test: runner exited early (status ${status})" 7000
  exit 1
fi

fail=0
require() {
  if ! grep -qF -- "$1" "${LOG}"; then
    echo "::error::missing expected boot line: $1"
    fail=1
  fi
}
forbid() {
  if grep -qF -- "$1" "${LOG}"; then
    echo "::error::unexpected boot line: $1"
    fail=1
  fi
}

require "[OK   ] Boot"
require "[OK   ] Memory map"
require "[OK   ] Architecture CPU tables / exception vectors"
require "[OK   ] Frame allocator ("
require "[OK   ] Frame allocator self-test"
require "[OK   ] Heap growth ("
require "[OK   ] Heap growth self-test ("
require "[OK   ] Timer IRQ"
require "[OK   ] Keyboard IRQ"
require "[OK   ] Paging (active CR3"
require "[OK   ] PIT scheduler armed (boot + two kernel workers with guarded stacks)"
require "[TASK] worker-1 FPU state survived preemption"
require "[TASK] worker-2 FPU state survived preemption"
require "[OK   ] Exited task reaped after context switch"
require "[OK   ] Reaped context slot reused for a new task"
require "[TASK] replacement worker started in a reaped context slot"
require "[PERF] PIT task-switch dispatch:"
require "[OK   ] Timer preemption round trip and FPU state passed"
require "[OK] Kernel initialized."

forbid "FLX KERNEL PANIC"
forbid "[ERROR]"
forbid "FAILED"

if [ "${fail}" -ne 0 ]; then
  python3 tools/ci/annotate.py "${LOG}" "boot validation failed" 7000
  exit 1
fi
python3 tools/ci/annotate.py "${LOG}" "boot log (validation PASSED)" 7000 notice
echo "FLX Kernel boot validation: PASSED"
