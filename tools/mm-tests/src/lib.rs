//! Host-side test harness for pure memory-management algorithms.
//! Kernel source modules are included directly so tests exercise production code.

// Hardware-only operations are intentionally unavailable in the host test harness.
// The pure page-table helpers can be tested; invoking these methods must fail loudly.
pub mod arch {
    pub fn nx_enabled() -> bool {
        panic!("hardware NX state is unavailable in host tests")
    }

    pub unsafe fn activate_address_space(_root_phys: u64) {
        panic!("hardware address-space activation is unavailable in host tests")
    }

    pub fn current_address_space_root() -> u64 {
        panic!("hardware address-space state is unavailable in host tests")
    }

    pub unsafe fn invalidate_tlb_page(_address: u64) {
        // The page-table rollback unit test operates on an inactive fake page table.
    }

    pub mod x86_64 {
        pub mod acpi {
            include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/arch/x86_64/acpi.rs"));
        }

        pub mod interrupts {
            pub const IRQ_BASE: u8 = 32;

            pub struct InterruptFrame;

            pub fn register_handler(_vector: u8, _handler: fn(&mut InterruptFrame)) {}
        }

        pub mod port {
            use core::marker::PhantomData;

            pub struct Port<T>(PhantomData<T>);

            impl<T> Port<T> {
                pub const fn new(_port: u16) -> Self {
                    Self(PhantomData)
                }
            }

            impl Port<u8> {
                pub unsafe fn read(&self) -> u8 {
                    panic!("port I/O unavailable in host tests")
                }
                pub unsafe fn write(&mut self, _value: u8) {
                    panic!("port I/O unavailable in host tests")
                }
            }

            impl Port<u16> {
                pub unsafe fn read(&self) -> u16 {
                    panic!("port I/O unavailable in host tests")
                }
                pub unsafe fn write(&mut self, _value: u16) {
                    panic!("port I/O unavailable in host tests")
                }
            }

            impl Port<u32> {
                pub unsafe fn read(&self) -> u32 {
                    panic!("port I/O unavailable in host tests")
                }
                pub unsafe fn write(&mut self, _value: u32) {
                    panic!("port I/O unavailable in host tests")
                }
            }
        }
    }
}

pub mod sync {
    use std::sync::{Mutex, MutexGuard};

    /// Host-only stand-in for the kernel spinlock; privileged IRQ operations are not tested here.
    pub struct Spinlock<T>(Mutex<T>);

    impl<T> Spinlock<T> {
        pub const fn new(value: T) -> Self {
            Self(Mutex::new(value))
        }

        pub fn lock(&self) -> MutexGuard<'_, T> {
            self.0.lock().expect("host test lock poisoned")
        }
    }
}

pub mod drivers {
    pub use crate::pci;
    pub mod ps2_mouse { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/drivers/ps2_mouse.rs")); }

    pub mod pic {
        pub fn unmask(_irq: u8) {}
    }
    pub mod io_apic {
        pub const PS2_MOUSE_VECTOR: u8 = 0x52;
    }
    pub mod local_apic {
        pub fn end_of_interrupt() {}
    }
    pub mod registry { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/drivers/registry.rs")); }
    pub mod virtio_queue { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/drivers/virtio_queue.rs")); }

    pub mod virtio_block {
        use std::cell::RefCell;

        std::thread_local! {
            static TEST_DISK: RefCell<Vec<[u8; 512]>> = RefCell::new(Vec::new());
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct VirtioBlockError;

        pub fn install_test_disk(sectors: Vec<[u8; 512]>) {
            TEST_DISK.with(|disk| *disk.borrow_mut() = sectors);
        }

        pub fn read_sector(sector: u64, output: &mut [u8; 512]) -> Result<(), VirtioBlockError> {
            TEST_DISK.with(|disk| {
                let disk = disk.borrow();
                let contents = disk.get(sector as usize).ok_or(VirtioBlockError)?;
                output.copy_from_slice(contents);
                Ok(())
            })
        }
    }

    pub mod virtio_net {
        use std::cell::RefCell;
        use std::collections::VecDeque;

        std::thread_local! {
            static RX_FRAMES: RefCell<VecDeque<Vec<u8>>> = const { RefCell::new(VecDeque::new()) };
            static TX_FRAMES: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum VirtioNetError {
            TestQueueEmpty,
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct VirtioNetId(pub usize);

        pub fn install_test_frame(frame: Vec<u8>) {
            RX_FRAMES.with(|frames| frames.borrow_mut().push_back(frame));
        }

        pub fn take_test_frames() -> Vec<Vec<u8>> {
            TX_FRAMES.with(|frames| core::mem::take(&mut *frames.borrow_mut()))
        }

        pub fn receive(output: &mut [u8]) -> Result<Option<usize>, VirtioNetError> {
            RX_FRAMES.with(|frames| {
                let Some(frame) = frames.borrow_mut().pop_front() else {
                    return Ok(None);
                };
                if frame.len() > output.len() {
                    return Err(VirtioNetError::TestQueueEmpty);
                }
                output[..frame.len()].copy_from_slice(&frame);
                Ok(Some(frame.len()))
            })
        }

        pub fn transmit(frame: &[u8]) -> Result<(), VirtioNetError> {
            TX_FRAMES.with(|frames| frames.borrow_mut().push(frame.to_vec()));
            Ok(())
        }

        pub fn transmit_from(_id: VirtioNetId, frame: &[u8]) -> Result<(), VirtioNetError> {
            transmit(frame)
        }

        pub fn receive_from(
            _id: VirtioNetId,
            output: &mut [u8],
        ) -> Result<Option<usize>, VirtioNetError> {
            receive(output)
        }
    }
}

pub mod fat16 { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/fs/fat16.rs")); }

pub mod dtb { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/boot/dtb.rs")); }

#[cfg(test)]
mod fat16_integration_tests {
    use crate::drivers::virtio_block::install_test_disk;
    use crate::fat16::Fat16;

    #[test]
    fn reads_root_file_across_a_two_cluster_fat_chain() {
        const PARTITION_START: usize = 2048;
        const PARTITION_SECTORS: usize = 8192;
        let mut disk = vec![[0u8; 512]; PARTITION_START + PARTITION_SECTORS];
        let mut mbr = [0u8; 512];
        mbr[446 + 4] = 0x06;
        mbr[446 + 8..446 + 12].copy_from_slice(&(PARTITION_START as u32).to_le_bytes());
        mbr[446 + 12..446 + 16].copy_from_slice(&(PARTITION_SECTORS as u32).to_le_bytes());
        mbr[510..512].copy_from_slice(&[0x55, 0xaa]);
        disk[0] = mbr;

        let mut boot = [0u8; 512];
        boot[11..13].copy_from_slice(&512u16.to_le_bytes());
        boot[13] = 1;
        boot[14..16].copy_from_slice(&1u16.to_le_bytes());
        boot[16] = 2;
        boot[17..19].copy_from_slice(&512u16.to_le_bytes());
        boot[19..21].copy_from_slice(&8192u16.to_le_bytes());
        boot[21] = 0xf8;
        boot[22..24].copy_from_slice(&32u16.to_le_bytes());
        boot[510..512].copy_from_slice(&[0x55, 0xaa]);
        disk[PARTITION_START] = boot;

        let mut fat = [0u8; 512];
        fat[..8].copy_from_slice(&[0xf8, 0xff, 0xff, 0xff, 3, 0, 0xff, 0xff]);
        disk[PARTITION_START + 1] = fat;
        disk[PARTITION_START + 33] = fat;

        let expected = test_file_contents();
        let root = &mut disk[PARTITION_START + 65];
        root[..11].copy_from_slice(b"HELLO   TXT");
        root[11] = 0x20;
        root[26..28].copy_from_slice(&2u16.to_le_bytes());
        root[28..32].copy_from_slice(&(expected.len() as u32).to_le_bytes());
        disk[PARTITION_START + 97].copy_from_slice(&expected[..512]);
        disk[PARTITION_START + 98][..expected.len() - 512].copy_from_slice(&expected[512..]);
        install_test_disk(disk);

        let volume = Fat16::mount((PARTITION_START + PARTITION_SECTORS) as u64)
            .expect("valid partitioned FAT16 fixture");
        let mut output = [0u8; 700];
        let length = volume
            .read_root_file(b"HELLO   TXT", &mut output)
            .expect("file should cross from cluster 2 to cluster 3");
        assert_eq!(length, expected.len());
        assert_eq!(output, expected);
    }

    fn test_file_contents() -> [u8; 700] {
        let mut contents = [0u8; 700];
        let greeting = b"FLX FAT16 says hello from QEMU.\n";
        contents[..greeting.len()].copy_from_slice(greeting);
        for (index, byte) in contents[greeting.len()..].iter_mut().enumerate() {
            *byte = b'A' + (index % 26) as u8;
        }
        contents
    }
}

pub mod mm;

pub mod net {
    pub mod arp { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/net/arp.rs")); }
    pub mod stack { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/net/stack.rs")); }
    pub mod interface { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/net/interface.rs")); }
    pub mod udp { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/net/udp.rs")); }
}

pub mod pci { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/drivers/pci.rs")); }

pub mod heap { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/mm/heap.rs")); }

pub mod virtual_range { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/mm/virtual_range.rs")); }

pub use mm::paging;

// Exercise the production scheduler policy in the host-side unit-test harness.
pub mod scheduler { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernel/src/task/scheduler.rs")); }
