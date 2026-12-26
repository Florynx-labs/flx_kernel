#!/usr/bin/env bash
# Boots FLX Kernel headless under QEMU/OVMF and validates the serial log.
# Usage: tools/ci/check_boot.sh [timeout_seconds] [x2apic|pic-fallback]
set -uo pipefail

TIMEOUT="${1:-90}"
PROFILE="${2:-x2apic}"
if [ "${PROFILE}" = "pic-fallback" ]; then
  QEMU_CPU="qemu64"
  LOG_SUFFIX="-fallback"
else
  QEMU_CPU="qemu64,+x2apic"
  LOG_SUFFIX=""
fi
LOG_RAW="boot-serial${LOG_SUFFIX}.raw.log"
LOG="boot-serial${LOG_SUFFIX}.log"

# The runner builds the kernel, creates the UEFI image and launches QEMU (serial on stdout).
# -no-reboot: a triple fault makes QEMU exit instead of looping forever.
timeout --signal=TERM --kill-after=5s "${TIMEOUT}" cargo run --package flx-runner -- -cpu "${QEMU_CPU}" -display none -no-reboot > "${LOG_RAW}" 2>&1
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
require "[OK   ] ACPI MADT ("
require "[OK   ] IO-APIC MMIO probe ("
require "[OK   ] PCI inventory ("
require "[OK   ] PCI capabilities ("
require "[OK   ] VirtIO modern PCI regions ("
require "[OK   ] PCI BAR decode ("
require "[OK   ] PCI display inventory ("
if [ "${PROFILE}" = "pic-fallback" ]; then
  require "[WARN ] Local APIC x2APIC unavailable: Unsupported; retaining PIC"
else
  require "[OK   ] Local APIC (x2APIC MSR interface enabled; legacy IRQs use PIC fallback until routed)"
  require "[OK   ] Local APIC self-IPI dispatch and EOI validated"
  require "[OK   ] Local APIC timer (calibrated "
  require "[OK   ] PIT IRQ routed via IO-APIC (GSI "
  require "[OK   ] PS/2 keyboard IRQ routed via IO-APIC (GSI "
  require "[OK   ] PS/2 mouse IRQ routed via IO-APIC (GSI "
fi
require "[OK   ] VirtIO RNG (legacy PCI, 64-byte probe + 16-byte read)"
require "[OK   ] VirtIO net (legacy PCI, TX 2 frames completed, MAC "
require "[OK   ] ARP (peer resolved: "
require "[OK   ] VirtIO net (IPv4 UDP request/reply validated)"
require "[OK   ] VirtIO net instances (2 isolated IPv4/UDP stacks validated)"
require "[OK   ] VirtIO block (read-only MBR window verified / 10240 sectors)"
require "[OK   ] FAT16 read-only (HELLO.TXT, 700 bytes across two clusters)"
require "[OK   ] Timer IRQ"
require "[OK   ] Keyboard IRQ"
require "[OK   ] PS/2 mouse (IRQ12, bounded packet queue ready)"
require "[OK   ] Paging (active CR3"
require "[OK   ] PIT scheduler armed (boot + two kernel workers with guarded stacks)"
require "[TASK] worker-1 FPU state survived preemption"
require "[TASK] worker-2 FPU state survived preemption"
require "[OK   ] Exited task reaped after context switch"
require "[OK   ] Reaped context slot reused for a new task"
require "[TASK] replacement worker started in a reaped context slot"
require "[PERF] PIT task-switch dispatch:"
require "[OK   ] Timer preemption round trip and FPU state passed"
require "[PERF] boot-to-idle: "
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
