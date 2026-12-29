<p align="center">
  <img src="assets/logo.svg" width="88" height="88" alt="Nexora">
</p>

<h1 align="center">Nexora</h1>

<p align="center">
  <strong>A self-hosted virtual LAN tool that routes all traffic through a relay</strong>
</p>

<p align="center">
  With a true friend, even the far side of the world feels next door.<br>
  Speed alone won’t win the race. Success is keeping your footing.
</p>

<p align="center">
  <a href="https://github.com/biu788/Nexora/releases/latest"><img src="https://img.shields.io/github/v/release/biu788/Nexora?label=release&color=526bea" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPLv3-108979" alt="AGPL-3.0-only"></a>
</p>

<p align="center"><a href="README.md">简体中文</a> · <strong>English</strong></p>

<p align="center">
  <a href="https://github.com/biu788/Nexora/releases/download/v0.5.2/Nexora.0.5.2.zip"><strong>Download client</strong></a> ·
  <a href="https://github.com/biu788/Nexora/releases/download/v0.5.2/Nexora.Server.0.5.2.zip"><strong>Download server</strong></a> ·
  <a href="#play-your-first-game">Quick start</a> ·
  <a href="#build-from-source">Build from source</a> ·
  <a href="https://github.com/biu788/Nexora/releases">Releases</a> ·
  <a href="https://github.com/biu788/Nexora/issues">Report an issue</a>
</p>

<p align="center">
  <img src="docs/members.png" width="45%" alt="Six players with virtual IP addresses, latency and loss in dark mode">
  &nbsp;
  <img src="docs/manage.png" width="45%" alt="Administrator view with member details in light mode">
</p>
<p align="center"><sub>Example data. Both English and Simplified Chinese are available in Settings.</sub></p>

## Play your first game

> [!IMPORTANT]
> **Connect to Nexora before launching the game.** Everyone, including the game host, must wait for “Connected” in the bottom-right corner. If the game is already running, quit it completely and relaunch it once Nexora is connected.

Nexora is a self-hosted virtual LAN for Windows x64. Players connect to the same relay and use virtual IP addresses to play together.

1. **Run the relay.** Extract `Nexora Server 0.5.2.zip` and start `Nexora Server.exe`. The server runs in the system tray. Stop it from the tray, set `password` in the generated `config.toml`, then restart it. The password is empty by default. Keep `admin_key` private.
2. **Share the relay address.** Make UDP port 2304 reachable from each player's network. Share an IPv4 address or hostname. For a custom port, use `host:port`. Only the relay needs an inbound port.
3. **Connect each player.** Extract `Nexora 0.5.2.zip` and keep `wintun.dll` beside `Nexora.exe`. Run the client normally, enter the relay address, nickname and password, then connect. Approve the Windows prompt to create the virtual network adapter.
4. **Wait for “Connected”, then launch the game.** One player hosts a LAN lobby. If the lobby doesn't appear, hover over the host's row, copy their virtual IP and use the game's direct-connect option.

The relay and the game host can run on separate machines. For example, connect Nexora to a Windows cloud server, then connect the game to the host's virtual address, such as `10.1.0.1`. If you also play on the relay machine, use separate folders for the two applications.

## Network and privacy

- **Routing.** Each player connects to the relay over QUIC. Players do not need peer-to-peer connectivity. Nexora forwards IPv4 unicast and UDP broadcasts. It does not forward multicast, Ethernet frames or fragmented IPv4 packets.
- **Addresses.** The default subnet is `10.1.0.0/24`, with up to 128 simultaneous members by default. Each player receives the lowest free address. Leaving frees it without changing other players' addresses. If a local route overlaps, stop the relay and change `subnet` in `config.toml` to an unused private IPv4 subnet.
- **Connection quality.** Each row shows that player's round-trip time to the relay and estimated upstream packet loss. The top panel shows your session traffic and transfer rates. Closing to the tray keeps the connection active.
- **Trust.** QUIC encrypts each connection to the relay. The relay processes the inner IP packets. Relay operators and administrators can see source IP addresses. Server logs may contain nicknames and IP addresses. Only use a relay you trust.
- **Local data.** Each application keeps its configuration, credentials and logs next to its executable. Share a fresh ZIP with friends. Copying a used client directory can duplicate a device identity.

## Build from source

On Windows x64, install stable Rust with the MSVC toolchain, Visual Studio C++ Build Tools and the Windows SDK. Exit running portable copies and run this command at the workspace root.

```sh
cargo xtask
```

The Rust packaging tool downloads and verifies Wintun 0.14.1, builds both applications, updates `portable/` and writes two ZIP archives to the project root.

See the [network core](src), [GPUI client](client), [tray server](server), [packaging tool](xtask) and [integration tests](tests). For detailed administration and troubleshooting, see the [Chinese guide](docs/guide.md).

When reporting a problem, include both application versions, your Windows version, the game and steps to reproduce it. Redact addresses, names, device identifiers and credentials. Keep configuration files private.

## Credits and license

Built with [GPUI](https://www.gpui.rs/), [GPUI Component](https://github.com/longbridge/gpui-component), [Quinn](https://github.com/quinn-rs/quinn) and [Wintun](https://www.wintun.net/).

Copyright © 2026 biu788. Nexora is licensed under the [GNU Affero General Public License v3.0](LICENSE) (`AGPL-3.0-only`). Third-party components retain their respective licenses. The prebuilt Wintun DLL is distributed with its own `LICENSE.txt` in the client package.
