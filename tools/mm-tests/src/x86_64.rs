pub mod acpi {
            #[path = "../../../kernel/src/arch/x86_64/acpi.rs"]
        pub mod acpi;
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
    
