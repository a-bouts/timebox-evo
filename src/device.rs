use crate::protocol;
use crate::transport::{self, Io, Stream};
use anyhow::Result;
use std::time::Duration;

/// Short read window after sending a frame: keeps the RFCOMM channel open until the
/// firmware has processed the command (and lets us consume any acknowledgement/status).
/// Closing the socket immediately after a view change can leave the Evo on the
/// Bluetooth logo until reboot.
const POST_SEND_READ_TIMEOUT: Duration = Duration::from_millis(250);

pub struct Divoom {
    stream: Option<Stream>,
    escape: bool,
    timeout: Duration,
}

pub enum Target {
    /// Linux RFCOMM by MAC address + channel.
    Rfcomm { mac: String, channel: u8 },
    /// Serial/tty device path (macOS /dev/cu.* or Linux /dev/rfcommN).
    Serial { path: String },
}

impl Target {
    pub fn describe(&self) -> String {
        match self {
            Target::Rfcomm { mac, channel } => format!("{mac} (RFCOMM channel {channel})"),
            Target::Serial { path } => path.clone(),
        }
    }
}

impl Divoom {
    pub fn connect(target: Target, escape: bool, timeout: Duration, dry_run: bool) -> Result<Self> {
        let stream = if dry_run {
            None
        } else {
            Some(match target {
                Target::Rfcomm { mac, channel } => {
                    transport::connect_rfcomm(&mac, channel, timeout)?
                }
                Target::Serial { path } => transport::connect_serial(&path, timeout)?,
            })
        };
        Ok(Self {
            stream,
            escape,
            timeout,
        })
    }

    pub fn send(&mut self, cmd: u8, payload: &[u8]) -> Result<()> {
        let frame = protocol::encode(cmd, payload, self.escape);
        match self.stream.as_mut() {
            Some(stream) => {
                stream.send_all(&frame)?;
                Self::wait_for_firmware(stream, self.timeout);
                Ok(())
            }
            None => {
                let hex: String = frame
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("frame: {hex}");
                Ok(())
            }
        }
    }

    /// Best-effort short read so the Evo finishes processing before disconnect.
    /// Failures here are ignored: many commands (e.g. view changes) send no reply.
    fn wait_for_firmware(stream: &mut Stream, timeout: Duration) {
        if stream.set_read_timeout(POST_SEND_READ_TIMEOUT).is_err() {
            return;
        }
        let mut buf = [0u8; 1024];
        for _ in 0..4 {
            match stream.recv_some(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if buf[..n].contains(&protocol::END) {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = stream.set_read_timeout(timeout);
    }

    /// Send a command and return the raw reply bytes read within the timeout window.
    pub fn send_and_read(&mut self, cmd: u8, payload: &[u8]) -> Result<Vec<u8>> {
        self.send(cmd, payload)?;
        let mut buf = [0u8; 1024];
        let mut out = Vec::new();
        if self.stream.is_none() {
            return Ok(Vec::new());
        }
        // read a few chunks until we see an END or timeout
        for _ in 0..8 {
            let n = self.stream.as_mut().unwrap().recv_some(&mut buf)?;
            if n == 0 {
                if !out.is_empty() {
                    break;
                }
                continue;
            }
            out.extend_from_slice(&buf[..n]);
            if out.contains(&protocol::END) {
                break;
            }
        }
        Ok(out)
    }

    pub fn set_brightness(&mut self, percent: u8) -> Result<()> {
        self.send(protocol::CMD_SET_BRIGHTNESS, &brightness_payload(percent))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_time(
        &mut self,
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        weekday: u8,
    ) -> Result<()> {
        self.send(
            protocol::CMD_SET_DATE_TIME,
            &time_payload(year, month, day, hour, minute, second, weekday),
        )
    }

    pub fn set_view(&mut self, view: u8, args: &[u8]) -> Result<()> {
        let mut payload = vec![view];
        payload.extend_from_slice(args);
        self.send(protocol::CMD_SET_VIEW, &payload)
    }

    /// Switch to the visualization channel (`45 04 TT`).
    pub fn set_visualization(&mut self, index: u8) -> Result<()> {
        self.send(protocol::CMD_SET_VIEW, &visualization_payload(index))
    }

    /// Switch to the VJ effects channel with effect 0..=15 (node-divoom-timebox-evo
    /// `VJEffectType`: 0 = Sparkles, 1 = Lava, ... 15 = RainbowShapes).
    pub fn set_vj(&mut self, effect: u8) -> Result<()> {
        self.send(protocol::CMD_SET_VIEW, &vj_payload(effect.min(15)))
    }

    /// Switch to the scoreboard channel (`45 06 00 RRRR BBBB`, scores 0..=999 LSB first).
    pub fn set_scoreboard(&mut self, red: u16, blue: u16) -> Result<()> {
        self.send(
            protocol::CMD_SET_VIEW,
            &scoreboard_payload(red.min(999), blue.min(999)),
        )
    }

    /// Send the complete light view payload (`0x45`) directly.
    pub fn set_light(
        &mut self,
        r: u8,
        g: u8,
        b: u8,
        brightness: u8,
        effect: u8,
        power: bool,
    ) -> Result<()> {
        self.send(
            protocol::CMD_SET_VIEW,
            &light_payload(r, g, b, brightness, effect, power),
        )
    }

    pub fn raw(&mut self, cmd: u8, payload: &[u8]) -> Result<Vec<u8>> {
        self.send_and_read(cmd, payload)
    }
}

/// `0x74` payload: `[brightness 0-100]`.
pub fn brightness_payload(percent: u8) -> [u8; 1] {
    [percent.min(100)]
}

/// `0x18` payload matching hass-divoom `send_datetime`:
/// `[year%100, year/100, month, day, hour, minute, second, weekday]`
/// with weekday 0 = Sunday .. 6 = Saturday (`libc::tm.tm_wday`).
pub fn time_payload(
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    weekday: u8,
) -> [u8; 8] {
    [
        (year % 100) as u8,
        (year / 100) as u8,
        month,
        day,
        hour,
        minute,
        second,
        weekday % 7,
    ]
}

/// Complete `0x45` payload matching hass-divoom `show_light`:
/// `[0x01, r, g, b, brightness, effect, power, 0x00, 0x00, 0x00]`.
pub fn light_payload(r: u8, g: u8, b: u8, brightness: u8, effect: u8, power: bool) -> [u8; 10] {
    [
        0x01,
        r,
        g,
        b,
        brightness,
        effect,
        u8::from(power),
        0x00,
        0x00,
        0x00,
    ]
}

/// `0x45` payload for the visualization channel: `[0x04, index]`.
pub fn visualization_payload(index: u8) -> [u8; 2] {
    [0x04, index]
}

/// `0x45` payload for the VJ effects channel: `[0x03, effect]`.
pub fn vj_payload(effect: u8) -> [u8; 2] {
    [0x03, effect.min(15)]
}

/// `0x45` payload for the scoreboard channel: `[0x06, 0x00, red_lo, red_hi, blue_lo, blue_hi]`.
pub fn scoreboard_payload(red: u16, blue: u16) -> [u8; 6] {
    let red = red.min(999);
    let blue = blue.min(999);
    [
        0x06,
        0x00,
        (red & 0xff) as u8,
        (red >> 8) as u8,
        (blue & 0xff) as u8,
        (blue >> 8) as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(cmd: u8, payload: &[u8]) -> String {
        protocol::encode(cmd, payload, false)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn brightness_frame() {
        assert_eq!(
            frame(0x74, &brightness_payload(50)),
            "01 04 00 74 32 aa 00 02"
        );
    }

    #[test]
    fn datetime_frame_2026_12_28_monday() {
        // 2026-12-28 06:31:00, Monday => weekday = 1
        let p = time_payload(2026, 12, 28, 6, 31, 0, 1);
        assert_eq!(p, [26, 20, 12, 28, 6, 31, 0, 1]);
        assert_eq!(
            frame(0x18, &p),
            "01 0b 00 18 1a 14 0c 1c 06 1f 00 01 9f 00 02"
        );
    }

    #[test]
    fn light_frame() {
        let p = light_payload(10, 20, 30, 100, 0, true);
        assert_eq!(
            frame(0x45, &p),
            "01 0d 00 45 01 0a 14 1e 64 00 01 00 00 00 f4 00 02"
        );
    }

    #[test]
    fn visualization_frame() {
        assert_eq!(
            frame(0x45, &visualization_payload(0)),
            "01 05 00 45 04 00 4e 00 02"
        );
        assert_eq!(
            frame(0x45, &visualization_payload(7)),
            "01 05 00 45 04 07 55 00 02"
        );
    }

    #[test]
    fn vj_frame() {
        assert_eq!(frame(0x45, &vj_payload(0)), "01 05 00 45 03 00 4d 00 02");
        assert_eq!(frame(0x45, &vj_payload(15)), "01 05 00 45 03 0f 5c 00 02");
    }

    #[test]
    fn scoreboard_frame() {
        assert_eq!(
            frame(0x45, &scoreboard_payload(0, 0)),
            "01 09 00 45 06 00 00 00 00 00 54 00 02"
        );
        assert_eq!(
            frame(0x45, &scoreboard_payload(12, 34)),
            "01 09 00 45 06 00 0c 00 22 00 82 00 02"
        );
    }
}
