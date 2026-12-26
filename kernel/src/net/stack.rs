//! Allocation-free IPv4 interface state, bounded ARP neighbor cache and Ethernet dispatch.
//!
//! This is a small kernel-side layer over the raw VirtIO Ethernet frame API. It handles ARP
//! requests/replies and delivers local IPv4 UDP datagrams to its caller; it is not a socket API.

use crate::net::arp::{self, ArpError, ArpPacket};
use crate::net::udp::{self, PacketError, UdpIpv4Packet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ipv4Config {
    pub address: [u8; 4],
    pub netmask: [u8; 4],
    pub gateway: [u8; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkError {
    Arp(ArpError),
    Udp(PacketError),
    NoRoute,
    NeighborUnresolved([u8; 4]),
}

impl From<ArpError> for NetworkError {
    fn from(error: ArpError) -> Self {
        Self::Arp(error)
    }
}

impl From<PacketError> for NetworkError {
    fn from(error: PacketError) -> Self {
        Self::Udp(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inbound<'a> {
    Ignored,
    Transmit(usize),
    Udp(UdpIpv4Packet<'a>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Neighbor {
    address: [u8; 4],
    mac: [u8; 6],
}

/// Fixed-size neighbor table with deterministic round-robin replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NeighborCache<const N: usize> {
    entries: [Option<Neighbor>; N],
    replace: usize,
}

impl<const N: usize> NeighborCache<N> {
    pub fn new() -> Self {
        Self {
            entries: [None; N],
            replace: 0,
        }
    }

    pub fn lookup(&self, address: [u8; 4]) -> Option<[u8; 6]> {
        self.entries
            .iter()
            .flatten()
            .find(|entry| entry.address == address)
            .map(|entry| entry.mac)
    }

    pub fn insert(&mut self, address: [u8; 4], mac: [u8; 6]) {
        if N == 0 || address == [0; 4] || !is_unicast_mac(mac) {
            return;
        }
        if let Some(entry) = self
            .entries
            .iter_mut()
            .flatten()
            .find(|entry| entry.address == address)
        {
            entry.mac = mac;
            return;
        }
        if let Some(empty) = self.entries.iter_mut().find(|entry| entry.is_none()) {
            *empty = Some(Neighbor { address, mac });
            return;
        }
        self.entries[self.replace] = Some(Neighbor { address, mac });
        self.replace = (self.replace + 1) % N;
    }
}

impl<const N: usize> Default for NeighborCache<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// One configured IPv4 interface and its bounded ARP neighbor table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkStack<const N: usize> {
    mac: [u8; 6],
    config: Ipv4Config,
    neighbors: NeighborCache<N>,
}

impl<const N: usize> NetworkStack<N> {
    pub fn new(mac: [u8; 6], config: Ipv4Config) -> Self {
        Self {
            mac,
            config,
            neighbors: NeighborCache::new(),
        }
    }

    pub fn config(&self) -> Ipv4Config {
        self.config
    }

    pub fn mac_address(&self) -> [u8; 6] {
        self.mac
    }

    pub fn neighbor_mac(&self, address: [u8; 4]) -> Option<[u8; 6]> {
        self.neighbors.lookup(address)
    }

    /// Chooses the destination itself on-link, otherwise the configured gateway.
    pub fn next_hop(&self, destination: [u8; 4]) -> Result<[u8; 4], NetworkError> {
        if same_subnet(destination, self.config.address, self.config.netmask) {
            Ok(destination)
        } else if self.config.gateway != [0; 4] {
            Ok(self.config.gateway)
        } else {
            Err(NetworkError::NoRoute)
        }
    }

    pub fn build_arp_request(
        &self,
        target: [u8; 4],
        output: &mut [u8],
    ) -> Result<usize, NetworkError> {
        Ok(arp::build_request(
            output,
            self.mac,
            self.config.address,
            target,
        )?)
    }

    /// Builds a UDP frame for a configured IPv4 destination using a previously learned MAC.
    pub fn build_udp(
        &self,
        destination: [u8; 4],
        source_port: u16,
        destination_port: u16,
        payload: &[u8],
        output: &mut [u8],
    ) -> Result<usize, NetworkError> {
        let next_hop = self.next_hop(destination)?;
        let destination_mac = self
            .neighbors
            .lookup(next_hop)
            .ok_or(NetworkError::NeighborUnresolved(next_hop))?;
        Ok(udp::build_udp_ipv4_frame(
            output,
            self.mac,
            destination_mac,
            self.config.address,
            destination,
            source_port,
            destination_port,
            payload,
        )?)
    }

    /// Parses one incoming Ethernet frame, responds to ARP for this interface, and returns
    /// local UDP datagrams to the caller. ARP learn events require a unicast sender MAC.
    pub fn process_frame<'a>(
        &mut self,
        frame: &'a [u8],
        transmit_buffer: &mut [u8],
    ) -> Result<Inbound<'a>, NetworkError> {
        if let Some(packet) = arp::parse_ethernet_arp(frame)? {
            if packet.operation == 1
                && packet.sender_ip != [0; 4]
                && is_unicast_mac(packet.sender_mac)
            {
                self.neighbors.insert(packet.sender_ip, packet.sender_mac);
            }
            if packet.operation == 1
                && packet.target_ip == self.config.address
                && is_unicast_mac(packet.sender_mac)
            {
                let length = arp::build_reply(
                    transmit_buffer,
                    self.mac,
                    self.config.address,
                    packet.sender_mac,
                    packet.sender_ip,
                )?;
                return Ok(Inbound::Transmit(length));
            }
            if packet.operation == 2
                && packet.target_ip == self.config.address
                && packet.target_mac == self.mac
                && packet.sender_ip != [0; 4]
                && is_unicast_mac(packet.sender_mac)
            {
                self.neighbors.insert(packet.sender_ip, packet.sender_mac);
            }
            return Ok(Inbound::Ignored);
        }

        let Some(packet) = udp::parse_udp_ipv4_frame(frame)? else {
            return Ok(Inbound::Ignored);
        };
        if packet.destination_ip != self.config.address || packet.destination_mac != self.mac {
            return Ok(Inbound::Ignored);
        }
        Ok(Inbound::Udp(packet))
    }

    /// Accepts a parsed ARP reply only when it is addressed to this interface.
    pub fn learn_arp_reply(&mut self, packet: ArpPacket) -> bool {
        if packet.operation != 2
            || packet.target_ip != self.config.address
            || packet.target_mac != self.mac
            || packet.sender_ip == [0; 4]
            || !is_unicast_mac(packet.sender_mac)
        {
            return false;
        }
        self.neighbors.insert(packet.sender_ip, packet.sender_mac);
        true
    }
}

fn same_subnet(left: [u8; 4], right: [u8; 4], mask: [u8; 4]) -> bool {
    (0..4).all(|index| left[index] & mask[index] == right[index] & mask[index])
}

fn is_unicast_mac(mac: [u8; 6]) -> bool {
    mac != [0; 6] && mac != [0xff; 6] && mac[0] & 1 == 0
}

#[cfg(test)]
mod tests {
    use super::{Inbound, Ipv4Config, NeighborCache, NetworkError, NetworkStack};
    use crate::net::arp::{self, ArpPacket};
    use crate::net::udp;

    const LOCAL_MAC: [u8; 6] = [0x52, 0x54, 0, 0, 0, 2];
    const PEER_MAC: [u8; 6] = [0x52, 0x54, 0, 0, 0, 1];
    const LOCAL_IP: [u8; 4] = [192, 0, 2, 2];
    const PEER_IP: [u8; 4] = [192, 0, 2, 1];

    fn stack() -> NetworkStack<2> {
        NetworkStack::new(
            LOCAL_MAC,
            Ipv4Config {
                address: LOCAL_IP,
                netmask: [255, 255, 255, 0],
                gateway: [192, 0, 2, 254],
            },
        )
    }

    #[test]
    fn answers_local_arp_and_learns_only_valid_reply_targets() {
        let mut stack = stack();
        let mut incoming = [0u8; 64];
        let request_len = arp::build_request(&mut incoming, PEER_MAC, PEER_IP, LOCAL_IP).unwrap();
        let mut outgoing = [0u8; 64];
        let action = stack
            .process_frame(&incoming[..request_len], &mut outgoing)
            .unwrap();
        let Inbound::Transmit(reply_len) = action else {
            panic!("expected ARP reply")
        };
        let reply = arp::parse_ethernet_arp(&outgoing[..reply_len])
            .unwrap()
            .unwrap();
        assert_eq!(reply.operation, 2);
        assert_eq!(reply.sender_mac, LOCAL_MAC);
        assert_eq!(reply.sender_ip, LOCAL_IP);
        assert_eq!(reply.target_mac, PEER_MAC);
        assert_eq!(reply.target_ip, PEER_IP);
        assert_eq!(stack.neighbor_mac(PEER_IP), Some(PEER_MAC));

        assert!(stack.learn_arp_reply(ArpPacket {
            operation: 2,
            sender_mac: PEER_MAC,
            sender_ip: PEER_IP,
            target_mac: LOCAL_MAC,
            target_ip: LOCAL_IP,
        }));
        assert!(!stack.learn_arp_reply(ArpPacket {
            operation: 2,
            sender_mac: [0xff; 6],
            sender_ip: [198, 51, 100, 8],
            target_mac: LOCAL_MAC,
            target_ip: LOCAL_IP,
        }));
    }

    #[test]
    fn routes_udp_via_the_learned_gateway_or_direct_peer_mac() {
        let mut stack = stack();
        assert_eq!(stack.next_hop(PEER_IP), Ok(PEER_IP));
        assert_eq!(stack.next_hop([203, 0, 113, 9]), Ok([192, 0, 2, 254]));
        assert_eq!(
            stack.build_udp([203, 0, 113, 9], 1, 2, b"x", &mut [0u8; 64]),
            Err(NetworkError::NeighborUnresolved([192, 0, 2, 254]))
        );

        stack.neighbors.insert(PEER_IP, PEER_MAC);
        let mut frame = [0u8; 128];
        let length = stack
            .build_udp(PEER_IP, 9000, 9001, b"hello", &mut frame)
            .unwrap();
        let packet = udp::parse_udp_ipv4_frame(&frame[..length])
            .unwrap()
            .unwrap();
        assert_eq!(packet.destination_mac, PEER_MAC);
        assert_eq!(packet.source_ip, LOCAL_IP);
    }

    #[test]
    fn bounded_neighbor_cache_updates_then_replaces_round_robin() {
        let mut cache = NeighborCache::<2>::new();
        cache.insert([192, 0, 2, 1], PEER_MAC);
        cache.insert([192, 0, 2, 1], LOCAL_MAC);
        assert_eq!(cache.lookup([192, 0, 2, 1]), Some(LOCAL_MAC));
        cache.insert([192, 0, 2, 3], PEER_MAC);
        cache.insert([192, 0, 2, 4], [0x52, 0x54, 0, 0, 0, 4]);
        assert_eq!(cache.lookup([192, 0, 2, 1]), None);
        assert_eq!(cache.lookup([192, 0, 2, 3]), Some(PEER_MAC));
        assert_eq!(cache.lookup([192, 0, 2, 4]), Some([0x52, 0x54, 0, 0, 0, 4]));
        cache.insert([192, 0, 2, 5], [0x52, 2, 3, 4, 5, 6]);
        assert_eq!(cache.lookup([192, 0, 2, 3]), None);
        assert_eq!(cache.lookup([192, 0, 2, 5]), Some([0x52, 2, 3, 4, 5, 6]));
    }

    #[test]
    fn delivers_only_udp_for_the_configured_local_interface() {
        let mut stack = stack();
        let mut frame = [0u8; 128];
        let length = udp::build_udp_ipv4_frame(
            &mut frame, PEER_MAC, LOCAL_MAC, PEER_IP, LOCAL_IP, 9001, 9000, b"payload",
        )
        .unwrap();
        let inbound = stack
            .process_frame(&frame[..length], &mut [0u8; 64])
            .unwrap();
        assert!(matches!(inbound, Inbound::Udp(packet) if packet.payload == b"payload"));

        let length = udp::build_udp_ipv4_frame(
            &mut frame,
            PEER_MAC,
            LOCAL_MAC,
            PEER_IP,
            [192, 0, 2, 99],
            9001,
            9000,
            b"payload",
        )
        .unwrap();
        assert_eq!(
            stack.process_frame(&frame[..length], &mut [0u8; 64]),
            Ok(Inbound::Ignored)
        );
    }
}
