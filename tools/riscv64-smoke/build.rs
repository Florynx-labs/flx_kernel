use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=linker.ld");
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let linker_script = manifest.join("linker.ld");
    println!(
        "cargo:rustc-link-arg-bin=flx-riscv64-qemu-smoke=-T{}",
        linker_script.display()
    );
}
