# Third-party notices

## vibeOS AArch64 implementation

- Project: Dimitri Fourny, vibeOS — https://github.com/DimitriFourny/vibeOS
- Upstream license: MIT (see upstream LICENSE).
- Audited upstream revision: 95012b38d239eb24bb902412b7308bf8873d0edc.
- Imported/adapted source must retain its upstream copyright and license notice.
- FLX Kernel adaptations are identified in the affected source files.

### Current imported/adapted source

| FLX Kernel path | Upstream path | Status |
|---|---|---|
| kernel/src/arch/aarch64/cpu_ext.rs | kernel/src/arch/aarch64/cpu.rs | Adapted IRQ save/restore, TPIDR_EL1, DIT/PAN probes, cache-line query and barriers. |
| kernel/src/arch/aarch64/mmu.rs | kernel/src/arch/aarch64/mmu.rs | Adapted translation regime controls and ASID/TLB primitives; FLX-owned 4-level TTBR0 page-table tree uses the shared frame allocator; 52-bit LPA2 deliberately rejected. |
| kernel/src/arch/aarch64/context.rs | kernel/src/arch/aarch64/context.rs | Adapted AAPCS64 callee-saved context switch and initial thread trampoline. |
| kernel/src/arch/aarch64/fpu.rs | kernel/src/arch/aarch64/fpu.rs | Adapted FP/SIMD register save/restore with explicit feature/access enablement. |
| kernel/src/arch/aarch64/psci.rs | kernel/src/arch/aarch64/psci.rs | Adapted PSCI version, CPU_ON, system off/reset, and DTB conduit selection. |
| kernel/src/arch/aarch64/gicv2.rs | kernel/src/arch/aarch64/gic/v2.rs | Adapted mapped-base GICv2 distributor and CPU interface operations. |

### Additional FLX-owned work on this branch

- `kernel/src/arch/x86_64/cpu.rs`: FLX-owned CPUID/XCR0 feature enumeration; not copied from vibeOS.

## Porting rules

1. Preserve the upstream MIT copyright and permission notice when copying or materially adapting source.
2. Record the exact upstream commit and source path for every imported file.
3. Do not copy desktop, userspace, bootloader, or unrelated code into the kernel merely because it exists upstream.
4. Audit privileged instructions, MMIO mappings, interrupt paths, memory ordering, and unsafe contracts against FLX Kernel's boot protocol and HAL.
5. Upstream cryptographic code is not approved for production use without an independent security audit.

## Full upstream MIT license text (vibeOS)

MIT License

Copyright (c) 2026 Dimitri Fourny

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
