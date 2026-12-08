//! Host harness module exposing production memory-management modules.
pub mod elf { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/mm/elf.rs")); }

pub mod elf_loader { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/mm/elf_loader.rs")); }

pub mod mapper { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/mm/mapper.rs")); }

pub mod frame { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/mm/frame.rs")); }

pub mod paging { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/mm/paging.rs")); }
