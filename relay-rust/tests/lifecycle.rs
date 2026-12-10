use relaylib::{start_relay, RelayConfig, RelayHandle};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);

fn stop_and_wait(relay: RelayHandle) {
    relay.request_stop().unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while !relay.is_finished() {
        assert!(Instant::now() < deadline, "relay failed to stop");
        thread::sleep(Duration::from_millis(1));
    }
    relay.request_stop().unwrap();
    relay.wait().unwrap();
}

fn expect_disconnect(stream: &mut TcpStream) {
    match stream.read(&mut [0]) {
        Ok(0) => (),
        Err(error)
            if error.kind() == io::ErrorKind::ConnectionReset
                || error.kind() == io::ErrorKind::ConnectionAborted => {}
        result => panic!("expected the relay to close the stream, got {:?}", result),
    }
}

#[test]
fn bind_reports_the_actual_address_and_rejects_a_conflict() {
    let relay = start_relay(RelayConfig::new(0)).unwrap();
    let addr = relay.local_addr();
    assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
    assert_ne!(addr.port(), 0);
    assert!(!relay.is_finished());

    let duplicate = start_relay(RelayConfig::new(addr.port()));
    let error = duplicate.err().expect("the relay address is already bound");
    assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
    stop_and_wait(relay);
}

#[test]
fn wakes_an_idle_relay_and_reuses_its_port() {
    let relay = start_relay(RelayConfig::new(0)).unwrap();
    let port = relay.local_addr().port();

    // Give the worker a chance to enter its poll with no network events.
    thread::sleep(Duration::from_millis(50));
    stop_and_wait(relay);

    let relay = start_relay(RelayConfig::new(port)).unwrap();
    assert_eq!(relay.local_addr().port(), port);
    stop_and_wait(relay);
}

#[test]
fn closes_an_active_tunnel_and_its_outbound_tcp_stream() {
    let relay = start_relay(RelayConfig::new(0)).unwrap();
    let addr = relay.local_addr();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();

    let mut tunnel = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
    tunnel.set_read_timeout(Some(TIMEOUT)).unwrap();
    tunnel.set_write_timeout(Some(TIMEOUT)).unwrap();
    let mut client_id = [0xff; 4];
    tunnel.read_exact(&mut client_id).unwrap();
    assert_eq!(u32::from_be_bytes(client_id), 0);

    // The Android-side IPv4 SYN opens a real outbound TCP connection on the host.
    tunnel
        .write_all(&ipv4_syn_to_host(listener.local_addr().unwrap().port()))
        .unwrap();
    let mut syn_ack = [0; 40];
    tunnel.read_exact(&mut syn_ack).unwrap();
    assert_eq!(&syn_ack[..1], &[0x45]);
    assert_eq!(u16::from_be_bytes([syn_ack[2], syn_ack[3]]), 40);
    assert_eq!(syn_ack[33] & 0x12, 0x12);

    let (mut outbound, _) = listener.accept().unwrap();
    outbound.set_read_timeout(Some(TIMEOUT)).unwrap();
    stop_and_wait(relay);
    expect_disconnect(&mut tunnel);
    expect_disconnect(&mut outbound);

    let relay = start_relay(RelayConfig::new(addr.port())).unwrap();
    stop_and_wait(relay);
}

#[test]
fn can_stop_immediately_after_start_repeatedly_on_the_same_port() {
    let mut port = 0;
    for _ in 0..32 {
        let relay = start_relay(RelayConfig::new(port)).unwrap();
        port = relay.local_addr().port();
        stop_and_wait(relay);
    }
}

fn ipv4_syn_to_host(port: u16) -> [u8; 40] {
    let mut packet = [0; 40];
    packet[0] = 0x45; // IPv4, five words in the IP header
    packet[2..4].copy_from_slice(&40u16.to_be_bytes());
    packet[8] = 64; // TTL
    packet[9] = 6; // TCP
    packet[12..16].copy_from_slice(&[10, 0, 0, 2]);
    packet[16..20].copy_from_slice(&[10, 0, 2, 2]); // Relay's host loopback mapping
    packet[20..22].copy_from_slice(&53000u16.to_be_bytes());
    packet[22..24].copy_from_slice(&port.to_be_bytes());
    packet[32] = 0x50; // Five words in the TCP header
    packet[33] = 0x02; // SYN
    packet[34..36].copy_from_slice(&u16::MAX.to_be_bytes());

    let ip_checksum = checksum(&packet[..20]);
    packet[10..12].copy_from_slice(&ip_checksum.to_be_bytes());
    let mut pseudo_header_and_tcp = [0; 32];
    pseudo_header_and_tcp[..8].copy_from_slice(&packet[12..20]);
    pseudo_header_and_tcp[9] = 6;
    pseudo_header_and_tcp[11] = 20;
    pseudo_header_and_tcp[12..].copy_from_slice(&packet[20..]);
    let tcp_checksum = checksum(&pseudo_header_and_tcp);
    packet[36..38].copy_from_slice(&tcp_checksum.to_be_bytes());
    packet
}

fn checksum(bytes: &[u8]) -> u16 {
    let mut sum: u32 = bytes
        .chunks_exact(2)
        .map(|word| u32::from(u16::from_be_bytes([word[0], word[1]])))
        .sum();
    while sum > u32::from(u16::MAX) {
        sum = (sum >> 16) + (sum & u32::from(u16::MAX));
    }
    !(sum as u16)
}
