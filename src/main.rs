use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};
use std::time::Duration;
use timebox_evo::device::{Divoom, Target};
use timebox_evo::protocol;
use timebox_evo::resolve;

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

    /// Print the encoded frames without opening the connection
    #[arg(long, default_value_t = false)]
    dry_run: bool,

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
        /// clock, light, vj, lyrics
        name: String,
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

    let target = select_target(&cli)?;
    if !cli.dry_run {
        eprintln!("connecting to {}...", target.describe());
    }
    let mut dev = Divoom::connect(target, cli.escape, timeout, cli.dry_run)?;

    match cli.command {
        Command::Brightness { value } => {
            dev.set_brightness(value)?;
            println!("brightness set to {value}%");
        }
        Command::TimeSync => {
            let (year, month, day, hour, min, sec, weekday) = local_time()?;
            dev.set_time(year, month, day, hour, min, sec, weekday)?;
            println!(
                "time synced to {year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02} (local)"
            );
        }
        Command::Channel { name } => {
            if name.eq_ignore_ascii_case("light") {
                // The Evo expects the full show_light payload even to switch to the light view.
                dev.set_light(255, 255, 255, 100, 0, true)?;
            } else {
                let (view, args) = parse_channel(&name)?;
                dev.set_view(view, &args)?;
            }
            println!("channel set to {name}");
        }
        Command::Light {
            r,
            g,
            b,
            brightness,
        } => {
            // hass-divoom show_light: view 0x01 with color, brightness, effect=0, power=on
            dev.set_light(r, g, b, brightness, 0, true)?;
            println!("light set to rgb({r},{g},{b}) brightness {brightness}%");
        }
        Command::Raw { cmd, payload } => {
            let cmd_byte = parse_hex_byte(&cmd)?;
            let payload_bytes = parse_hex_bytes(&payload)?;
            let reply = dev.raw(cmd_byte, &payload_bytes)?;
            println!("sent cmd=0x{cmd_byte:02x} payload={}", hex(&payload_bytes));
            if reply.is_empty() {
                println!("reply: (none)");
            } else {
                println!("reply ({} bytes): {}", reply.len(), hex(&reply));
                if let Some((rcmd, rpayload)) = protocol::decode(&reply) {
                    println!("decoded: cmd=0x{rcmd:02x} payload={}", hex(&rpayload));
                }
            }
        }
    }

    Ok(())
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

fn parse_channel(name: &str) -> Result<(u8, Vec<u8>)> {
    let n = name.to_lowercase();
    match n.as_str() {
        "clock" | "time" => Ok((0x00, vec![0x00])),
        "vj" | "effects" => Ok((0x03, vec![0x00])),
        "lyrics" => Ok((0x06, vec![0x00, 0x00, 0x00, 0x00])),
        "cloud" => Err(anyhow!(
            "channel 'cloud' requires the Divoom cloud and is not supported locally"
        )),
        "score" | "scoreboard" => Err(anyhow!(
            "channel '{}' uses command 0x72 (set tool) and is not implemented yet",
            name
        )),
        other => Err(anyhow!(
            "unknown channel '{}'. Known: clock, light, vj, lyrics",
            other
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

    fn channel_frame(name: &str) -> String {
        let (view, args) = parse_channel(name).unwrap();
        let mut payload = vec![view];
        payload.extend_from_slice(&args);
        protocol::encode(protocol::CMD_SET_VIEW, &payload, false)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn channel_clock_frame() {
        assert_eq!(channel_frame("clock"), "01 05 00 45 00 00 4a 00 02");
    }

    #[test]
    fn channel_vj_frame() {
        assert_eq!(channel_frame("vj"), "01 05 00 45 03 00 4d 00 02");
    }

    #[test]
    fn channel_lyrics_frame() {
        assert_eq!(
            channel_frame("lyrics"),
            "01 08 00 45 06 00 00 00 00 53 00 02"
        );
    }

    #[test]
    fn unsupported_channels_are_rejected() {
        assert!(parse_channel("cloud").is_err());
        assert!(parse_channel("score").is_err());
        assert!(parse_channel("unknown").is_err());
    }
}
