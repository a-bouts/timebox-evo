use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};
use std::time::Duration;
use timebox_evo::device::{self, Divoom, Target};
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

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum PowerState {
    On,
    Off,
}

/// Weather icons for `0x5f` (RomRider PROTOCOL.md).
#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum WeatherCondition {
    Clear = 1,
    Cloudy = 3,
    Thunderstorm = 5,
    Rain = 6,
    Snow = 8,
    Fog = 9,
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
        /// Light effect: solid, love, plants, no-mosquito, sleeping, or raw 0-255
        #[arg(long, default_value = "solid", value_parser = parse_light_effect)]
        effect: u8,
        /// Power the display on or off
        #[arg(long, value_enum, default_value_t = PowerState::On)]
        power: PowerState,
    },
    /// Turn the display on (ambient light view at 100%)
    On,
    /// Turn the display off (ambient light view at 0%, power off)
    Off,
    /// Configure and show the clock view
    Clock {
        /// Clock style (0-15: 0=full screen, 5=analog round)
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u8).range(0..=15))]
        style: u8,
        /// Use 24-hour format (default: 12-hour, sends 0x2d 00)
        #[arg(long = "24h")]
        twenty_four: bool,
        /// Show weather
        #[arg(long)]
        weather: bool,
        /// Show temperature
        #[arg(long)]
        temp: bool,
        /// Show calendar
        #[arg(long)]
        calendar: bool,
        /// Clock color as three RGB values (R G B)
        #[arg(long, num_args = 3, value_names = ["R", "G", "B"], value_parser = clap::value_parser!(u8))]
        color: Option<Vec<u8>>,
        /// Enable the "hot" image slideshow (0x26 01; disabled by default)
        #[arg(long)]
        hot: bool,
        /// Local temperature in °C to display on the clock (0x5f, -128..=127)
        #[arg(long, allow_hyphen_values = true)]
        temperature: Option<i8>,
        /// Weather icon to display on the clock (0x5f)
        #[arg(long, value_enum)]
        condition: Option<WeatherCondition>,
    },
    /// Configure an alarm slot
    Alarm {
        /// Alarm slot (0-2)
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u8).range(0..=2))]
        slot: u8,
        /// Alarm time HH:MM (enables the slot)
        #[arg(long, conflicts_with = "off")]
        time: Option<String>,
        /// Disable the alarm slot
        #[arg(long)]
        off: bool,
        /// Repeat weekdays: sun,mon,tue,wed,thu,fri,sat (also all,weekdays,weekend)
        #[arg(long)]
        weekdays: Option<String>,
        /// Alarm volume (0-100)
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u8).range(0..=100))]
        volume: u8,
        /// Alarm mode (raw byte, default 0)
        #[arg(long, default_value_t = 0)]
        mode: u8,
        /// Trigger mode (raw byte, default 0)
        #[arg(long, default_value_t = 0)]
        trigger: u8,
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
    validate_command(&command)?;
    Ok(command)
}

/// Validate command arguments without any Bluetooth I/O (so bad arguments never
/// trigger a reconnect in `--serve`).
fn validate_command(command: &Command) -> Result<()> {
    match command {
        Command::Channel { name, value, blue } => {
            prepare_channel(name, *value, *blue)?;
        }
        Command::Raw { cmd, payload } => {
            parse_hex_byte(cmd)?;
            parse_hex_bytes(payload)?;
        }
        Command::Clock { color: Some(c), .. } if c.len() != 3 => {
            return Err(anyhow!("--color needs three RGB values"));
        }
        Command::Alarm { time, weekdays, .. } => {
            if let Some(t) = time {
                parse_hh_mm(t)?;
            }
            if let Some(w) = weekdays {
                parse_weekdays(w)?;
            }
        }
        _ => {}
    }
    Ok(())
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
            effect,
            power,
        } => {
            let mut line = format!("light {r} {g} {b} --brightness {brightness}");
            if *effect != 0 {
                line.push_str(&format!(" --effect {effect}"));
            }
            if *power == PowerState::Off {
                line.push_str(" --power off");
            }
            line
        }
        Command::On => "on".to_string(),
        Command::Off => "off".to_string(),
        Command::Clock {
            style,
            twenty_four,
            weather,
            temp,
            calendar,
            color,
            hot,
            temperature,
            condition,
        } => {
            let mut line = format!("clock --style {style}");
            if *twenty_four {
                line.push_str(" --24h");
            }
            if *weather {
                line.push_str(" --weather");
            }
            if *temp {
                line.push_str(" --temp");
            }
            if *calendar {
                line.push_str(" --calendar");
            }
            if let Some(c) = color {
                line.push_str(&format!(" --color {} {} {}", c[0], c[1], c[2]));
            }
            if *hot {
                line.push_str(" --hot");
            }
            if let Some(t) = temperature {
                line.push_str(&format!(" --temperature {t}"));
            }
            if let Some(c) = condition {
                line.push_str(&format!(
                    " --condition {}",
                    format!("{c:?}").to_ascii_lowercase()
                ));
            }
            line
        }
        Command::Alarm {
            slot,
            time,
            off,
            weekdays,
            volume,
            mode,
            trigger,
        } => {
            let mut line = format!("alarm --slot {slot}");
            if let Some(t) = time {
                line.push_str(&format!(" --time {t}"));
            }
            if *off {
                line.push_str(" --off");
            }
            if let Some(w) = weekdays {
                line.push_str(&format!(" --weekdays {w}"));
            }
            if *volume != 100 {
                line.push_str(&format!(" --volume {volume}"));
            }
            if *mode != 0 {
                line.push_str(&format!(" --mode {mode}"));
            }
            if *trigger != 0 {
                line.push_str(&format!(" --trigger {trigger}"));
            }
            line
        }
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
            effect,
            power,
        } => {
            // hass-divoom show_light: view 0x01 with color, brightness, effect, power.
            let powered = *power == PowerState::On;
            dev.set_light(*r, *g, *b, *brightness, *effect, powered)?;
            Ok(format!(
                "light set to rgb({r},{g},{b}) brightness {brightness}% effect {effect} power {}",
                if powered { "on" } else { "off" }
            ))
        }
        Command::On => {
            dev.set_light(1, 1, 1, 100, 0, true)?;
            Ok("display on".to_string())
        }
        Command::Off => {
            dev.set_light(1, 1, 1, 0, 0, false)?;
            Ok("display off".to_string())
        }
        Command::Clock {
            style,
            twenty_four,
            weather,
            temp,
            calendar,
            color,
            hot,
            temperature,
            condition,
        } => {
            // All clock flags follow "present = enabled, absent = disabled":
            // send 0x2d and 0x26 explicitly so stale device settings are cleared.
            dev.send_without_confirm(
                protocol::CMD_SET_TIME_TYPE,
                &device::time_type_payload(*twenty_four),
            )?;
            let rgb = color.as_ref().map(|c| [c[0], c[1], c[2]]);
            dev.send(
                protocol::CMD_SET_VIEW,
                &device::clock_payload(*style, *twenty_four, *weather, *temp, *calendar, rgb),
            )?;
            dev.send_without_confirm(protocol::CMD_SET_HOT, &device::hot_payload(*hot))?;
            if temperature.is_some() || condition.is_some() {
                dev.set_temp_weather(temperature.unwrap_or(0), condition.map_or(0, |c| c as u8))?;
            }
            dev.ping()?;
            Ok(format!(
                "clock set to style {style} ({}-hour, hot={})",
                if *twenty_four { 24 } else { 12 },
                hot
            ))
        }
        Command::Alarm {
            slot,
            time,
            off,
            weekdays,
            volume,
            mode,
            trigger,
        } => {
            let (enabled, hour, minute) = match time {
                Some(t) => {
                    let (h, m) = parse_hh_mm(t)?;
                    (true, h, m)
                }
                None => (false, 0, 0),
            };
            let _ = off; // clap forbids combining --off with --time
            let bits = match weekdays {
                Some(w) => parse_weekdays(w)?,
                None => 0,
            };
            dev.send(
                protocol::CMD_SET_ALARM,
                &device::alarm_payload(
                    *slot, hour, minute, bits, *mode, *trigger, *volume, enabled,
                ),
            )?;
            Ok(if enabled {
                format!("alarm slot {slot} set to {hour:02}:{minute:02}")
            } else {
                format!("alarm slot {slot} disabled")
            })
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

/// Light effect byte: named values from RomRider PROTOCOL.md, or raw 0-255.
fn parse_light_effect(s: &str) -> Result<u8> {
    match s.trim().to_ascii_lowercase().as_str() {
        "solid" => Ok(0),
        "love" => Ok(1),
        "plants" => Ok(2),
        "no-mosquito" | "no_mosquito" => Ok(3),
        "sleeping" => Ok(4),
        other => other
            .parse::<u8>()
            .with_context(|| format!("invalid light effect '{s}' (use solid, love, plants, no-mosquito, sleeping, or 0-255)")),
    }
}

fn parse_hh_mm(s: &str) -> Result<(u8, u8)> {
    let mut parts = s.split(':');
    let hour = parts.next().and_then(|p| p.parse::<u8>().ok());
    let minute = parts.next().and_then(|p| p.parse::<u8>().ok());
    match (hour, minute, parts.next()) {
        (Some(h), Some(m), None) if h <= 23 && m <= 59 => Ok((h, m)),
        _ => Err(anyhow!("invalid time '{s}': expected HH:MM (00:00..23:59)")),
    }
}

/// Weekday bitmask matching hass-divoom `show_alarm`: sun=1 .. sat=64.
fn parse_weekdays(s: &str) -> Result<u8> {
    let mut bits = 0u8;
    for token in s.split(',').map(str::trim) {
        let mask = match token.to_ascii_lowercase().as_str() {
            "sun" | "sunday" => 1,
            "mon" | "monday" => 2,
            "tue" | "tuesday" => 4,
            "wed" | "wednesday" => 8,
            "thu" | "thursday" => 16,
            "fri" | "friday" => 32,
            "sat" | "saturday" => 64,
            "all" | "*" => 0x7f,
            "weekdays" => 0x3e,
            "weekend" => 0x41,
            other => {
                return Err(anyhow!(
                "unknown weekday '{other}' (use sun,mon,tue,wed,thu,fri,sat,all,weekdays,weekend)"
            ))
            }
        };
        bits |= mask;
    }
    if bits == 0 {
        return Err(anyhow!("empty weekday list"));
    }
    Ok(bits)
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
                "light 10 20 30 --effect love --power off",
                "light 10 20 30 --brightness 100 --effect 1 --power off",
            ),
            ("on", "on"),
            ("off", "off"),
            (
                "raw --cmd 45 --payload \"04 00\"",
                "raw --cmd 45 --payload \"04 00\"",
            ),
            ("clock", "clock --style 0"),
            ("clock --style 0 --24h --hot", "clock --style 0 --24h --hot"),
            (
                "clock --style 5 --24h --weather --temp --calendar --color 255 0 128 --hot",
                "clock --style 5 --24h --weather --temp --calendar --color 255 0 128 --hot",
            ),
            (
                "clock --weather --temp --temperature -5 --condition rain",
                "clock --style 0 --weather --temp --temperature -5 --condition rain",
            ),
            (
                "alarm --slot 1 --time 07:30 --weekdays mon,wed --volume 70",
                "alarm --slot 1 --time 07:30 --weekdays mon,wed --volume 70",
            ),
            ("alarm --slot 2 --off", "alarm --slot 2 --off"),
        ];
        for (line, expected) in cases {
            let parsed = parse_command_line(line).unwrap();
            assert_eq!(command_line(&parsed), expected);
        }
        assert!(parse_command_line("channel vj").is_err());
        assert!(parse_command_line("raw --cmd zz").is_err());
        assert!(parse_command_line("clock --style 16").is_err());
        assert!(parse_command_line("clock --condition storm").is_err());
        assert!(parse_command_line("light 1 2 3 --effect nope").is_err());
        assert!(parse_command_line("alarm --time 25:00").is_err());
        assert!(parse_command_line("alarm --weekdays foo").is_err());
    }

    #[test]
    fn time_and_weekday_parsing() {
        assert_eq!(parse_hh_mm("07:30").unwrap(), (7, 30));
        assert_eq!(parse_hh_mm("23:59").unwrap(), (23, 59));
        assert!(parse_hh_mm("24:00").is_err());
        assert!(parse_hh_mm("7:60").is_err());
        assert!(parse_hh_mm("07").is_err());
        assert_eq!(parse_weekdays("sun,mon,tue,wed,thu,fri,sat").unwrap(), 0x7f);
        assert_eq!(parse_weekdays("mon,wed").unwrap(), 0x0a);
        assert_eq!(parse_weekdays("weekdays").unwrap(), 0x3e);
        assert_eq!(parse_weekdays("weekend").unwrap(), 0x41);
        assert!(parse_weekdays("").is_err());
        assert!(parse_weekdays("mon,xyz").is_err());
        assert_eq!(parse_light_effect("solid").unwrap(), 0);
        assert_eq!(parse_light_effect("no-mosquito").unwrap(), 3);
        assert_eq!(parse_light_effect("42").unwrap(), 42);
        assert!(parse_light_effect("256").is_err());
    }
}
