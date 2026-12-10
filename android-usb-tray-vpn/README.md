# Android USB Tray VPN

This Android companion lets [Android USB Tray](https://github.com/ghostroller/android-usb-tray) share the computer's internet connection with the phone. It uses its own package ID, `io.github.ghostroller.androidusbtray.vpn`, and the Tray's session control protocol. The app in [`app/`](../app/) is the upstream reference client for standalone CLI usage.

The first connection requires Android VPN consent. The companion uses IPv4 unless the Tray explicitly prepares a dual-stack session with a compatible relay and usable IPv6 egress.

Download the signed APK from [Releases](https://github.com/ghostroller/gnirehtet-dualstack/releases) for a permanent release build.

## Build on Windows

Install JDK 17, Android SDK Platform 35 and Build Tools 35.0.0. Run from the repository root with `ANDROID_HOME` and `JAVA_HOME` set, or supply `-SdkRoot` and `-JavaHome`.

```powershell
powershell -ExecutionPolicy Bypass -File .\android-usb-tray-vpn\build-apk.ps1
```

Add `-Test` to run the host packet framing tests before packaging.

The build writes `android-usb-tray-vpn/out/android-usb-tray-vpn.apk`. Put it beside the Tray's configuration file or set the Tray's `apk_path` to its location. The build uses `out/debug.keystore` by default and reuses that file on subsequent builds on the same machine.

The [APK workflow](../.github/workflows/android-usb-tray-vpn.yml) uploads a debug-signed `android-usb-tray-vpn-debug` artifact for testing. Each run generates a temporary test key. Upgrades require the installed APK's signing key. To switch signing identities, uninstall the installed copy, install the replacement and grant VPN consent again.

## Sign with an existing key

Keep the signing keystore outside the checkout. Set `ANDROID_TRAY_KEYSTORE_PASSWORD` in the build environment and set `ANDROID_TRAY_KEY_PASSWORD` if the key has a separate password. Supply the keystore and alias to the same script.

```powershell
powershell -ExecutionPolicy Bypass -File .\android-usb-tray-vpn\build-apk.ps1 -SigningKeystore C:\signing\tray.p12 -SigningAlias tray
```

Use the same signing key for distributed upgrades and increment `versionCode` for each released APK version.

## Session behavior

- The Tray sends the token and disconnect policy using a protected ADB control broadcast before requesting Android VPN consent. It can update the policy while the session is active.
- The Tray can query IPv6 support with the protected `capabilities` operation. The response is `usb-tray-v1|0|ipv6|0`. The v1 `hello` response is unchanged for existing Tray versions.
- A new session prepared with `--ez ipv6 true` reports `prepared_ipv6` in its prepare acknowledgement. That session uses `fd00::2/128` and `::/0` alongside its IPv4 routes. The session can forward IPv6 TCP and UDP with the dual-stack relay.
- The client reports the tunnel up after creating the TUN interface and receiving the relay's four-byte client ID. The initial handshake times out after 20 seconds. Confirm actual internet access separately.
- After a successful handshake, losing the tunnel either closes the VPN or leaves it running for reconnection, depending on the current session policy.

The packet framing code in `src/com/genymobile/gnirehtet/` comes from [gnirehtet v2.5.1](https://github.com/Genymobile/gnirehtet/tree/v2.5.1/app/src/main/java/com/genymobile/gnirehtet) and is licensed under [Apache License 2.0](LICENSE-gnirehtet). Each APK contains a copy at `assets/licenses/gnirehtet.txt`.

## USB screen power

Version 0.1.1 adds a screen guard for devices running Android 10 or higher that expose panel brightness controls to the ADB shell. The guard requires one connected physical USB port, one physical display and an interactive device. It blanks the panel while leaving the logical display active for mirroring.

The guard restores panel brightness on unplug, a desktop stop request or lease expiry while Android is interactive. Physical unplug refreshes the idle timer, preserving the current interface and lock state. If Android has already gone to sleep, the normal Android wake transition takes over. The screen guard can run independently of the VPN.
