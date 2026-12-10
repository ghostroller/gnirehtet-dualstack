/*
 * Copyright (C) 2017 Genymobile
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

use super::byte_buffer::ByteBuffer;
use super::ip_packet::{
    has_valid_ipv6_transport_checksum, IpPacket, Ipv6Packet, IPV6_HEADER_LENGTH,
    MAX_IPV6_PACKET_LENGTH,
};
use super::ipv4_header::peek_version_length;
use super::ipv4_packet::Ipv4Packet;
use crate::IpMode;
use std::io;

pub struct IpPacketBuffer {
    buf: ByteBuffer,
}

impl IpPacketBuffer {
    pub fn new() -> Self {
        Self {
            buf: ByteBuffer::new(MAX_IPV6_PACKET_LENGTH),
        }
    }

    pub fn read_from<R: io::Read>(&mut self, source: &mut R) -> io::Result<bool> {
        self.buf.read_from(source)
    }

    /// A TCP read may span portions of several packets. Use only the IP length
    /// field for framing and widen the IPv6 payload length before adding 40.
    pub fn front_len(&self) -> io::Result<Option<usize>> {
        let data = self.buf.peek();
        let length = match data.first().map(|byte| byte >> 4) {
            None => return Ok(None),
            Some(4) if data.len() >= 4 => {
                let (_, length) = peek_version_length(data).unwrap();
                let length = usize::from(length);
                if length < 20 {
                    return Err(invalid_frame(
                        "IPv4 total length is shorter than its fixed header",
                    ));
                }
                length
            }
            Some(6) if data.len() >= IPV6_HEADER_LENGTH => {
                let payload_length = read_u16(&data[4..6]);
                if payload_length == 0 && data[6] == 0 {
                    // Hop-by-Hop may carry a Jumbo Payload option. The fixed
                    // header cannot tell us where the following frame begins.
                    return Err(invalid_frame("IPv6 jumbograms are unsupported"));
                }
                IPV6_HEADER_LENGTH + payload_length
            }
            Some(4 | 6) => return Ok(None),
            Some(_) => return Err(invalid_frame("unknown IP version in tunnel")),
        };
        Ok((length <= data.len()).then_some(length))
    }

    /// Return a supported TCP/UDP packet. A complete unsupported or malformed
    /// frame can be discarded without affecting the next packet.
    pub fn packet(&mut self, length: usize, ip_mode: IpMode) -> Option<IpPacket<'_>> {
        let raw = &mut self.buf.peek_mut()[..length];
        if raw[0] >> 4 == 4 {
            let header_len = usize::from(raw[0] & 0x0f) * 4;
            let fragmented = read_u16(&raw[6..8]) & 0x3fff != 0;
            if header_len < 20 || fragmented || !valid_transport(raw.get(header_len..)?, raw[9]) {
                return None;
            }
            Some(IpPacket::V4(Ipv4Packet::parse(raw)))
        } else {
            if ip_mode == IpMode::Ipv4Only
                || !valid_transport(&raw[IPV6_HEADER_LENGTH..], raw[6])
                || !has_valid_ipv6_transport_checksum(raw)
            {
                return None;
            }
            Some(IpPacket::V6(Ipv6Packet::parse(raw)))
        }
    }

    pub fn consume(&mut self, length: usize) {
        self.buf.consume(length);
    }
}

fn read_u16(bytes: &[u8]) -> usize {
    usize::from(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn valid_transport(raw: &[u8], protocol: u8) -> bool {
    match protocol {
        6 if raw.len() >= 20 => {
            let header_len = usize::from(raw[12] >> 4) * 4;
            (20..=raw.len()).contains(&header_len)
        }
        17 if raw.len() >= 8 => read_u16(&raw[4..6]) == raw.len(),
        _ => false,
    }
}

fn invalid_frame(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay::ipv4_header::Protocol;
    use crate::relay::transport_header::TransportHeaderData;
    use byteorder::{BigEndian, WriteBytesExt};
    use std::io;

    fn front_v4(buffer: &mut IpPacketBuffer) -> Option<Ipv4Packet<'_>> {
        let length = buffer.front_len().unwrap()?;
        match buffer.packet(length, IpMode::Ipv4Only) {
            Some(IpPacket::V4(packet)) => Some(packet),
            _ => panic!("expected an IPv4 packet"),
        }
    }

    fn consume_front(buffer: &mut IpPacketBuffer) {
        buffer.consume(buffer.front_len().unwrap().unwrap());
    }

    fn create_packet() -> Vec<u8> {
        let mut raw = Vec::new();
        write_packet_to(&mut raw);
        raw
    }

    fn write_packet_to(raw: &mut Vec<u8>) {
        raw.write_u8(4u8 << 4 | 5).unwrap();
        raw.write_u8(0).unwrap(); // ToS
        raw.write_u16::<BigEndian>(32).unwrap(); // total length 20 + 8 + 4
        raw.write_u32::<BigEndian>(0).unwrap(); // id_flags_fragment_offset
        raw.write_u8(0).unwrap(); // TTL
        raw.write_u8(17).unwrap(); // protocol (UDP)
        raw.write_u16::<BigEndian>(0).unwrap(); // checksum
        raw.write_u32::<BigEndian>(0x12345678).unwrap(); // source address
        raw.write_u32::<BigEndian>(0x42424242).unwrap(); // destination address

        raw.write_u16::<BigEndian>(1234).unwrap(); // source port
        raw.write_u16::<BigEndian>(5678).unwrap(); // destination port
        raw.write_u16::<BigEndian>(12).unwrap(); // length
        raw.write_u16::<BigEndian>(0).unwrap(); // checksum

        raw.write_u32::<BigEndian>(0x11223344).unwrap(); // payload
    }

    fn write_another_packet_to(raw: &mut Vec<u8>) {
        raw.write_u8(4u8 << 4 | 5).unwrap();
        raw.write_u8(0).unwrap(); // ToS
        raw.write_u16::<BigEndian>(29).unwrap(); // total length 20 + 8 + 1
        raw.write_u32::<BigEndian>(0).unwrap(); // id_flags_fragment_offset
        raw.write_u8(0).unwrap(); // TTL
        raw.write_u8(17).unwrap(); // protocol (UDP)
        raw.write_u16::<BigEndian>(0).unwrap(); // checksum
        raw.write_u32::<BigEndian>(0x11111111).unwrap(); // source address
        raw.write_u32::<BigEndian>(0x22222222).unwrap(); // destination address

        raw.write_u16::<BigEndian>(1111).unwrap(); // source port
        raw.write_u16::<BigEndian>(2222).unwrap(); // destination port
        raw.write_u16::<BigEndian>(9).unwrap(); // length
        raw.write_u16::<BigEndian>(0).unwrap(); // checksum

        raw.write_u8(0x99).unwrap(); // payload
    }

    fn check_packet_headers(ipv4_packet: &Ipv4Packet) {
        let ipv4_header = ipv4_packet.ipv4_header();
        assert_eq!(20, ipv4_header.header_length());
        assert_eq!(32, ipv4_header.total_length());
        assert_eq!(Protocol::Udp, ipv4_header.protocol());
        assert_eq!(0x12345678, ipv4_header.source());
        assert_eq!(0x42424242, ipv4_header.destination());

        if let Some(&TransportHeaderData::Udp(ref udp_header)) = ipv4_packet.transport_header_data()
        {
            assert_eq!(1234, udp_header.source_port());
            assert_eq!(5678, udp_header.destination_port());
        } else {
            panic!("No UDP transport header");
        }
    }

    fn check_another_packet_headers(ipv4_packet: &Ipv4Packet) {
        let ipv4_header = ipv4_packet.ipv4_header();
        assert_eq!(20, ipv4_header.header_length());
        assert_eq!(29, ipv4_header.total_length());
        assert_eq!(Protocol::Udp, ipv4_header.protocol());
        assert_eq!(0x11111111, ipv4_header.source());
        assert_eq!(0x22222222, ipv4_header.destination());

        if let Some(&TransportHeaderData::Udp(ref udp_header)) = ipv4_packet.transport_header_data()
        {
            assert_eq!(1111, udp_header.source_port());
            assert_eq!(2222, udp_header.destination_port());
        } else {
            panic!("No UDP transport header");
        }
    }

    #[test]
    fn parse_ipv4_packet_buffer() {
        let raw = create_packet();
        let mut packet_buffer = IpPacketBuffer::new();

        let mut cursor = io::Cursor::new(raw);
        packet_buffer.read_from(&mut cursor).unwrap();

        let packet = front_v4(&mut packet_buffer).unwrap();
        check_packet_headers(&packet);
    }

    #[test]
    fn parse_fragmented_ipv4_packet_buffer() {
        let raw = create_packet();
        let mut packet_buffer = IpPacketBuffer::new();

        let mut cursor = io::Cursor::new(&raw[..14]);
        packet_buffer.read_from(&mut cursor).unwrap();

        assert!(front_v4(&mut packet_buffer).is_none());

        let mut cursor = io::Cursor::new(&raw[14..]);
        packet_buffer.read_from(&mut cursor).unwrap();

        let packet = front_v4(&mut packet_buffer).unwrap();
        check_packet_headers(&packet);
    }

    fn create_multi_packets() -> Vec<u8> {
        let mut raw = Vec::new();
        write_packet_to(&mut raw);
        write_another_packet_to(&mut raw);
        write_packet_to(&mut raw);
        raw
    }

    #[test]
    fn parse_multi_packets() {
        let raw = create_multi_packets();
        let mut packet_buffer = IpPacketBuffer::new();

        let mut cursor = io::Cursor::new(raw);
        packet_buffer.read_from(&mut cursor).unwrap();

        check_packet_headers(&front_v4(&mut packet_buffer).unwrap());
        consume_front(&mut packet_buffer);
        check_another_packet_headers(&front_v4(&mut packet_buffer).unwrap());
        consume_front(&mut packet_buffer);
        check_packet_headers(&front_v4(&mut packet_buffer).unwrap());
        consume_front(&mut packet_buffer);

        assert!(front_v4(&mut packet_buffer).is_none());
    }

    #[test]
    fn drops_invalid_ipv6_transport_without_reading_the_next_frame() {
        let mut raw = vec![0; IPV6_HEADER_LENGTH + 20];
        raw[0] = 0x60;
        raw[5] = 20;
        raw[6] = 6;
        raw[IPV6_HEADER_LENGTH + 12] = 0xf0;
        write_packet_to(&mut raw);
        let mut buffer = IpPacketBuffer::new();
        buffer.read_from(&mut raw.as_slice()).unwrap();

        let length = buffer.front_len().unwrap().unwrap();
        assert_eq!(length, IPV6_HEADER_LENGTH + 20);
        assert!(buffer.packet(length, IpMode::DualStack).is_none());
        buffer.consume(length);
        check_packet_headers(&front_v4(&mut buffer).unwrap());
    }

    #[test]
    fn rejects_unknown_version_and_ipv6_jumbograms() {
        let mut jumbo = vec![0; IPV6_HEADER_LENGTH];
        jumbo[0] = 0x60;
        for raw in [&[0xf0][..], jumbo.as_slice()] {
            let mut buffer = IpPacketBuffer::new();
            buffer.read_from(&mut &*raw).unwrap();
            assert_eq!(
                buffer.front_len().unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
}
