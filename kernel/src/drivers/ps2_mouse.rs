//! Bounded PS/2 mouse driver using controller auxiliary IRQ 12.
//!
//! The driver only supports the standard three-byte PS/2 packet. It keeps IRQ work bounded,
//! does no allocation, and drops new events if the fixed queue is full.

use crate::arch::x86_64::interrupts::{register_handler, InterruptFrame, IRQ_BASE};
use crate::arch::x86_64::port::Port;
use crate::drivers::pic;
use crate::sync::Spinlock;

const DATA_PORT: u16 = 0x60;
const STATUS_COMMAND_PORT: u16 = 0x64;
const INPUT_FULL: u8 = 1 << 1;
const OUTPUT_FULL: u8 = 1;
const AUXILIARY_DATA: u8 = 1 << 5;
const CONTROLLER_POLL_LIMIT: usize = 100_000;
const EVENT_CAPACITY: usize = 64;
const IRQ_VECTOR: u8 = IRQ_BASE + 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ps2MouseError {
    ControllerTimeout,
    DeviceRejected,
    AlreadyInitialized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseEvent {
    pub buttons: u8,
    pub delta_x: i16,
    /// Positive values mean movement down on screen.
    pub delta_y: i16,
}

struct MouseState {
    packet: [u8; 3],
    packet_len: usize,
    events: [MouseEvent; EVENT_CAPACITY],
    head: usize,
    tail: usize,
    dropped: u64,
}

impl MouseState {
    const fn new() -> Self {
        Self {
            packet: [0; 3],
            packet_len: 0,
            events: [MouseEvent {
                buttons: 0,
                delta_x: 0,
                delta_y: 0,
            }; EVENT_CAPACITY],
            head: 0,
            tail: 0,
            dropped: 0,
        }
    }

    fn feed(&mut self, byte: u8) {
        if self.packet_len == 0 && byte & 0x08 == 0 {
            return;
        }
        self.packet[self.packet_len] = byte;
        self.packet_len += 1;
        if self.packet_len != self.packet.len() {
            return;
        }
        self.packet_len = 0;

        let flags = self.packet[0];
        if flags & 0xc0 != 0 {
            return;
        }
        let delta_x = signed_delta(self.packet[1], flags & (1 << 4) != 0);
        let raw_y = signed_delta(self.packet[2], flags & (1 << 5) != 0);
        let event = MouseEvent {
            buttons: flags & 0x07,
            delta_x,
            delta_y: -raw_y,
        };
        let next = (self.head + 1) % EVENT_CAPACITY;
        if next == self.tail {
            self.dropped = self.dropped.saturating_add(1);
            return;
        }
        self.events[self.head] = event;
        self.head = next;
    }

    fn pop(&mut self) -> Option<MouseEvent> {
        if self.head == self.tail {
            return None;
        }
        let event = self.events[self.tail];
        self.tail = (self.tail + 1) % EVENT_CAPACITY;
        Some(event)
    }
}

const fn signed_delta(value: u8, negative: bool) -> i16 {
    if negative {
        value as i16 - 256
    } else {
        value as i16
    }
}

static MOUSE: Spinlock<MouseState> = Spinlock::new(MouseState::new());
static INITIALIZED: Spinlock<bool> = Spinlock::new(false);

/// Enables the auxiliary PS/2 port and starts standard three-byte mouse reporting.
pub fn init() -> Result<(), Ps2MouseError> {
    if *INITIALIZED.lock() {
        return Err(Ps2MouseError::AlreadyInitialized);
    }
    controller_command(0xa8)?; // Enable the auxiliary device port.
    controller_command(0x20)?; // Read the controller configuration byte.
    let mut config = read_controller_data()?;
    config = (config | (1 << 1)) & !(1 << 5); // IRQ12 enabled, auxiliary clock enabled.
    controller_command(0x60)?;
    write_controller_data(config)?;

    mouse_command(0xf6)?; // Set defaults.
    mouse_command(0xf4)?; // Enable data reporting.
    register_handler(IRQ_VECTOR, on_mouse);
    pic::unmask(12);
    *INITIALIZED.lock() = true;
    Ok(())
}

/// Registers the mouse handler on its dedicated IO-APIC vector before routing is enabled.
pub fn register_ioapic_handler() {
    register_handler(crate::drivers::io_apic::PS2_MOUSE_VECTOR, on_ioapic_mouse);
}

fn on_ioapic_mouse(frame: &mut InterruptFrame) {
    on_mouse(frame);
    crate::drivers::local_apic::end_of_interrupt();
}

/// Returns the next decoded mouse event, if one is queued.
pub fn read_event() -> Option<MouseEvent> {
    MOUSE.lock().pop()
}

/// Number of decoded events dropped because the bounded queue was full.
pub fn dropped_events() -> u64 {
    MOUSE.lock().dropped
}

fn on_mouse(_frame: &mut InterruptFrame) {
    let status = unsafe { read_port(STATUS_COMMAND_PORT) };
    if status & (OUTPUT_FULL | AUXILIARY_DATA) != (OUTPUT_FULL | AUXILIARY_DATA) {
        return;
    }
    let byte = unsafe { read_port(DATA_PORT) };
    MOUSE.lock().feed(byte);
}

fn controller_command(command: u8) -> Result<(), Ps2MouseError> {
    wait_input_empty()?;
    unsafe { write_port(STATUS_COMMAND_PORT, command) };
    Ok(())
}

fn write_controller_data(value: u8) -> Result<(), Ps2MouseError> {
    wait_input_empty()?;
    unsafe { write_port(DATA_PORT, value) };
    Ok(())
}

fn read_controller_data() -> Result<u8, Ps2MouseError> {
    for _ in 0..CONTROLLER_POLL_LIMIT {
        let status = unsafe { read_port(STATUS_COMMAND_PORT) };
        if status & OUTPUT_FULL != 0 {
            return Ok(unsafe { read_port(DATA_PORT) });
        }
        core::hint::spin_loop();
    }
    Err(Ps2MouseError::ControllerTimeout)
}

fn mouse_command(command: u8) -> Result<(), Ps2MouseError> {
    for _ in 0..3 {
        controller_command(0xd4)?; // Route the following data byte to the auxiliary port.
        write_controller_data(command)?;
        match read_controller_data()? {
            0xfa => return Ok(()),
            0xfe => continue, // Device requests retransmission.
            _ => return Err(Ps2MouseError::DeviceRejected),
        }
    }
    Err(Ps2MouseError::DeviceRejected)
}

fn wait_input_empty() -> Result<(), Ps2MouseError> {
    for _ in 0..CONTROLLER_POLL_LIMIT {
        if unsafe { read_port(STATUS_COMMAND_PORT) } & INPUT_FULL == 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(Ps2MouseError::ControllerTimeout)
}

unsafe fn read_port(port: u16) -> u8 {
    // SAFETY: This driver is x86_64-only and accesses the conventional PS/2 controller ports.
    unsafe { Port::<u8>::new(port).read() }
}

unsafe fn write_port(port: u16, value: u8) {
    // SAFETY: This driver is x86_64-only and accesses the conventional PS/2 controller ports.
    unsafe { Port::<u8>::new(port).write(value) }
}

#[cfg(test)]
mod tests {
    use super::{MouseEvent, MouseState};

    #[test]
    fn parses_signed_motion_and_button_bits() {
        let mut state = MouseState::new();
        for byte in [0x39, 0xff, 0xfe] {
            state.feed(byte);
        }
        assert_eq!(
            state.pop(),
            Some(MouseEvent {
                buttons: 1,
                delta_x: -1,
                delta_y: 2
            })
        );
        assert_eq!(state.pop(), None);
    }

    #[test]
    fn rejects_unsynchronized_and_overflow_packets() {
        let mut state = MouseState::new();
        state.feed(0x01);
        for byte in [0xc8, 1, 1] {
            state.feed(byte);
        }
        assert_eq!(state.pop(), None);
        assert_eq!(state.packet_len, 0);
    }

    #[test]
    fn event_queue_is_bounded_and_counts_drops() {
        let mut state = MouseState::new();
        for _ in 0..super::EVENT_CAPACITY {
            for byte in [0x08, 0, 0] {
                state.feed(byte);
            }
        }
        assert_eq!(state.dropped, 1);
        for _ in 0..super::EVENT_CAPACITY - 1 {
            assert_eq!(state.pop(), Some(MouseEvent::default()));
        }
        assert_eq!(state.pop(), None);
    }
}
