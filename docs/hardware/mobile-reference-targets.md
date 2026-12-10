# FLX mobile reference phones

The mobile port starts with two real, documented AArch64 targets. These are hardware targets,
not QEMU machine models; QEMU's `virt` board remains useful for architecture-level tests but does
not reproduce either phone's SoC or peripherals.

## Reference devices

| Generation | Reference | Platform | Boot and development notes |
|---|---|---|---|
| Earlier | PINE64 PinePhone (Allwinner A64, Cortex-A53) | Allwinner A64, sunxi platform | PINE64 documents microSD-first boot, board revisions, schematics and A64 datasheets. Use a separate microSD card for experiments. |
| Later | PINE64 PinePhone Pro (Rockchip RK3399S, 2× Cortex-A72 + 4× Cortex-A53) | Rockchip RK3399S | Boot order depends on hardware revision and installed SPI/eMMC bootloader; current documentation describes temporary microSD boot. The model was discontinued in 2025, so use an existing or refurbished unit if available. |

## Brand coverage candidates

These Android models broaden the hardware research set; **they are not boot-tested FLX targets**.
Retail names are not stable driver identifiers: record the exact model number, board revision,
SoC, firmware and bootloader-unlock state before accepting a device. Start with one variant per
SoC family, then add the second only when its Device Tree and board wiring differ.

| Brand | Older research candidate | Newer research candidate | Main platform family / caveat |
|---|---|---|---|
| TECNO | CAMON 30 (Helio G99 Ultimate) | CAMON 30 Premier 5G (Dimensity 8200 Ultimate) | MediaTek; boot-chain access, vendor DTB and required firmware must be confirmed per SKU. |
| Samsung | Galaxy S10e international Exynos variant (Exynos 9820) | Galaxy S21 FE (exact regional SoC and unlockability to be verified) | Exynos and Qualcomm variants need separate board profiles; unlock availability varies by region/model. |
| OPPO | Find X3 Pro (Snapdragon 888) | Find X5 Pro (regional SoC must be recorded) | Qualcomm/MediaTek and OPPO boot policy vary by model and market; no generic brand driver. |
| Xiaomi / Redmi | Redmi Note 8 (Snapdragon 665) | Redmi Note 13 Pro 5G (exact regional SoC must be recorded) | Qualcomm/MediaTek variants and unlock process differ; use exact product code and vendor DT. |
| itel | itel RS4 (Helio G99) | itel RS4 (current SoC reference until a distinct newer open target is selected) | Transsion/MediaTek family; account, regional unlock and firmware prerequisites need device-level confirmation. |
| Apple iPhone | Research only | Research only | Excluded from the supported target matrix: iPhone boot chain verifies Apple-signed components from immutable Boot ROM, so there is no documented user boot path for FLX. |

The initial physical validation order stays PinePhone A64, then PinePhone Pro if an existing unit is
available. For Android, pick one unlocked, documented model per SoC family only after confirming a
recoverable vendor boot path. The list above is a research queue, not a promise of compatibility.

Official model references: [TECNO CAMON 30](https://www.tecno-mobile.com/phones/tech-specs/techspecs/camon-30/),
[TECNO CAMON 30 Premier](https://www.tecno-mobile.com/phones/tech-specs/techspecs/camon-30-premier-5g/),
[Samsung Galaxy S10 variants](https://www.samsung.com/sg/support/mobile-devices/key-differences-between-the-galaxy-s10-phones/),
[OPPO Find X3 Pro](https://www.oppo.com/en/smartphones/series-find-x/find-x3-pro/specs/),
[Xiaomi Redmi Note 8](https://www.mi.com/in/redmi-note-8/specs/),
[itel RS4](https://www.itel-life.com/products/phone/s-series/rs4/spec),
[Apple iPhone secure boot](https://support.apple.com/en-afri/guide/security/secb3000f149/web).

References: [PinePhone specifications and documentation](https://pine64.org/documentation/PinePhone/),
[PinePhone Pro specifications and documentation](https://pine64.org/documentation/PinePhone_Pro/),
[PinePhone Pro boot/SD instructions](https://pine64.org/documentation/PinePhone_Pro/Software/Boot_order/),
[PINE64 discontinuation notice](https://pine64.org/2025/08/14/august_2025_short_update/).

## Bring-up order

1. **Boot contract:** consume the bootloader handoff and validate the device tree before touching
   hardware. FLX now has a bounded, allocation-free FDT validator and can retrieve a raw property
   from the first node with a requested `compatible` string. It does not yet decode address-cell
   ranges or feed a production AArch64 kernel entry.
2. **Unified driver matching:** the new allocation-free catalog now matches PCI vendor/device/class
   IDs and Device Tree `compatible` strings through one registration format. Resource acquisition,
   interrupt setup, MMIO mapping and DMA isolation remain bus/platform-specific and are not implied
   by a match.
3. **Common ARM64 core:** establish an exception-safe EL1 entry, stacks, early serial, GICv2,
   Generic Timer, interrupt masking, MMU/page tables, cache attributes and the AArch64 memory map.
4. **Board services:** parse CPU, RAM, UART, interrupt-controller and timer nodes; then add the
   required clock/reset, pinctrl, regulator and PMIC paths for each board.
5. **Usable phone shell:** boot from microSD, initialize display and touch, then storage, USB,
   Wi-Fi/Bluetooth, audio, battery/charging, thermal sensors and suspend/resume.
6. **Telephony and accelerators:** add the modem transport and its control/data protocols,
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
