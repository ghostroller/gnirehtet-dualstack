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

use std::io;

use super::datagram::{DatagramReceiver, ReadAdapter};
use super::ip_packet::{
    update_ipv6_transport_checksum, IpHeader, IpPacket, Ipv6Packet, IPV6_HEADER_LENGTH,
    MAX_IPV6_PACKET_LENGTH,
};
use super::ipv4_header::Ipv4HeaderData;
use super::ipv4_packet::Ipv4Packet;
use super::transport_header::{TransportHeader, TransportHeaderData, TransportHeaderMut};

/// Convert from level 5 to level 3 by appending correct IP and transport headers.
pub struct Packetizer {
    buffer: Box<[u8]>,
    packet_length_limit: usize,
    transport_index: usize,
    payload_index: usize,
    ipv4_header_data: Option<Ipv4HeaderData>,
    transport_header_data: TransportHeaderData,
}

impl Packetizer {
    pub fn new(
        reference_header: &IpHeader<'_>,
        reference_transport_header: &TransportHeader<'_>,
    ) -> Self {
        let (packet_length_limit, transport_index, ipv4_options_length) = match reference_header {
            IpHeader::V4(header) => {
                let length = usize::from(header.header_length());
                (usize::from(u16::MAX), length, length - 20)
            }
            IpHeader::V6(_) => (MAX_IPV6_PACKET_LENGTH, IPV6_HEADER_LENGTH, 0),
        };
        let buffer_length = match reference_transport_header {
            TransportHeader::Udp(_) => {
                // Detect oversize datagrams even when recv truncates. Include
                // room for the host's maximum IPv4 datagram with a 20-byte
                // header when the response header includes IPv4 options.
                packet_length_limit + ipv4_options_length.max(1)
            }
            TransportHeader::Tcp(_) => packet_length_limit,
        };
        let mut buffer = vec![0; buffer_length].into_boxed_slice();
        let ipv4_header_data = match reference_header {
            IpHeader::V4(header) => {
                let mut data = header.data().clone();
                let raw = &mut buffer[..transport_index];
                raw.copy_from_slice(header.raw());
                data.bind_mut(raw).swap_source_and_destination();
                Some(data)
            }
            IpHeader::V6(raw) => {
                buffer[..IPV6_HEADER_LENGTH].copy_from_slice(raw);
                let (source, destination) = buffer[8..IPV6_HEADER_LENGTH].split_at_mut(16);
                source.swap_with_slice(destination);
                None
            }
        };
        let payload_index =
            transport_index + usize::from(reference_transport_header.header_length());
        let mut transport_header_data = reference_transport_header.data_clone();

        {
            let transport_header_raw = &mut buffer[transport_index..payload_index];
            transport_header_raw.copy_from_slice(reference_transport_header.raw());
            let mut transport_header = transport_header_data.bind_mut(transport_header_raw);
            transport_header.swap_source_and_destination();
        }

        Self {
            buffer,
            packet_length_limit,
            transport_index,
            payload_index,
            ipv4_header_data,
            transport_header_data,
        }
    }

    pub fn payload_index(&self) -> usize {
        self.payload_index
    }

    pub fn packetize_empty_payload(&mut self) -> IpPacket<'_> {
        self.build(0)
    }

    pub fn packetize<R: DatagramReceiver>(&mut self, source: &mut R) -> io::Result<IpPacket<'_>> {
        let length = source.recv(&mut self.buffer[self.payload_index..])?;
        if length > self.packet_length_limit - self.payload_index {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "UDP datagram is too long for the response IP header",
            ));
        }
        Ok(self.build(length))
    }

    /// Packetize from stream (`Read`) source.
    ///
    /// `Ok(Some(_))` when packet is available
    /// `Ok(None)` on EOF (read 0 byte)
    /// `Err(_)` on error
    pub fn packetize_read<R: io::Read>(
        &mut self,
        source: &mut R,
        max_chunk_size: Option<usize>,
    ) -> io::Result<Option<IpPacket<'_>>> {
        let mut adapter = ReadAdapter::new(source, max_chunk_size);
        let r = adapter.recv(&mut self.buffer[self.payload_index..self.packet_length_limit])?;
        Ok((r > 0).then(move || self.build(r)))
    }

    pub fn transport_header_mut(&mut self) -> TransportHeaderMut<'_> {
        let raw = &mut self.buffer[self.transport_index..self.payload_index];
        self.transport_header_data.bind_mut(raw)
    }

    fn build(&mut self, payload_length: usize) -> IpPacket<'_> {
        let total_length = self.payload_index + payload_length;
        self.transport_header_mut()
            .set_payload_length(payload_length as u16);
        if let Some(data) = &mut self.ipv4_header_data {
            data.bind_mut(&mut self.buffer[..self.transport_index])
                .set_total_length(total_length as u16);
        } else {
            let ipv6_payload_length = (total_length - IPV6_HEADER_LENGTH) as u16;
            self.buffer[4..6].copy_from_slice(&ipv6_payload_length.to_be_bytes());
            update_ipv6_transport_checksum(&mut self.buffer[..total_length]);
        }
        let mut packet = self.inflate(total_length);
        if let IpPacket::V4(ipv4_packet) = &mut packet {
            ipv4_packet.compute_checksums();
        }
        packet
    }

    pub fn inflate(&mut self, packet_length: usize) -> IpPacket<'_> {
        let raw = &mut self.buffer[..packet_length];
        let transport_data = self.transport_header_data.clone();
        match &self.ipv4_header_data {
            Some(data) => IpPacket::V4(Ipv4Packet::new(raw, data.clone(), transport_data)),
            None => IpPacket::V6(Ipv6Packet::new(raw, transport_data)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay::datagram::tests::MockDatagramSocket;
    use crate::relay::ip_packet::has_valid_ipv6_transport_checksum;
    use byteorder::{BigEndian, WriteBytesExt};
    use std::io;

    fn create_packet() -> Vec<u8> {
        let mut raw = Vec::new();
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
        raw
    }

    #[test]
    fn merge_headers_and_payload() {
        let raw = &mut create_packet()[..];
        let reference_packet = Ipv4Packet::parse(raw);

        let data = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let mut mock = MockDatagramSocket::from_data(&data);

        let ipv4_header = IpHeader::V4(reference_packet.ipv4_header());
        let transport_header = reference_packet.transport_header().unwrap();
        let mut packetizer = Packetizer::new(&ipv4_header, &transport_header);

        let packet = packetizer.packetize(&mut mock).unwrap();
        assert_eq!(36, ipv4_total_length(&packet));
        assert_eq!(data, &packet.raw()[28..36]);
    }

    #[test]
    fn last_packet() {
        let raw = &mut create_packet()[..];
        let reference_packet = Ipv4Packet::parse(raw);

        let data = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let mut mock = MockDatagramSocket::from_data(&data);

        let ipv4_header = IpHeader::V4(reference_packet.ipv4_header());
        let transport_header = reference_packet.transport_header().unwrap();
        let mut packetizer = Packetizer::new(&ipv4_header, &transport_header);

        let packet_length = packetizer.packetize(&mut mock).unwrap().length();
        let packet = packetizer.inflate(packet_length);
        assert_eq!(36, ipv4_total_length(&packet));
        assert_eq!(data, &packet.raw()[28..36]);
    }

    #[test]
    fn packetize_chunks() {
        let raw = &mut create_packet()[..];
        let reference_packet = Ipv4Packet::parse(raw);

        let data = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let mut cursor = io::Cursor::new(&data);

        let ipv4_header = IpHeader::V4(reference_packet.ipv4_header());
        let transport_header = reference_packet.transport_header().unwrap();
        let mut packetizer = Packetizer::new(&ipv4_header, &transport_header);

        {
            let packet = packetizer
                .packetize_read(&mut cursor, Some(2))
                .unwrap()
                .unwrap();
            assert_eq!(30, ipv4_total_length(&packet));
            assert_eq!([0x11, 0x22], packet.payload().unwrap());
        }

        {
            let packet = packetizer
                .packetize_read(&mut cursor, Some(3))
                .unwrap()
                .unwrap();
            assert_eq!(31, ipv4_total_length(&packet));
            assert_eq!([0x33, 0x44, 0x55], packet.payload().unwrap());
        }

        {
            let packet = packetizer
                .packetize_read(&mut cursor, Some(1024))
                .unwrap()
                .unwrap();
            assert_eq!(31, ipv4_total_length(&packet));
            assert_eq!([0x66, 0x77, 0x88], packet.payload().unwrap());
        }
    }

    fn ipv4_total_length(packet: &IpPacket<'_>) -> u16 {
        let IpPacket::V4(packet) = packet else {
            panic!("expected IPv4 packet");
        };
        packet.ipv4_header_data().total_length()
    }

    #[test]
    fn ipv4_options_drop_a_udp_datagram_that_would_exceed_the_ip_size() {
        let mut raw = create_packet();
        raw.splice(20..20, [0; 4]);
        raw[0] = 0x46;
        raw[2..4].copy_from_slice(&36u16.to_be_bytes());
        let reference = Ipv4Packet::parse(&mut raw);
        let ip = IpHeader::V4(reference.ipv4_header());
        let mut packetizer = Packetizer::new(&ip, &reference.transport_header().unwrap());

        let data = vec![0x12; usize::from(u16::MAX) - 20 - 8];
        let mut source = MockDatagramSocket::from_data(&data);
        let error = packetizer.packetize(&mut source).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        let max_payload = &data[..data.len() - 4];
        let mut source = MockDatagramSocket::from_data(max_payload);
        let packet = packetizer.packetize(&mut source).unwrap();
        assert_eq!(packet.length(), usize::from(u16::MAX));
        assert_eq!(ipv4_total_length(&packet), u16::MAX);
        assert_eq!(packet.payload().unwrap(), max_payload);
    }

    fn ipv6_udp_reference() -> [u8; 48] {
        let mut raw = [0; 48];
        raw[0] = 0x60;
        raw[4..6].copy_from_slice(&8u16.to_be_bytes());
        raw[6] = 17;
        raw[7] = 64;
        raw[8..10].copy_from_slice(&[0xfd, 0]); // fd00::2
        raw[23] = 2;
        raw[39] = 1; // ::1
        raw[40..42].copy_from_slice(&12345u16.to_be_bytes());
        raw[42..44].copy_from_slice(&53u16.to_be_bytes());
        raw[44..46].copy_from_slice(&8u16.to_be_bytes());
        update_ipv6_transport_checksum(&mut raw);
        raw
    }

    #[test]
    fn ipv6_maximum_udp_packet() {
        let raw = ipv6_udp_reference();
        let reference = IpPacket::V6(Ipv6Packet::parse(&raw));
        let (ip, transport) = reference.headers();
        let mut packetizer = Packetizer::new(&ip, &transport.unwrap());
        assert_eq!(packetizer.payload_index(), 48);

        let data = vec![0x12; usize::from(u16::MAX) - 8];
        let mut source = MockDatagramSocket::from_data(&data);
        let packet = packetizer.packetize(&mut source).unwrap();
        let (response_ip, response_transport) = packet.headers();
        let response_transport = response_transport.unwrap();
        assert_eq!(response_ip.source(), ip.destination());
        assert_eq!(response_ip.destination(), ip.source());
        assert_eq!(response_transport.source_port(), 53);
        assert_eq!(response_transport.destination_port(), 12345);
        assert_eq!(packet.length(), 65_575);
        assert_eq!(packet.raw()[4..6], [0xff, 0xff]);
        assert_eq!(packet.raw()[44..46], [0xff, 0xff]);
        assert_eq!(packet.payload().unwrap(), data);
        assert!(has_valid_ipv6_transport_checksum(packet.raw()));
    }

    #[test]
    fn ipv6_udp_encodes_a_computed_zero_checksum_as_ffff() {
        let raw = ipv6_udp_reference();
        let reference = IpPacket::V6(Ipv6Packet::parse(&raw));
        let (ip, transport) = reference.headers();
        let mut packetizer = Packetizer::new(&ip, &transport.unwrap());

        // The pseudo-header and UDP header sum to 0x2d97 after folding.
        let mut source = MockDatagramSocket::from_data(&[0xd2, 0x68]);
        let packet = packetizer.packetize(&mut source).unwrap();
        assert_eq!(packet.raw()[46..48], [0xff, 0xff]);
        assert!(has_valid_ipv6_transport_checksum(packet.raw()));
        let mut zeroed = packet.raw().to_vec();
        zeroed[46..48].fill(0);
        assert!(!has_valid_ipv6_transport_checksum(&zeroed));
    }
}
