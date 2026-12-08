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

### Porting rules

1. Preserve the upstream MIT copyright and permission notice when copying or materially adapting source.
2. Record the exact upstream commit and source path for every imported file.
3. Do not copy desktop, userspace, bootloader, or unrelated code into the kernel merely because it exists upstream.
4. Audit privileged instructions, MMIO mappings, interrupt paths, memory ordering, and unsafe contracts against FLX Kernel's boot protocol and HAL.
5. Upstream cryptographic code is not approved for production use without an independent security audit.
