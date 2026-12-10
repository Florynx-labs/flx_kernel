//! Bounds-checked Ethernet / IPv4 / UDP packet parsing and construction.
//!
//! This module is intentionally stateless and allocation-free. It accepts unfragmented IPv4
//! UDP datagrams, validates IPv4 and optional UDP checksums, and builds frames with checksums.

const ETHERNET_HEADER_LEN: usize = 14;
const IPV4_MIN_HEADER_LEN: usize = 20;
const UDP_HEADER_LEN: usize = 8;
const ETHERTYPE_IPV4: u16 = 0x0800;
const IP_PROTOCOL_UDP: u8 = 17;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketError {
    Truncated,
    InvalidIpv4Header,
    InvalidIpv4Checksum,
    FragmentedIpv4,
    InvalidUdpDatagram,
    InvalidUdpChecksum,
    OutputBufferTooSmall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UdpIpv4Packet<'a> {
    pub source_mac: [u8; 6],
    pub destination_mac: [u8; 6],
    pub source_ip: [u8; 4],
    pub destination_ip: [u8; 4],
    pub source_port: u16,
    pub destination_port: u16,
    pub payload: &'a [u8],
}

/// Parses an Ethernet frame and returns its IPv4 UDP datagram, ignoring other protocols.
pub fn parse_udp_ipv4_frame(frame: &[u8]) -> Result<Option<UdpIpv4Packet<'_>>, PacketError> {
    if frame.len() < ETHERNET_HEADER_LEN {
        return Err(PacketError::Truncated);
    }
    if read_u16(frame, 12) != ETHERTYPE_IPV4 {
        return Ok(None);
    }
    if frame.len() < ETHERNET_HEADER_LEN + IPV4_MIN_HEADER_LEN {
        return Err(PacketError::Truncated);
    }

    let ip = &frame[ETHERNET_HEADER_LEN..];
    if ip[0] >> 4 != 4 {
        return Err(PacketError::InvalidIpv4Header);
    }
    let ip_header_len = (ip[0] as usize & 0x0f) * 4;
    if ip_header_len < IPV4_MIN_HEADER_LEN || ip_header_len > ip.len() {
        return Err(PacketError::InvalidIpv4Header);
    }
    let ip_total_len = read_u16(ip, 2) as usize;
    if ip_total_len < ip_header_len || ip_total_len > ip.len() {
        return Err(PacketError::Truncated);
    }
    if fold_sum(add_words(0, &ip[..ip_header_len])) != 0xffff {
        return Err(PacketError::InvalidIpv4Checksum);
    }
    if read_u16(ip, 6) & 0x3fff != 0 {
        return Err(PacketError::FragmentedIpv4);
    }
    if ip[9] != IP_PROTOCOL_UDP {
        return Ok(None);
    }
    if ip_total_len < ip_header_len + UDP_HEADER_LEN {
        return Err(PacketError::InvalidUdpDatagram);
    }

    let udp = &ip[ip_header_len..ip_total_len];
    let udp_len = read_u16(udp, 4) as usize;
    if udp_len < UDP_HEADER_LEN || udp_len != udp.len() {
        return Err(PacketError::InvalidUdpDatagram);
    }
    let source_ip = [ip[12], ip[13], ip[14], ip[15]];
    let destination_ip = [ip[16], ip[17], ip[18], ip[19]];
    let udp_checksum = read_u16(udp, 6);
    if udp_checksum != 0 && !udp_checksum_valid(source_ip, destination_ip, udp) {
        return Err(PacketError::InvalidUdpChecksum);
    }

    let mut source_mac = [0; 6];
    source_mac.copy_from_slice(&frame[6..12]);
    let mut destination_mac = [0; 6];
    destination_mac.copy_from_slice(&frame[0..6]);
    Ok(Some(UdpIpv4Packet {
        source_mac,
        destination_mac,
        source_ip,
        destination_ip,
        source_port: read_u16(udp, 0),
        destination_port: read_u16(udp, 2),
        payload: &udp[UDP_HEADER_LEN..],
    }))
}

/// Builds one unfragmented Ethernet / IPv4 / UDP frame and returns its length.
pub fn build_udp_ipv4_frame(
    output: &mut [u8],
    source_mac: [u8; 6],
    destination_mac: [u8; 6],
    source_ip: [u8; 4],
    destination_ip: [u8; 4],
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> Result<usize, PacketError> {
    let udp_len = UDP_HEADER_LEN
        .checked_add(payload.len())
        .filter(|length| *length <= u16::MAX as usize)
        .ok_or(PacketError::InvalidUdpDatagram)?;
    let ip_len = IPV4_MIN_HEADER_LEN
        .checked_add(udp_len)
        .filter(|length| *length <= u16::MAX as usize)
        .ok_or(PacketError::InvalidUdpDatagram)?;
    let frame_len = ETHERNET_HEADER_LEN
        .checked_add(ip_len)
        .ok_or(PacketError::InvalidUdpDatagram)?;
    if output.len() < frame_len {
        return Err(PacketError::OutputBufferTooSmall);
    }

    output[..frame_len].fill(0);
    output[..6].copy_from_slice(&destination_mac);
    output[6..12].copy_from_slice(&source_mac);
    write_u16(output, 12, ETHERTYPE_IPV4);

    let ip = ETHERNET_HEADER_LEN;
    output[ip] = 0x45;
    write_u16(output, ip + 2, ip_len as u16);
    write_u16(output, ip + 4, 1);
    write_u16(output, ip + 6, 0x4000); // Don't Fragment.
    output[ip + 8] = 64;
    output[ip + 9] = IP_PROTOCOL_UDP;
    output[ip + 12..ip + 16].copy_from_slice(&source_ip);
    output[ip + 16..ip + 20].copy_from_slice(&destination_ip);
    let ip_checksum = internet_checksum(&output[ip..ip + IPV4_MIN_HEADER_LEN]);
    write_u16(output, ip + 10, ip_checksum);

    let udp = ip + IPV4_MIN_HEADER_LEN;
    write_u16(output, udp, source_port);
    write_u16(output, udp + 2, destination_port);
    write_u16(output, udp + 4, udp_len as u16);
    output[udp + UDP_HEADER_LEN..udp + udp_len].copy_from_slice(payload);
    let checksum = udp_checksum(source_ip, destination_ip, &output[udp..udp + udp_len]);
    write_u16(
        output,
        udp + 6,
        if checksum == 0 { 0xffff } else { checksum },
    );
    Ok(frame_len)
}

fn udp_checksum_valid(source: [u8; 4], destination: [u8; 4], udp: &[u8]) -> bool {
    let mut sum = 0u32;
    sum = add_words(sum, &source);
    sum = add_words(sum, &destination);
    sum += IP_PROTOCOL_UDP as u32;
    sum += udp.len() as u32;
    sum = add_words(sum, udp);
    fold_sum(sum) == 0xffff
}

fn udp_checksum(source: [u8; 4], destination: [u8; 4], udp: &[u8]) -> u16 {
    let mut sum = 0u32;
    sum = add_words(sum, &source);
    sum = add_words(sum, &destination);
    sum += IP_PROTOCOL_UDP as u32;
    sum += udp.len() as u32;
    sum = add_words(sum, udp);
    !fold_sum(sum)
}

fn internet_checksum(bytes: &[u8]) -> u16 {
    !fold_sum(add_words(0, bytes))
}

fn add_words(mut sum: u32, bytes: &[u8]) -> u32 {
    let mut chunks = bytes.chunks_exact(2);
    for pair in &mut chunks {
        sum += u16::from_be_bytes([pair[0], pair[1]]) as u32;
    }
    if let Some(byte) = chunks.remainder().first() {
        sum += (*byte as u32) << 8;
    }
    sum
}

fn fold_sum(mut sum: u32) -> u16 {
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    sum as u16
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
    use super::{build_udp_ipv4_frame, parse_udp_ipv4_frame, PacketError};

    const SRC_MAC: [u8; 6] = [0x52, 0x54, 0, 0, 0, 1];
    const DST_MAC: [u8; 6] = [0x52, 0x54, 0, 0, 0, 2];
    const SRC_IP: [u8; 4] = [192, 0, 2, 2];
    const DST_IP: [u8; 4] = [192, 0, 2, 1];

    fn fixture() -> ([u8; 128], usize) {
        let mut frame = [0u8; 128];
        let length = build_udp_ipv4_frame(
            &mut frame,
            SRC_MAC,
            DST_MAC,
            SRC_IP,
            DST_IP,
            9000,
            9001,
            b"flx-smoke-udp-ping-01",
        )
        .unwrap();
        (frame, length)
    }

    #[test]
    fn round_trips_ipv4_udp_and_checksums() {
        let (frame, length) = fixture();
        let packet = parse_udp_ipv4_frame(&frame[..length]).unwrap().unwrap();
        assert_eq!(packet.source_mac, SRC_MAC);
        assert_eq!(packet.destination_mac, DST_MAC);
        assert_eq!(packet.source_ip, SRC_IP);
        assert_eq!(packet.destination_ip, DST_IP);
        assert_eq!((packet.source_port, packet.destination_port), (9000, 9001));
        assert_eq!(packet.payload, b"flx-smoke-udp-ping-01");
    }

    #[test]
    fn rejects_truncated_fragmented_and_corrupt_packets() {
        let (frame, length) = fixture();
        assert_eq!(
            parse_udp_ipv4_frame(&frame[..13]),
            Err(PacketError::Truncated)
        );

        let mut fragmented = frame;
        fragmented[20..22].copy_from_slice(&0x2000u16.to_be_bytes());
        fragmented[24..26].fill(0);
        let checksum = internet_checksum(&fragmented[14..34]);
        write_u16(&mut fragmented, 24, checksum);
        assert_eq!(
            parse_udp_ipv4_frame(&fragmented[..length]),
            Err(PacketError::FragmentedIpv4)
        );

        let mut corrupt = frame;
        corrupt[40] ^= 0x80;
        assert_eq!(
            parse_udp_ipv4_frame(&corrupt[..length]),
            Err(PacketError::InvalidUdpChecksum)
        );
    }

    #[test]
    fn reports_short_output_without_writing_a_partial_frame() {
        assert_eq!(
            build_udp_ipv4_frame(&mut [0u8; 8], SRC_MAC, DST_MAC, SRC_IP, DST_IP, 1, 2, b"x"),
            Err(PacketError::OutputBufferTooSmall)
        );
    }

    use super::{internet_checksum, write_u16};
}
