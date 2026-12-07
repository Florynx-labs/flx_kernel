# FLX mobile reference phones

The mobile port starts with two real, documented AArch64 targets. These are hardware targets,
not QEMU machine models; QEMU's `virt` board remains useful for architecture-level tests but does
not reproduce either phone's SoC or peripherals.

## Reference devices

| Generation | Reference | Platform | Boot and development notes |
|---|---|---|---|
| Earlier | PINE64 PinePhone (Allwinner A64, Cortex-A53) | Allwinner A64, sunxi platform | PINE64 documents microSD-first boot, board revisions, schematics and A64 datasheets. Use a separate microSD card for experiments. |
| Later | PINE64 PinePhone Pro (Rockchip RK3399S, 2× Cortex-A72 + 4× Cortex-A53) | Rockchip RK3399S | Boot order depends on hardware revision and installed SPI/eMMC bootloader; current documentation describes temporary microSD boot. The model was discontinued in 2025, so use an existing or refurbished unit if available. |

References: [PinePhone specifications and documentation](https://pine64.org/documentation/PinePhone/),
[PinePhone Pro specifications and documentation](https://pine64.org/documentation/PinePhone_Pro/),
[PinePhone Pro boot/SD instructions](https://pine64.org/documentation/PinePhone_Pro/Software/Boot_order/),
[PINE64 discontinuation notice](https://pine64.org/2025/08/14/august_2025_short_update/).

## Bring-up order

1. **Boot contract:** consume the bootloader handoff and validate the device tree before touching
   hardware. FLX now has a bounded, allocation-free FDT validator and can retrieve a raw property
   from the first node with a requested `compatible` string. It does not yet decode address-cell
   ranges or feed a production AArch64 kernel entry.
2. **Common ARM64 core:** establish an exception-safe EL1 entry, stacks, early serial, GICv2,
   Generic Timer, interrupt masking, MMU/page tables, cache attributes and the AArch64 memory map.
3. **Board services:** parse CPU, RAM, UART, interrupt-controller and timer nodes; then add the
   required clock/reset, pinctrl, regulator and PMIC paths for each board.
4. **Usable phone shell:** boot from microSD, initialize display and touch, then storage, USB,
   Wi-Fi/Bluetooth, audio, battery/charging, thermal sensors and suspend/resume.
5. **Telephony and accelerators:** add the modem transport and its control/data protocols,
   cameras, and GPU support only after each exact chip/revision and required firmware are known.

“Kernel complet” on these phones means a repeatable full FLX kernel boot plus validated CPU,
interrupt, memory, storage, display/touch, input, power/thermal and recovery paths. Cellular calls,
camera capture, 3D acceleration and suspend must be separately marked unsupported until their
drivers and hardware tests pass. The phone modem is a separate subsystem; CPU/board boot alone
does not provide telephony.

## QEMU boundary

Run `qemu-system-aarch64 -machine virt` for CPU, generic timer/GIC, handoff and VirtIO work. That
is not a PinePhone or PinePhone Pro emulation. A phone-specific QEMU result would require QEMU to
model the exact SoC, board wiring and peripherals. The current full FLX kernel still boots only
on x86_64; the existing AArch64 UEFI image is a standalone EL1/GIC/timer smoke test.
