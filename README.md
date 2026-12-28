# timebox-evo

Local control library and CLI for the **Divoom Timebox Evo** over Bluetooth (Classic RFCOMM / serial profile). No cloud.

> Unofficial project, not affiliated with or endorsed by Divoom. Protocol framing and payloads are inspired by `hass-divoom` and `node-divoom-timebox-evo`.
> Status: local CLI + persistent server (brightness, time sync, clock, alarm, channel switch, light color, raw command).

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

# Fully static musl binary (Linux amd64 / arm64, no runtime dependencies):
nix build .#timebox-evo-static
./result/bin/timebox-evo --help
```

The GitHub workflow `binary` builds both static binaries (`timebox-evo-linux-amd64`, `timebox-evo-linux-arm64`) on every push/PR and publishes them with `sha256sums.txt` on `v*` tags in GitHub Releases. The `container` workflow still publishes the multi-arch image to GHCR for Kubernetes.

## Usage

```sh
timebox-evo [--name <NAME> | --device <PATH> | --mac <ADDR>] [options] <command>
timebox-evo [--name <NAME> | --device <PATH> | --mac <ADDR>]   # interactive prompt
timebox-evo --mac <ADDR> --serve [--socket <PATH|tcp://HOST:PORT>] [--keepalive 15]
```

Target selection (one of):

- `--name <NAME>` / `DIVOOM_NAME` — resolve by Bluetooth name (matches paired serial devices like `/dev/cu.*` on macOS, `/dev/rfcomm*` or `bluetoothctl` on Linux). This is the easiest option.
- `--device <PATH>` / `DIVOOM_DEVICE` — explicit serial device path (e.g. `/dev/cu.Timebox-Evo-SerialPort`).
- `--mac <ADDR>` / `DIVOOM_MAC` — Bluetooth MAC address (Linux RFCOMM). Use `--channel` to set the RFCOMM channel (default `1`).

Commands:

- `brightness <0-100>` — set display brightness.
- `time-sync` — sync the device clock to the host local time.
- `clock [--style 0-15] [--24h] [--weather] [--temp] [--calendar] [--color R G B] [--hot]` — configure and show the clock view (`0x45 00 …`, plus `0x2d 01`/`0x2d 00` for 24-hour/12-hour and `0x26 01`/`0x26 00` to enable/disable the "hot" image slideshow animation). Every flag follows "present = enabled, absent = disabled", so omitting `--hot` disables the slideshow and omitting `--24h` switches back to 12-hour. Styles: `0` full screen, `1` rainbow, `2` box, `3` analog square, `4` negative, `5` analog round (for a static clock, use `--style 0`).
- `alarm --slot 0-2 [--time HH:MM | --off] [--weekdays sun,mon,tue,wed,thu,fri,sat] [--volume 0-100] [--mode N] [--trigger N]` — configure or disable an alarm slot (`0x43`). Weekdays also accept `all`, `weekdays`, `weekend`; bitmask is sun=1 … sat=64. `--mode` / `--trigger` are raw bytes (default `0`, semantics to be confirmed on the Evo); the two FM frequency bytes are always `00 00` (the Evo has no FM radio).
- `channel <clock|light|visualization [0-255]|scoreboard [RED] [BLUE]>` — switch view (`visualization` index 0-255, default 0; `scoreboard` scores 0-999, default 0 0; `cloud` needs the Divoom cloud; `vj` / `0x45 0x03` is ignored by the Evo firmware and only available via `raw`).
- `light <R> <G> <B> [--brightness N]` — set light color (and switch to light view).
- `raw --cmd <HEX> --payload <HEX...>` — send an arbitrary command (debug).

## Persistent server (`--serve`)

The Evo shows its Bluetooth logo whenever no SPP client is connected. `--serve` opens **one** RFCOMM connection and keeps it alive, so commands can be sent sequentially without losing the current view:

```sh
# Linux (background daemon)
timebox-evo --mac 11:75:58:AA:BB:CC --serve

# Another shell / another process: the running server is auto-detected
timebox-evo channel clock
timebox-evo brightness 50
timebox-evo channel scoreboard 12 34
```

- Default socket: `$XDG_RUNTIME_DIR/timebox-evo.sock` (or `/tmp/timebox-evo.sock`). Override with `--socket <PATH>` or `DIVOOM_SOCKET`.
- For containers/Kubernetes: `--socket tcp://127.0.0.1:7777` and pass `--socket tcp://127.0.0.1:7777` to clients (TCP is never auto-detected).
- `--keepalive <SECONDS>` (default `15`, `0` disables) sends `46` (get view) to monitor the link and reconnects automatically on link loss.
- `--no-serve` forces a direct Bluetooth connection even if a server socket exists; `--dry-run` always bypasses the server.
- Protocol on the local socket: one command line per connection, response is `OK <text>` or `ERR <message>`.

## Interactive prompt

Running `timebox-evo` without a subcommand opens a prompt where you type plain commands (`help`, `exit`/`quit` to leave). Target flags are given once at launch, and commands are the same lines understood by `--serve` — you can also pipe them from stdin:

```sh
timebox-evo --mac 11:75:58:AA:BB:CC
# timebox-evo> brightness 50
# timebox-evo> clock --24h
# timebox-evo> exit

printf 'brightness 50\nclock --24h\n' | timebox-evo --mac 11:75:58:AA:BB:CC
```

If a `--serve` daemon is running, the prompt talks to it (no Bluetooth flags needed at all: just `timebox-evo`).

## Library

The `timebox_evo` crate exposes `protocol`, `device`, `resolve`, `transport` and `server` modules, so a GUI or daemon can reuse the same command builders:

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
- `--hold <SECONDS>` keeps the Bluetooth connection open after a direct (non-server) command; prefer `--serve` to keep the link open while still accepting commands.
- `--dry-run` prints the encoded frame(s) in hex without opening the connection (name resolution is skipped if no device is present).
- Protocol reference: framing/checksum compatible with the `hass-divoom` / node-divoom-timebox-evo ecosystem (no cloud).

## Validation

```sh
nix develop -c cargo fmt --check
nix develop -c cargo clippy -- -D warnings
nix develop -c cargo test
```
