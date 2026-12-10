# Gnirehtet Rust relay

Gnirehtet lets an Android device use a computer's network over USB and ADB.
This fork maintains the Rust relay for independent use and for embedding in
Android USB Tray. The relay translates the Android VPN's TCP and UDP packets
into ordinary sockets on the computer. IPv4 is enabled by default. An
embedding host can opt into dual-stack forwarding after verifying both the
APK and the computer's IPv6 connectivity.

## Build and test

Install Rust and Cargo, then run these commands from the repository root.

```sh
cargo build --locked --release --manifest-path relay-rust/Cargo.toml
cargo test --locked --manifest-path relay-rust/Cargo.toml
cargo fmt --manifest-path relay-rust/Cargo.toml -- --check
```

The executable is `relay-rust/target/release/gnirehtet` on Linux and macOS
and `relay-rust\target\release\gnirehtet.exe` on Windows. Running the
relay alone requires neither an Android SDK nor an APK.

## Run the relay

```sh
cargo run --locked --release --manifest-path relay-rust/Cargo.toml -- relay -p 31416
```

The relay listens on the computer's IPv4 loopback. Android USB Tray controls
its own APK, ADB reverse mapping, and VPN session. The standalone CLI forwards
IPv4 and prints `Relay server started` when the listener is ready. A smoke
check can connect a TCP client to the listening port and read the relay's
four-byte big-endian client ID. The first client of a fresh relay receives
ID zero. Press Ctrl+C to stop the relay.

## Use the standalone CLI with the upstream APK

Obtain the original `gnirehtet.apk` from an upstream Rust release or build
the optional Android reference app as described in [DEVELOP.md](DEVELOP.md).
Install [Android SDK platform-tools](https://developer.android.com/tools/releases/platform-tools)
and enable USB debugging on the device. The desktop CLI reads `adb` from PATH
and `gnirehtet.apk` from the current directory by default. Set `ADB` or
`GNIREHTET_APK` to supply either path explicitly.

Run `gnirehtet run` to install and start the upstream client and relay for
one device. Accept the Android VPN permission prompt on first use. Press
Ctrl+C to stop. Run `gnirehtet` without arguments to list commands.

For separate control of the relay and client, leave `gnirehtet relay`
running and call `gnirehtet install`, `gnirehtet start`, or
`gnirehtet stop` from a second terminal. Supply the device serial for the
ADB commands when multiple devices are attached.

## Embed the relay

`relaylib` exposes the bound address, reports startup and worker failures, and
lets the host request shutdown and join the worker thread. See the
[Cargo Git dependency](DEVELOP.md#use-a-cargo-git-dependency) and
[Android USB Tray integration](DEVELOP.md#embed-in-android-usb-tray).

## License

Copyright (C) 2017 Genymobile. This fork is based on
[Genymobile/gnirehtet v2.5.1](https://github.com/Genymobile/gnirehtet/releases/tag/v2.5.1)
and distributed under the [Apache License, Version 2.0](LICENSE).
