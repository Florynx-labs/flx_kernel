//! Bounds-checked Ethernet ARP request/reply parsing and construction for IPv4.

const ETHERNET_HEADER_LEN: usize = 14;
const ARP_PACKET_LEN: usize = 28;
const ETHERTYPE_ARP: u16 = 0x0806;
const ETHERTYPE_IPV4: u16 = 0x0800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArpError {
    Truncated,
    UnsupportedAddressFormat,
    UnsupportedOperation,
    SenderHardwareMismatch,
    OutputBufferTooSmall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArpPacket {
    pub operation: u16,
    pub sender_mac: [u8; 6],
    pub sender_ip: [u8; 4],
    pub target_mac: [u8; 6],
    pub target_ip: [u8; 4],
}

/// Parses Ethernet ARP for IPv4; returns `None` for a non-ARP Ethernet frame.
pub fn parse_ethernet_arp(frame: &[u8]) -> Result<Option<ArpPacket>, ArpError> {
    if frame.len() < ETHERNET_HEADER_LEN {
        return Err(ArpError::Truncated);
    }
    if read_u16(frame, 12) != ETHERTYPE_ARP {
        return Ok(None);
    }
    if frame.len() < ETHERNET_HEADER_LEN + ARP_PACKET_LEN {
        return Err(ArpError::Truncated);
    }
    let arp = &frame[ETHERNET_HEADER_LEN..ETHERNET_HEADER_LEN + ARP_PACKET_LEN];
    if read_u16(arp, 0) != 1 || read_u16(arp, 2) != ETHERTYPE_IPV4 || arp[4] != 6 || arp[5] != 4 {
        return Err(ArpError::UnsupportedAddressFormat);
    }
    let operation = read_u16(arp, 6);
    if operation != 1 && operation != 2 {
        return Err(ArpError::UnsupportedOperation);
    }
    let sender_mac = array6(&arp[8..14]);
    if sender_mac != array6(&frame[6..12]) {
        return Err(ArpError::SenderHardwareMismatch);
    }
    Ok(Some(ArpPacket {
        operation,
        sender_mac,
        sender_ip: array4(&arp[14..18]),
        target_mac: array6(&arp[18..24]),
        target_ip: array4(&arp[24..28]),
    }))
}

/// Builds an Ethernet broadcast ARP request for one IPv4 address.
pub fn build_request(
    output: &mut [u8],
    sender_mac: [u8; 6],
    sender_ip: [u8; 4],
    target_ip: [u8; 4],
) -> Result<usize, ArpError> {
    build_packet(
        output, 1, sender_mac, sender_ip, [0; 6], target_ip, [0xff; 6],
    )
}

/// Builds a unicast ARP reply for the sender of a parsed request.
pub fn build_reply(
    output: &mut [u8],
    sender_mac: [u8; 6],
    sender_ip: [u8; 4],
    target_mac: [u8; 6],
    target_ip: [u8; 4],
) -> Result<usize, ArpError> {
    build_packet(
        output, 2, sender_mac, sender_ip, target_mac, target_ip, target_mac,
    )
}

fn build_packet(
    output: &mut [u8],
    operation: u16,
    sender_mac: [u8; 6],
    sender_ip: [u8; 4],
    target_mac: [u8; 6],
    target_ip: [u8; 4],
    ethernet_destination: [u8; 6],
) -> Result<usize, ArpError> {
    let frame_len = ETHERNET_HEADER_LEN + ARP_PACKET_LEN;
    if output.len() < frame_len {
        return Err(ArpError::OutputBufferTooSmall);
    }
    output[..frame_len].fill(0);
    output[..6].copy_from_slice(&ethernet_destination);
    output[6..12].copy_from_slice(&sender_mac);
    write_u16(output, 12, ETHERTYPE_ARP);
    let arp = ETHERNET_HEADER_LEN;
    write_u16(output, arp, 1);
    write_u16(output, arp + 2, ETHERTYPE_IPV4);
    output[arp + 4] = 6;
    output[arp + 5] = 4;
    write_u16(output, arp + 6, operation);
    output[arp + 8..arp + 14].copy_from_slice(&sender_mac);
    output[arp + 14..arp + 18].copy_from_slice(&sender_ip);
    output[arp + 18..arp + 24].copy_from_slice(&target_mac);
    output[arp + 24..arp + 28].copy_from_slice(&target_ip);
    Ok(frame_len)
}

fn array6(bytes: &[u8]) -> [u8; 6] {
    let mut result = [0; 6];
    result.copy_from_slice(bytes);
    result
}

fn array4(bytes: &[u8]) -> [u8; 4] {
    let mut result = [0; 4];
    result.copy_from_slice(bytes);
    result
}

#[inline]
fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

#[inline]
fn write_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::{build_reply, build_request, parse_ethernet_arp, ArpError};

    const HOST_MAC: [u8; 6] = [0x52, 0x54, 0, 0, 0, 1];
    const PEER_MAC: [u8; 6] = [0x52, 0x54, 0, 0, 0, 2];
    const HOST_IP: [u8; 4] = [192, 0, 2, 2];
    const PEER_IP: [u8; 4] = [192, 0, 2, 1];

    #[test]
    fn builds_and_parses_an_arp_request_and_reply() {
        let mut frame = [0u8; 60];
        let length = build_request(&mut frame, HOST_MAC, HOST_IP, PEER_IP).unwrap();
        let request = parse_ethernet_arp(&frame[..length]).unwrap().unwrap();
        assert_eq!(request.operation, 1);
        assert_eq!(request.sender_mac, HOST_MAC);
        assert_eq!(request.sender_ip, HOST_IP);
        assert_eq!(request.target_mac, [0; 6]);
        assert_eq!(request.target_ip, PEER_IP);

        let length = build_reply(&mut frame, PEER_MAC, PEER_IP, HOST_MAC, HOST_IP).unwrap();
        let reply = parse_ethernet_arp(&frame[..length]).unwrap().unwrap();
        assert_eq!(reply.operation, 2);
        assert_eq!(reply.sender_mac, PEER_MAC);
        assert_eq!(reply.sender_ip, PEER_IP);
        assert_eq!(reply.target_mac, HOST_MAC);
        assert_eq!(reply.target_ip, HOST_IP);
    }

    #[test]
    fn rejects_truncated_and_non_ethernet_ipv4_arp_frames() {
        assert_eq!(parse_ethernet_arp(&[0; 10]), Err(ArpError::Truncated));
        let mut frame = [0u8; 42];
        build_request(&mut frame, HOST_MAC, HOST_IP, PEER_IP).unwrap();
        frame[16..18].copy_from_slice(&0x86ddu16.to_be_bytes());
        assert_eq!(
            parse_ethernet_arp(&frame),
            Err(ArpError::UnsupportedAddressFormat)
        );
    }

    #[test]
    fn rejects_output_buffers_that_cannot_hold_arp() {
        assert_eq!(
            build_request(&mut [0u8; 41], HOST_MAC, HOST_IP, PEER_IP),
            Err(ArpError::OutputBufferTooSmall)
        );
    }
}
