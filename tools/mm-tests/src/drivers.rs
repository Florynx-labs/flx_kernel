pub use crate::pci;
    #[path = "../../../kernel/src/drivers/ps2_mouse.rs"]
pub mod ps2_mouse;

    pub mod pic {
        pub fn unmask(_irq: u8) {}
    }
    pub mod io_apic {
        pub const PS2_MOUSE_VECTOR: u8 = 0x52;
    }
    pub mod local_apic {
        pub fn end_of_interrupt() {}
    }
    #[path = "../../../kernel/src/drivers/bus.rs"]
pub mod bus;
    #[path = "../../../kernel/src/drivers/framework.rs"]
pub mod framework;
    #[path = "../../../kernel/src/drivers/registry.rs"]
pub mod registry;
    #[path = "../../../kernel/src/drivers/virtio_queue.rs"]
pub mod virtio_queue;
    #[path = "../../../kernel/src/drivers/virtio_pci.rs"]
pub mod virtio_pci;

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
