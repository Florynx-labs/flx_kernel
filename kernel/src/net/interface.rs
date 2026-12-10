//! Bounded set of allocation-free IPv4 interfaces over the VirtIO Ethernet driver.
//!
//! The interface owns protocol state and a bounded UDP receive queue. `poll` handles one
//! Ethernet frame at a time; callers schedule it from a kernel worker or the idle loop.

use crate::drivers::virtio_net::{self, VirtioNetError};
use crate::net::stack::{Inbound, Ipv4Config, NetworkError, NetworkStack};
use crate::sync::Spinlock;

const MAX_FRAME_SIZE: usize = 1514;
const UDP_QUEUE_CAPACITY: usize = 8;
const MAX_UDP_PAYLOAD: usize = 512;

pub const MAX_INTERFACES: usize = 4;
static INTERFACES: Spinlock<[Option<Interface>; MAX_INTERFACES]> =
    Spinlock::new([const { None }; MAX_INTERFACES]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterfaceId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceError {
    AlreadyInitialized,
    NotInitialized,
    InvalidInterface,
    Driver(VirtioNetError),
    Network(NetworkError),
    NeighborPending([u8; 4]),
    DatagramTooLarge,
    ReceiveBufferTooSmall,
}

impl From<NetworkError> for InterfaceError {
    fn from(error: NetworkError) -> Self {
        Self::Network(error)
    }
}

impl From<VirtioNetError> for InterfaceError {
    fn from(error: VirtioNetError) -> Self {
        Self::Driver(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollOutcome {
    Idle,
    Ignored,
    ArpReplied,
    UdpQueued,
    UdpDropped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InterfaceStats {
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub udp_received: u64,
    pub udp_dropped: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UdpMetadata {
    pub source_ip: [u8; 4],
    pub source_port: u16,
    pub destination_port: u16,
    pub payload_length: usize,
}

#[derive(Clone, Copy)]
struct QueuedUdp {
    source_ip: [u8; 4],
    source_port: u16,
    destination_port: u16,
    payload_length: u16,
    payload: [u8; MAX_UDP_PAYLOAD],
}

struct Interface {
    stack: NetworkStack<8>,
    queue: [Option<QueuedUdp>; UDP_QUEUE_CAPACITY],
    queue_head: usize,
    queue_length: usize,
    stats: InterfaceStats,
}

/// Initializes the network interface once the VirtIO network driver is ready.
pub fn init(mac: [u8; 6], config: Ipv4Config) -> Result<(), InterfaceError> {
    init_for(InterfaceId(0), mac, config)
}

pub fn init_for(id: InterfaceId, mac: [u8; 6], config: Ipv4Config) -> Result<(), InterfaceError> {
    let mut guard = INTERFACES.lock();
    let interface = guard
        .get_mut(id.0)
        .ok_or(InterfaceError::InvalidInterface)?;
    if interface.is_some() {
        return Err(InterfaceError::AlreadyInitialized);
    }
    *interface = Some(Interface {
        stack: NetworkStack::new(mac, config),
        queue: [None; UDP_QUEUE_CAPACITY],
        queue_head: 0,
        queue_length: 0,
        stats: InterfaceStats::default(),
    });
    Ok(())
}

pub fn config() -> Result<Ipv4Config, InterfaceError> {
    config_for(InterfaceId(0))
}

pub fn config_for(id: InterfaceId) -> Result<Ipv4Config, InterfaceError> {
    INTERFACES
        .lock()
        .get(id.0)
        .ok_or(InterfaceError::InvalidInterface)?
        .as_ref()
        .map(|interface| interface.stack.config())
        .ok_or(InterfaceError::NotInitialized)
}

pub fn neighbor_mac(address: [u8; 4]) -> Result<Option<[u8; 6]>, InterfaceError> {
    neighbor_mac_for(InterfaceId(0), address)
}

pub fn neighbor_mac_for(
    id: InterfaceId,
    address: [u8; 4],
) -> Result<Option<[u8; 6]>, InterfaceError> {
    INTERFACES
        .lock()
        .get(id.0)
        .ok_or(InterfaceError::InvalidInterface)?
        .as_ref()
        .map(|interface| interface.stack.neighbor_mac(address))
        .ok_or(InterfaceError::NotInitialized)
}

pub fn stats() -> Result<InterfaceStats, InterfaceError> {
    stats_for(InterfaceId(0))
}

pub fn stats_for(id: InterfaceId) -> Result<InterfaceStats, InterfaceError> {
    INTERFACES
        .lock()
        .get(id.0)
        .ok_or(InterfaceError::InvalidInterface)?
        .as_ref()
        .map(|interface| interface.stats)
        .ok_or(InterfaceError::NotInitialized)
}

/// Sends UDP or emits an ARP request and returns `NeighborPending` until the peer resolves.
pub fn send_udp(
    destination: [u8; 4],
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> Result<(), InterfaceError> {
    send_udp_on(
        InterfaceId(0),
        destination,
        source_port,
        destination_port,
        payload,
    )
}

pub fn send_udp_on(
    id: InterfaceId,
    destination: [u8; 4],
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> Result<(), InterfaceError> {
    let mut frame = [0u8; MAX_FRAME_SIZE];
    let (length, pending_neighbor) = {
        let mut guard = INTERFACES.lock();
        let interface = guard
            .get_mut(id.0)
            .ok_or(InterfaceError::InvalidInterface)?
            .as_mut()
            .ok_or(InterfaceError::NotInitialized)?;
        match interface.stack.build_udp(
            destination,
            source_port,
            destination_port,
            payload,
            &mut frame,
        ) {
            Ok(length) => (length, None),
            Err(NetworkError::NeighborUnresolved(next_hop)) => {
                let length = interface
                    .stack
                    .build_arp_request(next_hop, &mut frame)
                    .map_err(InterfaceError::Network)?;
                (length, Some(next_hop))
            }
            Err(error) => return Err(InterfaceError::Network(error)),
        }
    };
    virtio_net::transmit_from(virtio_net::VirtioNetId(id.0), &frame[..length])
        .map_err(InterfaceError::Driver)?;
    if let Some(Some(interface)) = INTERFACES.lock().get_mut(id.0) {
        interface.stats.tx_frames = interface.stats.tx_frames.saturating_add(1);
    }
    if let Some(address) = pending_neighbor {
        return Err(InterfaceError::NeighborPending(address));
    }
    Ok(())
}

/// Processes at most one received frame and queues local UDP payloads for `receive_udp`.
pub fn poll() -> Result<PollOutcome, InterfaceError> {
    poll_for(InterfaceId(0))
}

pub fn poll_for(id: InterfaceId) -> Result<PollOutcome, InterfaceError> {
    let mut input = [0u8; MAX_FRAME_SIZE];
    let Some(input_length) = virtio_net::receive_from(virtio_net::VirtioNetId(id.0), &mut input)
        .map_err(InterfaceError::Driver)?
    else {
        return Ok(PollOutcome::Idle);
    };
    let mut response = [0u8; MAX_FRAME_SIZE];
    let outcome = {
        let mut guard = INTERFACES.lock();
        let interface = guard
            .get_mut(id.0)
            .ok_or(InterfaceError::InvalidInterface)?
            .as_mut()
            .ok_or(InterfaceError::NotInitialized)?;
        interface.stats.rx_frames = interface.stats.rx_frames.saturating_add(1);
        match interface
            .stack
            .process_frame(&input[..input_length], &mut response)
            .map_err(InterfaceError::Network)?
        {
            Inbound::Ignored => PollOutcome::Ignored,
            Inbound::Transmit(length) => {
                drop(guard);
                virtio_net::transmit_from(virtio_net::VirtioNetId(id.0), &response[..length])
                    .map_err(InterfaceError::Driver)?;
                let mut guard = INTERFACES.lock();
                if let Some(Some(interface)) = guard.get_mut(id.0) {
                    interface.stats.tx_frames = interface.stats.tx_frames.saturating_add(1);
                }
                return Ok(PollOutcome::ArpReplied);
            }
            Inbound::Udp(packet) => {
                if packet.payload.len() > MAX_UDP_PAYLOAD
                    || interface.queue_length == UDP_QUEUE_CAPACITY
                {
                    interface.stats.udp_dropped = interface.stats.udp_dropped.saturating_add(1);
                    PollOutcome::UdpDropped
                } else {
                    let index =
                        (interface.queue_head + interface.queue_length) % UDP_QUEUE_CAPACITY;
                    let mut queued = QueuedUdp {
                        source_ip: packet.source_ip,
                        source_port: packet.source_port,
                        destination_port: packet.destination_port,
                        payload_length: packet.payload.len() as u16,
                        payload: [0; MAX_UDP_PAYLOAD],
                    };
                    queued.payload[..packet.payload.len()].copy_from_slice(packet.payload);
                    interface.queue[index] = Some(queued);
                    interface.queue_length += 1;
                    interface.stats.udp_received = interface.stats.udp_received.saturating_add(1);
                    PollOutcome::UdpQueued
                }
            }
        }
    };
    Ok(outcome)
}

/// Copies the oldest queued UDP payload; undersized buffers leave the datagram queued.
pub fn receive_udp(output: &mut [u8]) -> Result<Option<UdpMetadata>, InterfaceError> {
    receive_udp_from(InterfaceId(0), output)
}

pub fn receive_udp_from(
    id: InterfaceId,
    output: &mut [u8],
) -> Result<Option<UdpMetadata>, InterfaceError> {
    let mut guard = INTERFACES.lock();
    let interface = guard
        .get_mut(id.0)
        .ok_or(InterfaceError::InvalidInterface)?
        .as_mut()
        .ok_or(InterfaceError::NotInitialized)?;
    if interface.queue_length == 0 {
        return Ok(None);
    }
    let queued = interface.queue[interface.queue_head].ok_or(InterfaceError::NotInitialized)?;
    let length = queued.payload_length as usize;
    if output.len() < length {
        return Err(InterfaceError::ReceiveBufferTooSmall);
    }
    output[..length].copy_from_slice(&queued.payload[..length]);
    interface.queue[interface.queue_head] = None;
    interface.queue_head = (interface.queue_head + 1) % UDP_QUEUE_CAPACITY;
    interface.queue_length -= 1;
    Ok(Some(UdpMetadata {
        source_ip: queued.source_ip,
        source_port: queued.source_port,
        destination_port: queued.destination_port,
        payload_length: length,
    }))
}

#[cfg(test)]
mod tests {
    use super::{InterfaceError, Ipv4Config, PollOutcome};
    use crate::drivers::virtio_net::{install_test_frame, take_test_frames};
    use crate::net::arp::{self, parse_ethernet_arp};
    use crate::net::udp;

    const LOCAL_MAC: [u8; 6] = [0x52, 0x54, 0, 0, 0, 2];
    const PEER_MAC: [u8; 6] = [0x52, 0x54, 0, 0, 0, 1];
    const LOCAL_IP: [u8; 4] = [192, 0, 2, 2];
    const PEER_IP: [u8; 4] = [192, 0, 2, 1];

    #[test]
    fn resolves_neighbor_sends_udp_and_queues_local_reply() {
        super::init(
            LOCAL_MAC,
            Ipv4Config {
                address: LOCAL_IP,
                netmask: [255, 255, 255, 0],
                gateway: [192, 0, 2, 254],
            },
        )
        .unwrap();
        let secondary = super::InterfaceId(1);
        super::init_for(
            secondary,
            [0x52, 0x54, 0, 0, 0, 3],
            Ipv4Config {
                address: [198, 51, 100, 3],
                netmask: [255, 255, 255, 0],
                gateway: [198, 51, 100, 1],
            },
        )
        .unwrap();
        assert_eq!(
            super::config_for(secondary).unwrap().address,
            [198, 51, 100, 3]
        );
        assert_eq!(super::neighbor_mac_for(secondary, PEER_IP), Ok(None));

        assert_eq!(
            super::send_udp(PEER_IP, 9000, 9001, b"ping"),
            Err(InterfaceError::NeighborPending(PEER_IP))
        );
        let requests = take_test_frames();
        let request = parse_ethernet_arp(&requests[0]).unwrap().unwrap();
        assert_eq!(request.operation, 1);
        assert_eq!(request.target_ip, PEER_IP);

        let mut frame = [0u8; 64];
        let length = arp::build_reply(&mut frame, PEER_MAC, PEER_IP, LOCAL_MAC, LOCAL_IP).unwrap();
        install_test_frame(frame[..length].to_vec());
        assert_eq!(super::poll(), Ok(PollOutcome::Ignored));
        assert_eq!(super::neighbor_mac(PEER_IP), Ok(Some(PEER_MAC)));

        super::send_udp(PEER_IP, 9000, 9001, b"ping").unwrap();
        let requests = take_test_frames();
        let request = udp::parse_udp_ipv4_frame(&requests[0]).unwrap().unwrap();
        assert_eq!(request.payload, b"ping");
        assert_eq!(request.destination_mac, PEER_MAC);

        let mut reply = [0u8; 128];
        let length = udp::build_udp_ipv4_frame(
            &mut reply, PEER_MAC, LOCAL_MAC, PEER_IP, LOCAL_IP, 9001, 9000, b"pong",
        )
        .unwrap();
        install_test_frame(reply[..length].to_vec());
        assert_eq!(super::poll(), Ok(PollOutcome::UdpQueued));
        assert_eq!(
            super::receive_udp(&mut [0u8; 2]),
            Err(InterfaceError::ReceiveBufferTooSmall)
        );
        let mut payload = [0u8; 8];
        let received = super::receive_udp(&mut payload).unwrap().unwrap();
        assert_eq!(received.source_ip, PEER_IP);
        assert_eq!(
            (received.source_port, received.destination_port),
            (9001, 9000)
        );
        assert_eq!(&payload[..received.payload_length], b"pong");
        assert_eq!(super::poll(), Ok(PollOutcome::Idle));
        assert_eq!(super::stats().unwrap().udp_received, 1);
        assert_eq!(super::stats().unwrap().tx_frames, 2);
        assert_eq!(
            super::stats_for(secondary).unwrap(),
            super::InterfaceStats::default()
        );
    }
}
