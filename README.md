# timebox-evo

Local control library and CLI for the **Divoom Timebox Evo** over Bluetooth (Classic RFCOMM / serial profile). No cloud.

> Unofficial project, not affiliated with or endorsed by Divoom. Protocol framing and payloads are inspired by `hass-divoom` and `node-divoom-timebox-evo`.
> Status: minimal MVP (brightness, time sync, channel switch, light color, raw command). Designed to grow into a library + CLI + optional server.

## Requirements

- The Timebox Evo paired at OS level.
  - Linux: BlueZ (e.g. `bluetoothctl pair <MAC>` / `trust` / `connect` once).
  - macOS: pair the device in Bluetooth settings (it exposes a `/dev/cu.*` serial device).
- Nix (for the dev shell / build). No ad-hoc installs.

## Build / run

```sh
nix develop          # or: nix develop -c cargo build

# by device name (resolved automatically)
nix develop -c cargo run -- --name "Timebox-Evo" brightness 50

# by explicit serial device (macOS)
nix develop -c cargo run -- --device /dev/cu.Timebox-Evo-SerialPort time-sync

# by MAC address (Linux RFCOMM)
nix develop -c cargo run -- --mac 11:75:58:AA:BB:CC brightness 50
```

Or build a release binary:

```sh
nix build .#timebox-evo
./result/bin/timebox-evo --name "Timebox-Evo" time-sync
```

## Usage

```sh
timebox-evo --name <NAME> [--escape] [--timeout 5] [--hold 0] <command>
```

Target selection (one of):

- `--name <NAME>` / `DIVOOM_NAME` — resolve by Bluetooth name (matches paired serial devices like `/dev/cu.*` on macOS, `/dev/rfcomm*` or `bluetoothctl` on Linux). This is the easiest option.
- `--device <PATH>` / `DIVOOM_DEVICE` — explicit serial device path (e.g. `/dev/cu.Timebox-Evo-SerialPort`).
- `--mac <ADDR>` / `DIVOOM_MAC` — Bluetooth MAC address (Linux RFCOMM). Use `--channel` to set the RFCOMM channel (default `1`).

Commands:

- `brightness <0-100>` — set display brightness.
- `time-sync` — sync the device clock to the host local time.
- `channel <clock|light|visualization [0-255]|scoreboard [RED] [BLUE]>` — switch view (`visualization` index 0-255, default 0; `scoreboard` scores 0-999, default 0 0; `cloud` needs the Divoom cloud; `vj` / `0x45 0x03` is ignored by the Evo firmware and only available via `raw`).
- `light <R> <G> <B> [--brightness N]` — set light color (and switch to light view).
- `raw --cmd <HEX> --payload <HEX...>` — send an arbitrary command (debug).

## Library

The `timebox_evo` crate exposes `protocol`, `device`, `resolve` and `transport` modules, so a future server or GUI can reuse the same command builders:

```rust
use std::time::Duration;
use timebox_evo::device::{Divoom, Target};

let mut dev = Divoom::connect(
    Target::Serial { path: "/dev/cu.Timebox-Evo-SerialPort".into() },
    false,
    Duration::from_secs(5),
    false,
)?;
dev.set_brightness(50)?;
```

## Notes

- Name resolution scans `/dev/cu.*`/`/dev/tty.*` (and `rfcomm*`) for a device name containing the given name (case/sep-insensitive). On macOS, prefer the `cu.*` device (used automatically).
- Default RFCOMM channel is `1` (Timebox Evo). Classic Timebox Mini uses channel `4` (`--channel 4`, Linux `--mac` mode).
- `--escape` enables legacy byte-stuffing for older Timebox firmware (usually not needed on the Evo).
- `--hold <SECONDS>` keeps the Bluetooth connection open after the command. The Evo shows its Bluetooth logo whenever no SPP client is connected, so a persistent connection (e.g. a future `serve` mode) is needed to keep the chosen view on screen.
- `--dry-run` prints the encoded frame(s) in hex without opening the connection (name resolution is skipped if no device is present).
- Protocol reference: framing/checksum compatible with the `hass-divoom` / node-divoom-timebox-evo ecosystem (no cloud).

## Validation

```sh
nix develop -c cargo fmt --check
nix develop -c cargo clippy -- -D warnings
nix develop -c cargo test
```
