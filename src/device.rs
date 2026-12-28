use crate::protocol;
use crate::transport::{self, Io, Stream};
use anyhow::Result;
use std::time::Duration;

pub struct Divoom {
    stream: Stream,
    escape: bool,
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
    pub fn connect(target: Target, escape: bool, timeout: Duration) -> Result<Self> {
        let stream = match target {
            Target::Rfcomm { mac, channel } => transport::connect_rfcomm(&mac, channel, timeout)?,
            Target::Serial { path } => transport::connect_serial(&path, timeout)?,
        };
        Ok(Self { stream, escape })
    }

    pub fn send(&mut self, cmd: u8, payload: &[u8]) -> Result<()> {
        let frame = protocol::encode(cmd, payload, self.escape);
        self.stream.send_all(&frame)
    }

    /// Send a command and return the raw reply bytes read within the timeout window.
    pub fn send_and_read(&mut self, cmd: u8, payload: &[u8]) -> Result<Vec<u8>> {
        self.send(cmd, payload)?;
        let mut buf = [0u8; 1024];
        let mut out = Vec::new();
        // read a few chunks until we see an END or timeout
        for _ in 0..8 {
            let n = self.stream.recv_some(&mut buf)?;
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
        let p = percent.min(100);
        self.send(crate::protocol::CMD_SET_BRIGHTNESS, &[p])
    }

    pub fn set_time(
        &mut self,
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<()> {
        // Matches hass-divoom show_datetime:
        // [year/100%100, year%100, month, day, hour, minute, second, 0x00]
        let payload = vec![
            ((year / 100) % 100) as u8,
            (year % 100) as u8,
            month,
            day,
            hour,
            minute,
            second,
            0x00,
        ];
        self.send(crate::protocol::CMD_SET_DATE_TIME, &payload)
    }

    pub fn set_view(&mut self, view: u8, args: &[u8]) -> Result<()> {
        let mut payload = vec![view];
        payload.extend_from_slice(args);
        self.send(crate::protocol::CMD_SET_VIEW, &payload)
    }

    pub fn set_light_color(&mut self, r: u8, g: u8, b: u8) -> Result<()> {
        // set light color command 0x47: [r,g,b]
        self.send(crate::protocol::CMD_SET_LIGHT_COLOR, &[r, g, b])
    }

    pub fn raw(&mut self, cmd: u8, payload: &[u8]) -> Result<Vec<u8>> {
        self.send_and_read(cmd, payload)
    }
}
