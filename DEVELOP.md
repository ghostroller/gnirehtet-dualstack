# Gnirehtet development

## Repository layout

The Rust package in [relay-rust/](relay-rust/) exposes the `relaylib`
library and the `gnirehtet` binary. Build and test it through Cargo as
shown in [README.md](README.md).

The optional [app/](app/) module preserves the upstream IPv4 Android client
and its tunnel packet-framing tests for compatibility checks with the
standalone CLI. It has a separate Gradle build. With JDK 8, Android SDK
Platform 28, and SDK Build Tools 28.0.3 installed, run
`./gradlew :app:assembleDebug :app:testDebugUnitTest` (on Windows,
`.\gradlew.bat :app:assembleDebug :app:testDebugUnitTest`). The debug APK
is under `app/build/outputs/apk/debug/`. The Android USB Tray project has
its own APK and session setup.

## Use a Cargo Git dependency

Cargo locates the nested manifest when resolving the package from Git. In a
consuming project, pin a published, reviewed commit of the fork with `rev`
and use GitHub's SSH URL. Replace `<published-commit-sha>` after the changes
are published.

```toml
[dependencies]
relaylib = { package = "gnirehtet", git = "ssh://git@github.com/ghostroller/gnirehtet-dualstack.git", rev = "<published-commit-sha>" }
```

The upstream `v2.5.1` tag is the build and protocol baseline. To reproduce
the baseline as a dependency, use this entry. It exposes the original blocking
`relay(port)` API.

```toml
[dependencies]
relaylib = { package = "gnirehtet", git = "ssh://git@github.com/Genymobile/gnirehtet.git", tag = "v2.5.1" }
```

## Embed in Android USB Tray

The Tray can store a `RelayHandle` in `ReverseSession` in
`src/network/reverse.rs`. `start_relay` returns only after the relay has bound
and registered its listener. Use `local_addr().port()` to build the
`tcp:PORT` target for `adb reverse --no-rebind`. This works with a fixed
port or an OS-assigned port (`RelayConfig::new(0)`). The Tray's ADB mapping
and APK control calls establish the VPN session.

```rust
use relaylib::{start_relay, IpMode, RelayConfig, RelayHandle};
use std::io;

fn start_session_relay(
    port: u16,
    apk_supports_dual_stack: bool,
    host_has_ipv6_tcp_and_udp: bool,
) -> io::Result<RelayHandle> {
    let ipv4 = RelayConfig::new(port);
    if apk_supports_dual_stack && host_has_ipv6_tcp_and_udp {
        match start_relay(ipv4.with_ip_mode(IpMode::DualStack)) {
            Err(err) if err.kind() == io::ErrorKind::Unsupported => {
                eprintln!("Local IPv6 sockets unavailable, using IPv4: {err}");
            }
            result => return result,
        }
    }
    start_relay(ipv4)
}

fn collect_relay_exit(relay: &mut Option<RelayHandle>) -> Option<io::Result<()>> {
    if relay.as_ref()?.is_finished() {
        relay.take().map(RelayHandle::wait)
    } else {
        None
    }
}

fn stop_session_relay(relay: RelayHandle) -> io::Result<()> {
    relay.request_stop()?;
    relay.wait()
}
```

`start_relay` returns startup failures such as `AddrInUse`. Use
`collect_relay_exit` from the Tray's existing relay status check to collect
the worker's result and apply the session's recovery policy. Fatal event-loop
errors surface in `wait()`. Individual flow failures are handled within the
relay. The host owns logging and signals. `stop_handle()` gives the host a
cloneable stop request for use from another thread. Dropping the session's
handle requests shutdown asynchronously. Call `wait()` after requesting
shutdown when the next session needs to reuse the listener's port.

### Enable IPv6 for a Tray session

Use `IpMode::DualStack` only after the following are true.

1. The exact signed APK installed on this device supports IPv6 tunnel framing
   and an explicit dual-stack session mode. The current Tray APK routes and
   forwards IPv4.
2. The computer has usable IPv6 egress. Check an IPv6 TCP application exchange
   and a UDP request and response with suitable external endpoints on the
   network in use. The relay's local socket check covers the host's socket
   API on loopback.
3. `start_relay` succeeds in dual-stack mode. It checks local IPv6 TCP and UDP
   socket support and returns `Unsupported` if that check fails. Use the
   returned `RelayHandle::ip_mode()` to choose the matching APK session mode
   before the VPN installs its routes.

The APK needs an IPv6 TUN address (for example `fd00::2/128`), a route for the
IPv6 traffic it should capture (`::/0` for a full tunnel), and DNS servers
reachable over the enabled routes. Its uplink must pass both IP versions.
Its downlink must split both versions into complete IP packets before writing
to TUN. ADB reverse uses the relay's IPv4 loopback TCP listener. The four-byte
handshake confirms tunnel connectivity. The Tray selects IP mode through its
session controls.

If the APK or egress check fails, or local IPv6 sockets are unavailable, use
the IPv4 relay and start the APK with IPv4-only VPN settings. Report other
startup failures to the user through the Tray's session status. For an active
dual-stack session that loses IPv6 egress, stop the tunnel and relay, wait for
the relay, and create a matching IPv4-only session. Recreating the VPN removes
the IPv6 route that the APK installed.

## Tunnel protocol

Android's VPN service passes raw IP packets to and from the TUN interface.
The upstream client connects to the local abstract socket `gnirehtet`,
which ADB maps to the relay's TCP listener on the computer. For example,
for a relay listening on port 31416:

```sh
adb reverse localabstract:gnirehtet tcp:31416
```

The relay writes an unsigned 32-bit big-endian client ID immediately after
accepting a connection. The Android client consumes these four bytes before
it treats the tunnel as connected. The ID is a per-listener counter.

Each end then sends raw IP packets over the TCP stream. The high nibble of
the first byte selects the version. IPv4 uses the total-length field. IPv6
uses the payload-length field plus its 40-byte fixed header. A TCP read can
return multiple packets or just part of one. IPv4 mode consumes complete IPv6
frames and drops them, so subsequent IPv4 frames retain their boundaries.
The [Rust relay client](relay-rust/src/relay/client.rs) handles both families.
The optional [upstream Android framer](app/src/main/java/com/genymobile/gnirehtet/IPPacketOutputStream.java)
handles IPv4.

## Relay data path

The [relay](relay-rust/src/relay/relay.rs) runs a single event loop backed
by a [socket poller](relay-rust/src/relay/selector.rs). A router belongs
to each tunnel client. It identifies flows by transport protocol and source
and destination addresses and ports. For each flow, the relay opens an
ordinary host socket and uses the [packetizer](relay-rust/src/relay/packetizer.rs)
to build packets for the Android device.

UDP preserves datagram boundaries and idle UDP flows expire. The relay
implements the device-side TCP exchange and relies on the operating
system for TCP on the external socket. For network-to-device TCP data it
applies backpressure when the tunnel buffer is full or the device's TCP
window closes.

Dual-stack mode forwards basic unicast IPv6 TCP and UDP through the host's
IPv6 sockets. It validates incoming IPv6 TCP and UDP checksums and fills the
checksum on replies using the IPv6 pseudo-header. IPv6 UDP requires a nonzero
checksum field, so a computed zero on a reply is sent as `0xffff`. IPv6
extension headers (including atomic fragments), ICMPv6, and jumbograms are
unsupported. The relay drops traffic to unspecified, multicast, link-local,
and IPv4-mapped IPv6 destinations. Fragmented IPv4 packets are also dropped.
IP reassembly and ICMPv6 Packet Too Big signaling are outside this scope.
The IPv6 design follows the mixed-family tunnel framing and host socket
forwarding described by Jelson Rodrigues in
[Genymobile PR #609](https://github.com/Genymobile/gnirehtet/pull/609).

The ordinary packet size limit is 65,535 bytes for IPv4 and 65,575 bytes
for IPv6, including the IP header. At those limits UDP can carry 65,507
bytes with a minimal IPv4 header or 65,527 bytes with the fixed IPv6 header.
TCP replies fit within the Android TUN MTU of 16,384 bytes. The tunnel can
frame UDP packets larger than that MTU, so large UDP datagrams also need
device-level verification.

The Cargo suite exercises loopback sockets and synthetic Android packets. A
device run is still required to verify VPN authorization, ADB reverse across
disconnect and reconnect, matching APK mode, external IPv6 TCP and UDP or
DNS, and recreation of the VPN in IPv4-only mode on a network with no IPv6
egress.
