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

use std::convert::TryInto;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::ipv4_header::{Ipv4Header, Protocol};
use super::ipv4_packet::Ipv4Packet;
use super::transport_header::{TransportHeader, TransportHeaderData};

pub const IPV6_HEADER_LENGTH: usize = 40;
pub const MAX_IPV6_PACKET_LENGTH: usize = IPV6_HEADER_LENGTH + u16::MAX as usize;

pub enum IpHeader<'a> {
    V4(Ipv4Header<'a>),
    V6(&'a [u8]),
}

impl IpHeader<'_> {
    pub fn source(&self) -> IpAddr {
        match self {
            Self::V4(header) => Ipv4Addr::from(header.source()).into(),
            Self::V6(raw) => IpAddr::V6(ipv6_address(&raw[8..24])),
        }
    }

    pub fn destination(&self) -> IpAddr {
        match self {
            Self::V4(header) => Ipv4Addr::from(header.destination()).into(),
            Self::V6(raw) => IpAddr::V6(ipv6_address(&raw[24..40])),
        }
    }

    pub fn protocol(&self) -> Protocol {
        match self {
            Self::V4(header) => header.protocol(),
            Self::V6(raw) => ipv6_protocol(raw[6]),
        }
    }
}

fn ipv6_address(raw: &[u8]) -> Ipv6Addr {
    let octets: [u8; 16] = raw.try_into().unwrap();
    Ipv6Addr::from(octets)
}

pub fn ipv6_protocol(next_header: u8) -> Protocol {
    match next_header {
        6 => Protocol::Tcp,
        17 => Protocol::Udp,
        _ => Protocol::Other,
    }
}

pub enum IpPacket<'a> {
    V4(Ipv4Packet<'a>),
    V6(Ipv6Packet<'a>),
}

impl IpPacket<'_> {
    pub fn headers(&self) -> (IpHeader<'_>, Option<TransportHeader<'_>>) {
        match self {
            Self::V4(packet) => {
                let (header, transport) = packet.headers();
                (IpHeader::V4(header), transport)
            }
            Self::V6(packet) => (
                IpHeader::V6(&packet.raw[..IPV6_HEADER_LENGTH]),
                packet.transport_header(),
            ),
        }
    }

    pub fn is_valid(&self) -> bool {
        match self {
            Self::V4(packet) => packet.is_valid(),
            Self::V6(packet) => packet.transport_header_data.is_some(),
        }
    }

    pub fn payload(&self) -> Option<&[u8]> {
        match self {
            Self::V4(packet) => packet.payload(),
            Self::V6(packet) => packet.payload(),
        }
    }

    pub fn raw(&self) -> &[u8] {
        match self {
            Self::V4(packet) => packet.raw(),
            Self::V6(packet) => packet.raw,
        }
    }

    pub fn length(&self) -> usize {
        self.raw().len()
    }

    pub fn transport_header(&self) -> Option<TransportHeader<'_>> {
        match self {
            Self::V4(packet) => packet.transport_header(),
            Self::V6(packet) => packet.transport_header(),
        }
    }
}

pub struct Ipv6Packet<'a> {
    raw: &'a [u8],
    transport_header_data: Option<TransportHeaderData>,
}

impl<'a> Ipv6Packet<'a> {
    // The stream framer has already checked packet and transport lengths.
    pub fn parse(raw: &'a [u8]) -> Self {
        Self {
            raw,
            transport_header_data: TransportHeaderData::parse(
                ipv6_protocol(raw[6]),
                &raw[IPV6_HEADER_LENGTH..],
            ),
        }
    }

    pub fn new(raw: &'a [u8], transport_header_data: TransportHeaderData) -> Self {
        Self {
            raw,
            transport_header_data: Some(transport_header_data),
        }
    }

    fn transport_header(&self) -> Option<TransportHeader<'_>> {
        self.transport_header_data.as_ref().map(|data| {
            let end = IPV6_HEADER_LENGTH + usize::from(data.header_length());
            data.bind(&self.raw[IPV6_HEADER_LENGTH..end])
        })
    }

    fn payload(&self) -> Option<&[u8]> {
        self.transport_header_data.as_ref().map(|data| {
            let start = IPV6_HEADER_LENGTH + usize::from(data.header_length());
            &self.raw[start..]
        })
    }
}

pub fn has_valid_ipv6_transport_checksum(raw: &[u8]) -> bool {
    let Some(index) = raw.get(6).and_then(|next| ipv6_checksum_index(*next)) else {
        return false;
    };
    let Some(checksum_field) = raw.get(index..index + 2) else {
        return false;
    };
    (raw[6] != 17 || checksum_field != [0, 0]) && ipv6_transport_checksum(raw) == 0
}

pub fn update_ipv6_transport_checksum(raw: &mut [u8]) {
    let index = ipv6_checksum_index(raw[6]).expect("expected IPv6 TCP or UDP packet");
    raw[index..index + 2].fill(0);
    let mut checksum = ipv6_transport_checksum(raw);
    if raw[6] == 17 && checksum == 0 {
        checksum = u16::MAX;
    }
    raw[index..index + 2].copy_from_slice(&checksum.to_be_bytes());
}

fn ipv6_checksum_index(next_header: u8) -> Option<usize> {
    match ipv6_protocol(next_header) {
        Protocol::Tcp => Some(IPV6_HEADER_LENGTH + 16),
        Protocol::Udp => Some(IPV6_HEADER_LENGTH + 6),
        Protocol::Other => None,
    }
}

fn ipv6_transport_checksum(raw: &[u8]) -> u16 {
    let transport = &raw[IPV6_HEADER_LENGTH..];
    // The RFC 8200 pseudo-header contains both addresses, a 32-bit length,
    // and the next header number. This relay handles 16-bit payload lengths.
    let sum = checksum_sum(&raw[8..IPV6_HEADER_LENGTH])
        + transport.len() as u32
        + u32::from(raw[6])
        + checksum_sum(transport);
    finish_checksum(sum)
}

pub fn checksum_sum(bytes: &[u8]) -> u32 {
    let words = bytes.chunks_exact(2);
    let last = words.remainder().first().copied().unwrap_or(0);
    words
        .map(|word| u32::from(u16::from_be_bytes([word[0], word[1]])))
        .sum::<u32>()
        + (u32::from(last) << 8)
}

pub fn finish_checksum(mut sum: u32) -> u16 {
    while sum > u32::from(u16::MAX) {
        sum = (sum & u32::from(u16::MAX)) + (sum >> 16);
    }
    !(sum as u16)
}
