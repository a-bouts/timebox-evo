use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};
use std::time::Duration;
use timebox_evo::device::{Divoom, Target};
use timebox_evo::protocol;
use timebox_evo::resolve;
use timebox_evo::server::{self, Endpoint};

#[derive(Parser, Debug)]
#[command(
    name = "timebox-evo",
    about = "Local CLI for Divoom Timebox Evo (Bluetooth, no cloud)"
)]
struct Cli {
    /// Bluetooth device name to resolve (e.g. "Timebox-Evo"). Scans paired/serial devices.
    #[arg(long, env = "DIVOOM_NAME", conflicts_with_all = ["mac", "device"])]
    name: Option<String>,

    /// Bluetooth MAC address (Linux RFCOMM), e.g. 11:75:58:AA:BB:CC
    #[arg(long, env = "DIVOOM_MAC", conflicts_with_all = ["name", "device"])]
    mac: Option<String>,

    /// Serial device path (macOS: /dev/cu.*, Linux: /dev/rfcommN)
    #[arg(long, env = "DIVOOM_DEVICE", conflicts_with_all = ["name", "mac"])]
    device: Option<String>,

    /// RFCOMM channel (used with --mac on Linux; Timebox Evo usually 1, Timebox Mini 4)
    #[arg(long, default_value_t = 1)]
    channel: u8,

    /// Use legacy byte-escaping (for older Timebox firmware)
    #[arg(long, default_value_t = false)]
    escape: bool,

    /// Connection/read timeout in seconds
    #[arg(long, default_value_t = 5)]
    timeout: u64,

    /// Keep the connection open for N seconds after the command (direct mode only)
    #[arg(long, default_value_t = 0)]
    hold: u64,

    /// Local server socket (Unix path or tcp://HOST:PORT) for --serve and client commands
    #[arg(long, env = "DIVOOM_SOCKET")]
    socket: Option<String>,

    /// Run a persistent server holding the Bluetooth connection open
    #[arg(long, default_value_t = false)]
    serve: bool,

    /// Keep-alive interval in seconds for --serve (0 disables)
    #[arg(long, default_value_t = 15)]
    keepalive: u64,

    /// Ignore a running serve daemon and open a direct Bluetooth connection
    #[arg(long, default_value_t = false)]
    no_serve: bool,

    /// Print the encoded frames without opening the connection
    #[arg(long, default_value_t = false)]
    dry_run: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

/// Parser for a command line received by `--serve` over the local socket.
#[derive(Parser, Debug)]
#[command(name = "timebox-evo", about = "command for a running server")]
struct ServerCommand {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Set global brightness (0-100)
    Brightness {
        #[arg(value_parser = clap::value_parser!(u8).range(0..=100))]
        value: u8,
    },
    /// Sync device clock to this machine's local time
    TimeSync,
    /// Switch display channel/view
    Channel {
        /// clock, light, visualization [0-255], scoreboard [RED] [BLUE]
        name: String,
        /// visualization index (0-255) or scoreboard red score (0-999)
        value: Option<u16>,
        /// Scoreboard blue score (0-999); requires the red score
        blue: Option<u16>,
    },
    /// Set light color (RGB 0-255) and switch to light view
    Light {
        #[arg(value_parser = clap::value_parser!(u8))]
        r: u8,
        #[arg(value_parser = clap::value_parser!(u8))]
        g: u8,
        #[arg(value_parser = clap::value_parser!(u8))]
        b: u8,
        /// Brightness percent (0-100)
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u8).range(0..=100))]
        brightness: u8,
    },
    /// Send a raw command (hex), e.g. --cmd 74 --payload 32
    Raw {
        /// Command byte in hex (e.g. 74)
        #[arg(long)]
        cmd: String,
        /// Payload bytes in hex (e.g. "00 0A 0A 04"), or empty
        #[arg(long, default_value = "")]
        payload: String,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let timeout = Duration::from_secs(cli.timeout);

    if cli.serve {
        let endpoint = cli
            .socket
            .as_deref()
            .map(server::parse_endpoint)
            .unwrap_or_else(Endpoint::default_unix);
        let target = select_target(&cli)?;
        let escape = cli.escape;
        let dry_run = cli.dry_run;
        let connector = {
            let target = target.clone();
            move || Divoom::connect(target.clone(), escape, timeout, dry_run)
        };
        let dev = connector()?;
        let keepalive = Duration::from_secs(cli.keepalive);
        let result = server::serve(
            &endpoint,
            dev,
            timeout,
            keepalive,
            connector,
            parse_command_line,
            |dev, command| execute(dev, &command),
        );
        server::cleanup(&endpoint);
        return result;
    }

    // Reuse a running server automatically so the RFCOMM link stays connected.
    let endpoint = if cli.no_serve || cli.dry_run {
        None
    } else {
        cli.socket
            .as_deref()
            .map(server::parse_endpoint)
            .or_else(Endpoint::auto_detected)
    };
    let command = cli
        .command
        .as_ref()
        .ok_or_else(|| anyhow!("missing command; see --help"))?;
    if let Some(endpoint) = endpoint {
        let line = command_line(command);
        let response = server::send_command(&endpoint, &line, timeout)?;
        println!("{response}");
        return Ok(());
    }

    let target = select_target(&cli)?;
    if !cli.dry_run {
        eprintln!("connecting to {}...", target.describe());
    }
    let mut dev = Divoom::connect(target, cli.escape, timeout, cli.dry_run)?;
    let output = execute(&mut dev, command)?;
    println!("{output}");

    if cli.hold > 0 && !cli.dry_run {
        eprintln!("holding connection for {}s...", cli.hold);
        std::thread::sleep(Duration::from_secs(cli.hold));
    }

    Ok(())
}

/// Parse and validate a command line sent to `--serve` (no Bluetooth I/O).
fn parse_command_line(line: &str) -> Result<Command> {
    let mut argv = vec!["timebox-evo".to_string()];
    argv.extend(server::split_args(line));
    let command = ServerCommand::try_parse_from(argv)
        .map_err(|err| anyhow!("{err}"))?
        .command;
    match &command {
        Command::Channel { name, value, blue } => {
            prepare_channel(name, *value, *blue)?;
        }
        Command::Raw { cmd, payload } => {
            parse_hex_byte(cmd)?;
            parse_hex_bytes(payload)?;
        }
        _ => {}
    }
    Ok(command)
}

/// Serialize a CLI command into the single-line format understood by `--serve`.
fn command_line(command: &Command) -> String {
    match command {
        Command::Brightness { value } => format!("brightness {value}"),
        Command::TimeSync => "time-sync".to_string(),
        Command::Channel { name, value, blue } => {
            let mut line = format!("channel {name}");
            if let Some(v) = value {
                line.push_str(&format!(" {v}"));
            }
            if let Some(b) = blue {
                line.push_str(&format!(" {b}"));
            }
            line
        }
        Command::Light {
            r,
            g,
            b,
            brightness,
        } => format!("light {r} {g} {b} --brightness {brightness}"),
        Command::Raw { cmd, payload } => {
            if payload.is_empty() {
                format!("raw --cmd {cmd}")
            } else {
                format!("raw --cmd {cmd} --payload \"{payload}\"")
            }
        }
    }
}

/// Execute one command on an open `Divoom` connection and return its output text.
fn execute(dev: &mut Divoom, command: &Command) -> Result<String> {
    match command {
        Command::Brightness { value } => {
            dev.set_brightness(*value)?;
            Ok(format!("brightness set to {value}%"))
        }
        Command::TimeSync => {
            let (year, month, day, hour, min, sec, weekday) = local_time()?;
            dev.set_time(year, month, day, hour, min, sec, weekday)?;
            Ok(format!(
                "time synced to {year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02} (local)"
            ))
        }
        Command::Channel { name, value, blue } => {
            match prepare_channel(name, *value, *blue)? {
                ChannelAction::Clock => dev.set_view(0x00, &[0x00])?,
                ChannelAction::Light => {
                    // The Evo expects the full show_light payload even to switch to the light view.
                    dev.set_light(255, 255, 255, 100, 0, true)?;
                }
                ChannelAction::Visualization(index) => dev.set_visualization(index)?,
                ChannelAction::Scoreboard(red, blue) => dev.set_scoreboard(red, blue)?,
            }
            Ok(format!("channel set to {name}"))
        }
        Command::Light {
            r,
            g,
            b,
            brightness,
        } => {
            // hass-divoom show_light: view 0x01 with color, brightness, effect=0, power=on
            dev.set_light(*r, *g, *b, *brightness, 0, true)?;
            Ok(format!(
                "light set to rgb({r},{g},{b}) brightness {brightness}%"
            ))
        }
        Command::Raw { cmd, payload } => {
            let cmd_byte = parse_hex_byte(cmd)?;
            let payload_bytes = parse_hex_bytes(payload)?;
            let reply = dev.raw(cmd_byte, &payload_bytes)?;
            let mut out = format!("sent cmd=0x{cmd_byte:02x} payload={}", hex(&payload_bytes));
            if reply.is_empty() {
                out.push_str("; reply: (none)");
            } else {
                out.push_str(&format!("; reply ({} bytes): {}", reply.len(), hex(&reply)));
                if let Some((rcmd, rpayload)) = protocol::decode(&reply) {
                    out.push_str(&format!(
                        "; decoded: cmd=0x{rcmd:02x} payload={}",
                        hex(&rpayload)
                    ));
                }
            }
            Ok(out)
        }
    }
}

fn select_target(cli: &Cli) -> Result<Target> {
    if let Some(device) = &cli.device {
        return Ok(Target::Serial {
            path: device.clone(),
        });
    }
    if let Some(mac) = &cli.mac {
        return Ok(Target::Rfcomm {
            mac: mac.clone(),
            channel: cli.channel,
        });
    }
    if let Some(name) = &cli.name {
        return match resolve::resolve_name(name, cli.channel) {
            Ok(target) => Ok(target),
            Err(err) if cli.dry_run => {
                eprintln!("dry-run: name resolution skipped ({err})");
                Ok(Target::Serial {
                    path: format!("<name:{name}>"),
                })
            }
            Err(err) => Err(err),
        };
    }
    Err(anyhow!(
        "missing target: provide --name <device-name>, --mac <address> (Linux), or --device <path>"
    ))
}

enum ChannelAction {
    Clock,
    Light,
    Visualization(u8),
    Scoreboard(u16, u16),
}

fn prepare_channel(name: &str, value: Option<u16>, blue: Option<u16>) -> Result<ChannelAction> {
    let no_args = || -> Result<()> {
        if value.is_some() || blue.is_some() {
            return Err(anyhow!("channel '{name}' takes no arguments"));
        }
        Ok(())
    };

    match name.to_lowercase().as_str() {
        "clock" | "time" => {
            no_args()?;
            Ok(ChannelAction::Clock)
        }
        "light" => {
            no_args()?;
            Ok(ChannelAction::Light)
        }
        "visualization" | "visualizer" | "equalizer" => {
            if blue.is_some() {
                return Err(anyhow!("visualization takes at most one argument (index 0-255)"));
            }
            let index = value.unwrap_or(0);
            if index > u8::MAX as u16 {
                return Err(anyhow!("visualization index must be 0-255, got {index}"));
            }
            Ok(ChannelAction::Visualization(index as u8))
        }
        "vj" | "effects" => Err(anyhow!(
            "channel 'vj' (0x45 0x03) is not supported by the Timebox Evo firmware; use 'visualization' or raw --cmd 45 --payload '03 XX'"
        )),
        "score" | "scoreboard" => {
            let red = value.unwrap_or(0);
            let blue = blue.unwrap_or(0);
            if red > 999 || blue > 999 {
                return Err(anyhow!("scores must be 0-999"));
            }
            Ok(ChannelAction::Scoreboard(red, blue))
        }
        "lyrics" => Err(anyhow!(
            "channel 'lyrics' is not supported: 0x06 is the scoreboard (use 'channel scoreboard [RED] [BLUE]')"
        )),
        "cloud" => Err(anyhow!(
            "channel 'cloud' requires the Divoom cloud and is not supported locally"
        )),
        other => Err(anyhow!(
            "unknown channel '{other}'. Known: clock, light, visualization [0-255], scoreboard [RED] [BLUE]"
        )),
    }
}

fn parse_hex_byte(s: &str) -> Result<u8> {
    let s = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    u8::from_str_radix(s, 16).with_context(|| format!("invalid hex byte: '{s}'"))
}

fn parse_hex_bytes(s: &str) -> Result<Vec<u8>> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(vec![]);
    }
    let cleaned: String = s
        .chars()
        .map(|c| if c == ',' || c == ':' { ' ' } else { c })
        .collect();
    let parts: Vec<&str> = cleaned.split_whitespace().collect();
    // allow "001122" form as well as "00 11 22"
    if parts.len() == 1 {
        let p = parts[0].trim_start_matches("0x").trim_start_matches("0X");
        if p.len() > 2 && p.len().is_multiple_of(2) {
            return (0..p.len())
                .step_by(2)
                .map(|i| {
                    u8::from_str_radix(&p[i..i + 2], 16)
                        .with_context(|| format!("invalid hex: {p}"))
                })
                .collect();
        }
    }
    parts.iter().map(|p| parse_hex_byte(p)).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn local_time() -> Result<(u16, u8, u8, u8, u8, u8, u8)> {
    unsafe {
        let mut t: libc::time_t = libc::time(std::ptr::null_mut());
        if t == (-1 as libc::time_t) {
            return Err(anyhow!("time() failed"));
        }
        let mut tm: libc::tm = std::mem::zeroed();
        let ptr = libc::localtime_r(&mut t as *mut libc::time_t, &mut tm as *mut libc::tm);
        if ptr.is_null() {
            return Err(anyhow!("localtime_r() failed"));
        }
        let year = (tm.tm_year + 1900) as u16;
        let month = (tm.tm_mon + 1) as u8;
        let day = tm.tm_mday as u8;
        let hour = tm.tm_hour as u8;
        let min = tm.tm_min as u8;
        let sec = tm.tm_sec as u8;
        let weekday = tm.tm_wday as u8; // 0 = Sunday .. 6 = Saturday
        Ok((year, month, day, hour, min, sec, weekday))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_channel_actions() {
        assert!(matches!(
            prepare_channel("clock", None, None).unwrap(),
            ChannelAction::Clock
        ));
        assert!(matches!(
            prepare_channel("light", None, None).unwrap(),
            ChannelAction::Light
        ));
        assert!(matches!(
            prepare_channel("visualization", None, None).unwrap(),
            ChannelAction::Visualization(0)
        ));
        assert!(matches!(
            prepare_channel("visualization", Some(7), None).unwrap(),
            ChannelAction::Visualization(7)
        ));
        assert!(matches!(
            prepare_channel("scoreboard", None, None).unwrap(),
            ChannelAction::Scoreboard(0, 0)
        ));
        assert!(matches!(
            prepare_channel("scoreboard", Some(12), Some(34)).unwrap(),
            ChannelAction::Scoreboard(12, 34)
        ));
    }

    #[test]
    fn invalid_channel_arguments_are_rejected() {
        assert!(prepare_channel("visualization", Some(256), None).is_err());
        assert!(prepare_channel("visualization", Some(1), Some(2)).is_err());
        assert!(prepare_channel("vj", None, None).is_err());
        assert!(prepare_channel("scoreboard", Some(1000), None).is_err());
        assert!(prepare_channel("scoreboard", Some(1), Some(1000)).is_err());
        assert!(prepare_channel("clock", Some(1), None).is_err());
        assert!(prepare_channel("lyrics", None, None).is_err());
        assert!(prepare_channel("cloud", None, None).is_err());
        assert!(prepare_channel("unknown", None, None).is_err());
    }

    #[test]
    fn server_command_lines_roundtrip() {
        let cases = [
            ("brightness 50", "brightness 50"),
            ("time-sync", "time-sync"),
            ("channel clock", "channel clock"),
            ("channel scoreboard 12 34", "channel scoreboard 12 34"),
            (
                "light 10 20 30 --brightness 80",
                "light 10 20 30 --brightness 80",
            ),
            (
                "raw --cmd 45 --payload \"04 00\"",
                "raw --cmd 45 --payload \"04 00\"",
            ),
        ];
        for (line, expected) in cases {
            let parsed = parse_command_line(line).unwrap();
            assert_eq!(command_line(&parsed), expected);
        }
        assert!(parse_command_line("channel vj").is_err());
        assert!(parse_command_line("raw --cmd zz").is_err());
    }
}
