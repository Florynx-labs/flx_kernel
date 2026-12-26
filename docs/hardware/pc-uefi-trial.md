# Trying FLX Kernel on an x86_64 PC

This procedure boots the prototype from removable USB media. It does not install FLX on the internal drive. The trial target is an x86_64 PC with 64-bit UEFI firmware. Secure Boot is not supported because the image is unsigned.

## Build the image

From the repository root, with Rust and the `x86_64-unknown-none` target installed:

```powershell
$env:RUSTC_BOOTSTRAP = '1'
cargo run --package flx-runner --release -- --no-run
```

The output is `target/flx-kernel-uefi-release.img`, a raw UEFI image. The runner does not modify physical disks. Verify that the image came from your local build before writing it to removable media.

## Prepare a test USB drive

Use a test USB drive whose contents may be erased. Write the `.img` file in raw-image mode with a disk-imaging tool. Confirm that the selected destination is the USB drive, not an internal disk. Shut the PC down, connect the drive, and choose its UEFI boot entry from the one-time boot menu. Do not change the permanent boot order.

Disable Secure Boot for this session if the firmware blocks the image, then re-enable it after the trial. FLX is experimental; do not run it on a machine hosting a critical workload.

## Expected result and limitations

The display uses the framebuffer provided by UEFI/GOP and a software console. No 3D acceleration or direct Intel, AMD, or NVIDIA driver is included. VirtIO devices present in QEMU will not be present on a physical PC. A display and UEFI GOP support are required to see the console. COM1 serial output at 115200 8N1 can provide a log if the machine exposes an accessible serial port.

Firmware and x86 hardware vary. For a first trial, record the CPU model, firmware version, graphics card, UEFI mode, and final screen lines or serial log. A hang, black screen, or reboot means that configuration is not validated; it does not establish general PC support.

## Current hardware scope

- x86_64 UEFI boot, frame allocation, interrupts, and VirtIO drivers are validated under QEMU/OVMF; physical hardware is not certified.
- The UEFI framebuffer is a generic display interface passed by firmware. FLX draws text in software and does not reprogram video modes.
- Direct graphics support starts with VirtIO-GPU 2D under QEMU. Intel, AMD, and NVIDIA drivers need selected GPU generations, display-mode handling, DMA, and interrupt support; they are not available.
- NVMe/AHCI, USB host controllers, Wi-Fi, audio, MSI/MSI-X, IOMMU, and SMP are not usable PC drivers yet.

## Parallel architecture work

- **AArch64:** the separate UEFI image tests EL1, GICv3, Generic Timer, and hardware ASID allocation/release, but does not boot the full kernel. The production AArch64 page-table backend is not yet connected to a full-kernel entry or firmware memory handoff.
- **RISC-V 64:** S-mode/SBI primitives and a separate OpenSBI smoke are available. A production boot still needs a neutral handoff, Sv39, trap dispatch, and PLIC.

These targets remain experimental. Do not try them on physical hardware until a full kernel boot and a board-specific support matrix are available.
