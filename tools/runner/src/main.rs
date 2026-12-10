//! Host runner tool for FLX Kernel.
//!
//! Handles building the kernel ELF binary, packaging it into a UEFI bootable disk image
//! using the bootloader crate, and launching QEMU with OVMF firmware.

use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() -> Result<()> {
    println!("==================================================");
    println!(" FLX Kernel Runner (Florynx Labs)");
    println!("==================================================");

    // 1. Locate repository root
    let root_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .context("Failed to locate workspace root")?;

    let is_release = std::env::args().any(|arg| arg == "--release");
    let no_qemu = std::env::args().any(|arg| arg == "--no-run");
    let userspace_smoke = std::env::args().any(|arg| arg == "--userspace-smoke");
    let scheduler_linear = std::env::args().any(|arg| arg == "--scheduler-linear");

    // 2. Build kernel ELF with cargo
    println!("[1/4] Building kernel binary for target x86_64-unknown-none...");
    let mut cargo_cmd = Command::new("cargo");
    cargo_cmd
        .arg("build")
        .arg("--package")
        .arg("flx-kernel")
        .arg("--target")
        .arg("x86_64-unknown-none")
        .current_dir(&root_dir);

    if is_release {
        cargo_cmd.arg("--release");
    }
    match (userspace_smoke, scheduler_linear) {
        (true, true) => {
            cargo_cmd
                .arg("--features")
                .arg("userspace-smoke,scheduler-linear");
        }
        (true, false) => {
            cargo_cmd.arg("--features").arg("userspace-smoke");
        }
        (false, true) => {
            cargo_cmd.arg("--features").arg("scheduler-linear");
        }
        (false, false) => {}
    }

    let status = cargo_cmd
        .status()
        .context("Failed to execute cargo build")?;
    if !status.success() {
        bail!("Kernel compilation failed with status: {}", status);
    }

    // 3. Locate compiled kernel ELF
    let profile = if is_release { "release" } else { "debug" };
    let kernel_binary = root_dir
        .join("target")
        .join("x86_64-unknown-none")
        .join(profile)
        .join("flx-kernel");

    if !kernel_binary.exists() {
        bail!("Kernel binary not found at: {}", kernel_binary.display());
    }
    println!("[2/4] Kernel binary compiled: {}", kernel_binary.display());

    // 4. Create UEFI bootable disk image
    let uefi_image = root_dir
        .join("target")
        .join(format!("flx-kernel-uefi-{}.img", profile));

    println!(
        "[3/4] Creating UEFI disk image at: {}",
        uefi_image.display()
    );
    let uefi_boot = bootloader::UefiBoot::new(&kernel_binary);
    uefi_boot
        .create_disk_image(&uefi_image)
        .context("Failed to create UEFI disk image")?;
    println!("[3/4] UEFI disk image successfully created!");

    if no_qemu {
        println!("[INFO] --no-run specified. Done.");
        return Ok(());
    }

    let virtio_test_disk = create_virtio_test_disk(&root_dir, "flx-virtio-test-disk.img")?;
    let virtio_test_disk_secondary =
        create_virtio_test_disk(&root_dir, "flx-virtio-test-disk-secondary.img")?;
    let tftp_root = create_tftp_test_file(&root_dir)?;

    // 5. Locate OVMF firmware (downloaded once and cached under target/ovmf).
    println!("[4/4] Locating OVMF UEFI firmware...");
    let prebuilt = ovmf_prebuilt::Prebuilt::fetch(
        ovmf_prebuilt::Source::LATEST,
        root_dir.join("target").join("ovmf"),
    )
    .context("Failed to fetch OVMF firmware")?;
    let ovmf_code = prebuilt.get_file(ovmf_prebuilt::Arch::X64, ovmf_prebuilt::FileType::Code);
    let ovmf_vars = prebuilt.get_file(ovmf_prebuilt::Arch::X64, ovmf_prebuilt::FileType::Vars);
    println!("      OVMF code: {}", ovmf_code.display());
    println!("      OVMF vars: {}", ovmf_vars.display());

    // 6. Locate QEMU binary
    let qemu_bin = find_qemu()?;
    println!("      Using QEMU: {}", qemu_bin.display());
    // 7. Launch QEMU
    println!("--------------------------------------------------");
    println!(" Launching QEMU with UEFI (OVMF)...");
    println!("--------------------------------------------------");

    let mut qemu_cmd = Command::new(&qemu_bin);
    qemu_cmd
        .arg("-drive")
        .arg(format!(
            "if=pflash,format=raw,readonly=on,file={}",
            ovmf_code.display()
        ))
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,file={}", ovmf_vars.display()))
        .arg("-drive")
        .arg(format!("format=raw,file={}", uefi_image.display()))
        .arg("-serial")
        .arg("stdio")
        // Exercise the first PCI device driver on every standard QEMU run.
        .arg("-device")
        .arg("virtio-rng-pci,disable-modern=on")
        .arg("-device")
        .arg("virtio-rng-pci,disable-modern=on")
        .arg("-netdev")
        .arg(format!(
            "user,id=flxnet,net=10.0.2.0/24,host=10.0.2.2,tftp={}",
            tftp_root.display()
        ))
        .arg("-device")
        .arg("virtio-net-pci,netdev=flxnet,disable-modern=on,mac=52:54:00:12:34:56")
        .arg("-netdev")
        .arg(format!(
            "user,id=flxnet2,net=10.0.3.0/24,host=10.0.3.2,tftp={}",
            tftp_root.display()
        ))
        .arg("-device")
        .arg("virtio-net-pci,netdev=flxnet2,disable-modern=on,mac=52:54:00:12:34:57")
        .arg("-drive")
        .arg(format!(
            "if=none,id=flxblk,format=raw,readonly=on,file={}",
            virtio_test_disk.display()
        ))
        .arg("-device")
        .arg("virtio-blk-pci,drive=flxblk,disable-modern=on")
        .arg("-drive")
        .arg(format!(
            "if=none,id=flxblk2,format=raw,readonly=on,file={}",
            virtio_test_disk_secondary.display()
        ))
        .arg("-device")
        .arg("virtio-blk-pci,drive=flxblk2,disable-modern=on")
        // Keep one modern VirtIO PCI function present for safe capability/region discovery.
        .arg("-device")
        .arg("virtio-gpu-pci")
        .arg("-m")
        .arg("512M");

    // Pass through any extra arguments
    for arg in std::env::args().skip(1) {
        if arg == "--release"
            || arg == "--no-run"
            || arg == "--userspace-smoke"
            || arg == "--scheduler-linear"
        {
            continue;
        }
        qemu_cmd.arg(arg);
    }

    let qemu_status = qemu_cmd.status().context("Failed to execute QEMU")?;
    println!("QEMU exited with status: {}", qemu_status);

    Ok(())
}

fn create_tftp_test_file(root_dir: &Path) -> Result<PathBuf> {
    let tftp_root = root_dir.join("target").join("flx-tftp");
    std::fs::create_dir_all(&tftp_root).with_context(|| {
        format!(
            "Failed to create TFTP fixture directory at {}",
            tftp_root.display()
        )
    })?;
    std::fs::write(tftp_root.join("flx-probe.bin"), b"flx-qemu-rx-probe-v1")
        .context("Failed to write deterministic QEMU TFTP fixture")?;
    Ok(tftp_root)
}

fn create_virtio_test_disk(root_dir: &Path, file_name: &str) -> Result<PathBuf> {
    let path = root_dir.join("target").join(file_name);
    let mut file = File::create(&path).with_context(|| {
        format!(
            "Failed to create VirtIO block test disk at {}",
            path.display()
        )
    })?;
    const PARTITION_START: u64 = 2048;
    const VOLUME_SECTORS: u64 = 8192;
    const TOTAL_SECTORS: u64 = PARTITION_START + VOLUME_SECTORS;
    file.set_len(TOTAL_SECTORS * 512)
        .context("Failed to size VirtIO FAT16 test disk")?;

    let mut mbr = [0u8; 512];
    mbr[446 + 4] = 0x06; // primary FAT16 partition
    mbr[446 + 8..446 + 12].copy_from_slice(&(PARTITION_START as u32).to_le_bytes());
    mbr[446 + 12..446 + 16].copy_from_slice(&(VOLUME_SECTORS as u32).to_le_bytes());
    mbr[510..512].copy_from_slice(&[0x55, 0xaa]);
    write_test_sector(&mut file, 0, &mbr)?;

    let mut boot = [0u8; 512];
    boot[0..3].copy_from_slice(&[0xeb, 0x3c, 0x90]);
    boot[3..11].copy_from_slice(b"FLORYNX ");
    boot[11..13].copy_from_slice(&512u16.to_le_bytes());
    boot[13] = 1; // one sector per cluster
    boot[14..16].copy_from_slice(&1u16.to_le_bytes()); // reserved sectors
    boot[16] = 2; // FAT copies
    boot[17..19].copy_from_slice(&512u16.to_le_bytes()); // root entries
    boot[19..21].copy_from_slice(&(VOLUME_SECTORS as u16).to_le_bytes());
    boot[21] = 0xf8;
    boot[22..24].copy_from_slice(&32u16.to_le_bytes()); // sectors per FAT
    boot[24..26].copy_from_slice(&63u16.to_le_bytes());
    boot[26..28].copy_from_slice(&255u16.to_le_bytes());
    boot[38] = 0x29; // extended boot signature
    boot[39..43].copy_from_slice(&0x464c_5801u32.to_le_bytes());
    boot[43..54].copy_from_slice(b"FLX TEST   ");
    boot[54..62].copy_from_slice(b"FAT16   ");
    boot[510..512].copy_from_slice(&[0x55, 0xaa]);
    write_test_sector(&mut file, PARTITION_START, &boot)?;

    let mut fat = [0u8; 512];
    fat[..8].copy_from_slice(&[0xf8, 0xff, 0xff, 0xff, 3, 0, 0xff, 0xff]);
    write_test_sector(&mut file, PARTITION_START + 1, &fat)?;
    write_test_sector(&mut file, PARTITION_START + 33, &fat)?;

    let mut contents = [0u8; 700];
    let greeting = b"FLX FAT16 says hello from QEMU.\n";
    contents[..greeting.len()].copy_from_slice(greeting);
    for (index, byte) in contents[greeting.len()..].iter_mut().enumerate() {
        *byte = b'A' + (index % 26) as u8;
    }
    let mut root = [0u8; 512];
    root[..11].copy_from_slice(b"HELLO   TXT");
    root[11] = 0x20; // archive file
    root[26..28].copy_from_slice(&2u16.to_le_bytes());
    root[28..32].copy_from_slice(&(contents.len() as u32).to_le_bytes());
    write_test_sector(&mut file, PARTITION_START + 65, &root)?;

    let mut first_cluster = [0u8; 512];
    first_cluster.copy_from_slice(&contents[..512]);
    write_test_sector(&mut file, PARTITION_START + 97, &first_cluster)?;
    let mut second_cluster = [0u8; 512];
    second_cluster[..contents.len() - 512].copy_from_slice(&contents[512..]);
    write_test_sector(&mut file, PARTITION_START + 98, &second_cluster)?;
    file.flush()
        .context("Failed to flush VirtIO block test disk")?;
    Ok(path)
}

fn write_test_sector(file: &mut File, sector: u64, bytes: &[u8; 512]) -> Result<()> {
    file.seek(SeekFrom::Start(sector * 512))
        .context("Failed to seek in VirtIO FAT16 test disk")?;
    file.write_all(bytes)
        .with_context(|| format!("Failed to write test sector {}", sector))
}

fn find_qemu() -> Result<PathBuf> {
    // 1. Check if qemu-system-x86_64 is in PATH
    if let Ok(path) = which::which("qemu-system-x86_64") {
        return Ok(path);
    }

    // 2. Check standard Windows installation directories
    let candidates = [
        r"C:\Program Files\qemu\qemu-system-x86_64.exe",
        r"C:\Program Files (x86)\qemu\qemu-system-x86_64.exe",
        r"C:\tools\qemu\qemu-system-x86_64.exe",
    ];

    for path_str in &candidates {
        let p = Path::new(path_str);
        if p.exists() {
            return Ok(p.to_path_buf());
        }
    }

    bail!("qemu-system-x86_64 not found in PATH or standard directories.")
}

mod which {
    use std::path::PathBuf;

    pub fn which(binary_name: &str) -> Result<PathBuf, ()> {
        let path_var = std::env::var_os("PATH").ok_or(())?;
        for dir in std::env::split_paths(&path_var) {
            let direct = dir.join(binary_name);
            if direct.is_file() {
                return Ok(direct);
            }
            let with_exe = dir.join(format!("{}.exe", binary_name));
            if with_exe.is_file() {
                return Ok(with_exe);
            }
        }
        Err(())
    }
}
