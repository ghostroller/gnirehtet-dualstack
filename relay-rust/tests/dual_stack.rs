use relaylib::{start_relay, IpMode, RelayConfig, RelayHandle};
use std::convert::{TryFrom, TryInto};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, TcpStream, UdpSocket};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(5);
const TCP: u8 = 6;
const UDP: u8 = 17;
const TUN_MTU: usize = 0x4000;
const DEVICE_PORT: u16 = 53000;
const DEVICE_V4: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));
const HOST_V4: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 2, 2));
const DEVICE_V6: IpAddr = IpAddr::V6(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 2));
const HOST_V6: IpAddr = IpAddr::V6(Ipv6Addr::LOCALHOST);

fn open_tunnel(relay: &RelayHandle) -> TcpStream {
    assert_eq!(relay.local_addr().ip(), Ipv4Addr::LOCALHOST);
    let mut tunnel = TcpStream::connect_timeout(&relay.local_addr(), TIMEOUT).unwrap();
    tunnel.set_read_timeout(Some(TIMEOUT)).unwrap();
    tunnel.set_write_timeout(Some(TIMEOUT)).unwrap();
    let mut client_id = [0xff; 4];
    tunnel.read_exact(&mut client_id).unwrap();
    assert_eq!(client_id, [0; 4]);
    tunnel
}

fn dual_stack_relay() -> RelayHandle {
    let relay = start_relay(RelayConfig::new(0).with_ip_mode(IpMode::DualStack)).unwrap();
    assert_eq!(relay.ip_mode(), IpMode::DualStack);
    relay
}

fn stop(relay: RelayHandle) {
    relay.request_stop().unwrap();
    relay.wait().unwrap();
}

#[test]
fn mixed_udp_uses_both_socket_families_and_preserves_maximum_ipv6_datagrams() {
    let relay = dual_stack_relay();
    let mut tunnel = open_tunnel(&relay);
    let (ipv4, ipv6) = bind_udp_pair();
    let port = ipv6.local_addr().unwrap().port();
    let max_payload = vec![0x56; usize::from(u16::MAX) - 8];

    let mut v6_packet = udp_packet(DEVICE_V6, HOST_V6, port, &max_payload);
    assert_eq!(v6_packet.len(), 65_575);
    v6_packet.extend_from_slice(&udp_packet(DEVICE_V4, HOST_V4, port, b"v4 request"));
    tunnel.write_all(&v6_packet[..5]).unwrap();
    tunnel.write_all(&v6_packet[5..]).unwrap();

    let mut received = vec![0; max_payload.len()];
    let (size, peer_v6) = ipv6.recv_from(&mut received).unwrap();
    assert!(peer_v6.is_ipv6());
    assert_eq!(&received[..size], &max_payload);
    let (size, peer_v4) = ipv4.recv_from(&mut received).unwrap();
    assert!(peer_v4.is_ipv4());
    assert_eq!(&received[..size], b"v4 request");

    ipv4.send_to(b"v4 response", peer_v4).unwrap();
    let packet = read_packet(&mut tunnel);
    assert_udp_response(&packet, HOST_V4, DEVICE_V4, port, b"v4 response");

    // Empty, odd and maximum-size responses exercise the receive and checksum boundaries.
    for payload in [&[][..], &b"odd"[..], &max_payload] {
        assert_eq!(ipv6.send_to(payload, peer_v6).unwrap(), payload.len());
        let packet = read_packet(&mut tunnel);
        assert_udp_response(&packet, HOST_V6, DEVICE_V6, port, payload);
    }
    stop(relay);
}

#[test]
fn ipv4_only_ignores_a_complete_ipv6_frame_and_keeps_the_tunnel_in_sync() {
    let relay = start_relay(RelayConfig::new(0)).unwrap();
    assert_eq!(relay.ip_mode(), IpMode::Ipv4Only);
    let mut tunnel = open_tunnel(&relay);
    let (ipv4, ipv6) = bind_udp_pair();
    let port = ipv4.local_addr().unwrap().port();

    let mut packets = udp_packet(DEVICE_V6, HOST_V6, port, b"disabled");
    packets.extend_from_slice(&udp_packet(DEVICE_V4, HOST_V4, port, b"still works"));
    tunnel.write_all(&packets).unwrap();

    let mut received = [0; 64];
    let (size, peer) = ipv4.recv_from(&mut received).unwrap();
    assert_eq!(&received[..size], b"still works");
    ipv4.send_to(b"ipv4 reply", peer).unwrap();
    let packet = read_packet(&mut tunnel);
    assert_udp_response(&packet, HOST_V4, DEVICE_V4, port, b"ipv4 reply");

    ipv6.set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let error = ipv6.recv_from(&mut received).unwrap_err();
    assert!(matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    ));
    stop(relay);
}

#[test]
fn tcp_round_trips_ipv4_and_ipv6_on_the_same_tunnel() {
    let relay = dual_stack_relay();
    let mut tunnel = open_tunnel(&relay);
    let ipv4 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ipv6 = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
    let _ipv4_connection = tcp_exchange(&mut tunnel, &ipv4, DEVICE_V4, HOST_V4);
    let _ipv6_connection = tcp_exchange(&mut tunnel, &ipv6, DEVICE_V6, HOST_V6);
    stop(relay);
}

fn bind_udp_pair() -> (UdpSocket, UdpSocket) {
    // Bind the two families to the same port to exercise flow selection on one tunnel.
    for _ in 0..8 {
        let ipv6 = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
        let port = ipv6.local_addr().unwrap().port();
        match UdpSocket::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(ipv4) => {
                ipv4.set_read_timeout(Some(TIMEOUT)).unwrap();
                ipv6.set_read_timeout(Some(TIMEOUT)).unwrap();
                return (ipv4, ipv6);
            }
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => continue,
            Err(error) => panic!("could not bind an IPv4 socket: {}", error),
        }
    }
    panic!("could not find a port available on both loopback families");
}

fn tcp_exchange(
    tunnel: &mut TcpStream,
    listener: &TcpListener,
    device: IpAddr,
    host: IpAddr,
) -> TcpStream {
    const SYN: u8 = 0x02;
    const ACK: u8 = 0x10;
    const PSH: u8 = 0x08;
    const DEVICE_SEQ: u32 = 127;
    let request = b"client data";
    let (response, window) = if host.is_ipv6() {
        // Exceed both a single TUN packet and the initial advertised window.
        let response = (0..2 * TUN_MTU).map(|index| (index % 251) as u8).collect();
        (response, (TUN_MTU + 7) as u16)
    } else {
        (b"server data".to_vec(), u16::MAX)
    };
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();

    let syn = tcp_segment(port, DEVICE_SEQ, 0, SYN, window, &[]);
    tunnel
        .write_all(&ip_packet(device, host, TCP, syn))
        .unwrap();
    let packet = read_packet(tunnel);
    let syn_ack = assert_tcp_response(&packet, host, device, port);
    assert_eq!(syn_ack[13], SYN | ACK);
    assert_eq!(read_u32(syn_ack, 8), DEVICE_SEQ + 1);
    let server_seq = read_u32(syn_ack, 4).wrapping_add(1);

    let (mut outbound, _) = listener.accept().unwrap();
    outbound.set_nonblocking(false).unwrap();
    outbound.set_read_timeout(Some(TIMEOUT)).unwrap();
    outbound.set_write_timeout(Some(TIMEOUT)).unwrap();
    let data = tcp_segment(port, DEVICE_SEQ + 1, server_seq, ACK | PSH, window, request);
    tunnel
        .write_all(&ip_packet(device, host, TCP, data))
        .unwrap();
    let mut actual = vec![0; request.len()];
    outbound.read_exact(&mut actual).unwrap();
    assert_eq!(actual.as_slice(), request);

    outbound.write_all(&response).unwrap();
    let mut actual = Vec::new();
    let mut acknowledged = 0;
    while actual.len() < response.len() {
        let packet = read_packet(tunnel);
        assert!(packet.len() <= TUN_MTU);
        let tcp = assert_tcp_response(&packet, host, device, port);
        assert_eq!(tcp[13] & ACK, ACK);
        let payload = &tcp[usize::from(tcp[12] >> 4) * 4..];
        if !payload.is_empty() {
            assert_eq!(read_u32(tcp, 8), DEVICE_SEQ + 1 + request.len() as u32);
            assert_eq!(
                read_u32(tcp, 4),
                server_seq.wrapping_add(actual.len() as u32)
            );
            actual.extend_from_slice(payload);
            assert!(actual.len() - acknowledged <= usize::from(window));
            if actual.len() - acknowledged == usize::from(window) && actual.len() < response.len() {
                assert_waiting_for_window(tunnel);
                acknowledged = actual.len();
                let ack = tcp_segment(
                    port,
                    DEVICE_SEQ + 1 + request.len() as u32,
                    server_seq.wrapping_add(acknowledged as u32),
                    ACK,
                    window,
                    &[],
                );
                tunnel
                    .write_all(&ip_packet(device, host, TCP, ack))
                    .unwrap();
            }
        }
    }
    assert_eq!(actual, response);
    outbound
}

fn assert_waiting_for_window(tunnel: &mut TcpStream) {
    tunnel
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let error = tunnel.read(&mut [0]).unwrap_err();
    assert!(matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    ));
    tunnel.set_read_timeout(Some(TIMEOUT)).unwrap();
}

fn udp_packet(source: IpAddr, destination: IpAddr, port: u16, payload: &[u8]) -> Vec<u8> {
    let mut segment = vec![0; 8];
    segment[..2].copy_from_slice(&DEVICE_PORT.to_be_bytes());
    segment[2..4].copy_from_slice(&port.to_be_bytes());
    segment[4..6].copy_from_slice(&u16::try_from(8 + payload.len()).unwrap().to_be_bytes());
    segment.extend_from_slice(payload);
    ip_packet(source, destination, UDP, segment)
}

fn tcp_segment(
    port: u16,
    sequence: u32,
    acknowledgment: u32,
    flags: u8,
    window: u16,
    data: &[u8],
) -> Vec<u8> {
    let mut segment = vec![0; 20];
    segment[..2].copy_from_slice(&DEVICE_PORT.to_be_bytes());
    segment[2..4].copy_from_slice(&port.to_be_bytes());
    segment[4..8].copy_from_slice(&sequence.to_be_bytes());
    segment[8..12].copy_from_slice(&acknowledgment.to_be_bytes());
    segment[12] = 0x50;
    segment[13] = flags;
    segment[14..16].copy_from_slice(&window.to_be_bytes());
    segment.extend_from_slice(data);
    segment
}

fn ip_packet(source: IpAddr, destination: IpAddr, protocol: u8, mut segment: Vec<u8>) -> Vec<u8> {
    let mut header = match (source, destination) {
        (IpAddr::V4(source), IpAddr::V4(destination)) => {
            let mut header = vec![0; 20];
            header[0] = 0x45;
            header[2..4].copy_from_slice(&u16::try_from(20 + segment.len()).unwrap().to_be_bytes());
            header[8] = 64;
            header[9] = protocol;
            header[12..16].copy_from_slice(&source.octets());
            header[16..20].copy_from_slice(&destination.octets());
            let checksum = internet_checksum(&header);
            header[10..12].copy_from_slice(&checksum.to_be_bytes());
            header
        }
        (IpAddr::V6(source), IpAddr::V6(destination)) => {
            let mut header = vec![0; 40];
            header[0] = 0x60;
            header[4..6].copy_from_slice(&u16::try_from(segment.len()).unwrap().to_be_bytes());
            header[6] = protocol;
            header[7] = 64;
            header[8..24].copy_from_slice(&source.octets());
            header[24..40].copy_from_slice(&destination.octets());
            header
        }
        _ => panic!("the IP version of the two addresses must match"),
    };
    let checksum = transport_checksum(source, destination, protocol, &segment);
    match protocol {
        TCP => segment[16..18].copy_from_slice(&checksum.to_be_bytes()),
        UDP => segment[6..8]
            .copy_from_slice(&if checksum == 0 { u16::MAX } else { checksum }.to_be_bytes()),
        _ => unreachable!(),
    }
    header.extend_from_slice(&segment);
    header
}

fn read_packet(tunnel: &mut TcpStream) -> Vec<u8> {
    let mut packet = vec![0; 6];
    tunnel.read_exact(&mut packet).unwrap();
    let length = match packet[0] >> 4 {
        4 => usize::from(read_u16(&packet, 2)),
        6 => 40 + usize::from(read_u16(&packet, 4)),
        version => panic!("unexpected IP version {}", version),
    };
    packet.resize(length, 0);
    tunnel.read_exact(&mut packet[6..]).unwrap();
    packet
}

fn assert_udp_response(packet: &[u8], source: IpAddr, destination: IpAddr, port: u16, data: &[u8]) {
    let udp = assert_response(packet, source, destination, UDP, port);
    assert_eq!(usize::from(read_u16(udp, 4)), udp.len());
    assert_eq!(&udp[8..], data);
    if source.is_ipv6() {
        assert_ne!(read_u16(udp, 6), 0);
        assert_eq!(transport_checksum(source, destination, UDP, udp), 0);
    } else {
        assert_eq!(read_u16(udp, 6), 0);
    }
}

fn assert_tcp_response(packet: &[u8], source: IpAddr, destination: IpAddr, port: u16) -> &[u8] {
    let tcp = assert_response(packet, source, destination, TCP, port);
    assert_eq!(transport_checksum(source, destination, TCP, tcp), 0);
    tcp
}

fn assert_response(
    packet: &[u8],
    source: IpAddr,
    destination: IpAddr,
    protocol: u8,
    port: u16,
) -> &[u8] {
    let header_len = match (source, destination) {
        (IpAddr::V4(source), IpAddr::V4(destination)) => {
            assert_eq!(packet[0], 0x45);
            assert_eq!(packet[9], protocol);
            assert_eq!(&packet[12..16], &source.octets());
            assert_eq!(&packet[16..20], &destination.octets());
            assert_eq!(internet_checksum(&packet[..20]), 0);
            20
        }
        (IpAddr::V6(source), IpAddr::V6(destination)) => {
            assert_eq!(packet[0] >> 4, 6);
            assert_eq!(packet[6], protocol);
            assert_eq!(&packet[8..24], &source.octets());
            assert_eq!(&packet[24..40], &destination.octets());
            40
        }
        _ => unreachable!(),
    };
    let segment = &packet[header_len..];
    assert_eq!(read_u16(segment, 0), port);
    assert_eq!(read_u16(segment, 2), DEVICE_PORT);
    segment
}

fn transport_checksum(source: IpAddr, destination: IpAddr, protocol: u8, segment: &[u8]) -> u16 {
    let mut pseudo = Vec::new();
    match (source, destination) {
        (IpAddr::V4(source), IpAddr::V4(destination)) => {
            pseudo.extend_from_slice(&source.octets());
            pseudo.extend_from_slice(&destination.octets());
            pseudo.extend_from_slice(&[0, protocol]);
            pseudo.extend_from_slice(&u16::try_from(segment.len()).unwrap().to_be_bytes());
        }
        (IpAddr::V6(source), IpAddr::V6(destination)) => {
            pseudo.extend_from_slice(&source.octets());
            pseudo.extend_from_slice(&destination.octets());
            pseudo.extend_from_slice(&u32::try_from(segment.len()).unwrap().to_be_bytes());
            pseudo.extend_from_slice(&[0, 0, 0, protocol]);
        }
        _ => unreachable!(),
    }
    pseudo.extend_from_slice(segment);
    internet_checksum(&pseudo)
}

fn internet_checksum(bytes: &[u8]) -> u16 {
    let mut sum = 0u32;
    for (index, byte) in bytes.iter().enumerate() {
        let shift = if index % 2 == 0 { 8 } else { 0 };
        sum += u32::from(*byte) << shift;
    }
    while sum > u32::from(u16::MAX) {
        sum = (sum >> 16) + (sum & u32::from(u16::MAX));
    }
    !(sum as u16)
}

fn read_u16(bytes: &[u8], start: usize) -> u16 {
    u16::from_be_bytes(bytes[start..start + 2].try_into().unwrap())
}

fn read_u32(bytes: &[u8], start: usize) -> u32 {
    u32::from_be_bytes(bytes[start..start + 4].try_into().unwrap())
}
