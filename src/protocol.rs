//! Divoom Timebox serial protocol (Bluetooth Classic RFCOMM).
//!
//! Frame: 01 | LEN_LO LEN_HI | CMD | PAYLOAD... | CS_LO CS_HI | 02
//! LEN = payload.len() + 3
//! CS  = (LEN_LO + LEN_HI + CMD + sum(payload)) & 0xFFFF  (little-endian)

pub const START: u8 = 0x01;
pub const END: u8 = 0x02;

// Command bytes (Timebox Evo / Divoom classic protocol)
pub const CMD_SET_DATE_TIME: u8 = 0x18;
pub const CMD_SET_HOT: u8 = 0x26;
pub const CMD_SET_TIME_TYPE: u8 = 0x2d;
pub const CMD_SET_ALARM: u8 = 0x43;
pub const CMD_SET_VIEW: u8 = 0x45;
pub const CMD_GET_VIEW: u8 = 0x46;
pub const CMD_SET_TEMP_WEATHER: u8 = 0x5f;
pub const CMD_SET_BRIGHTNESS: u8 = 0x74;
/// Device reply frame: `04 | command | 55 (ack) | data...`
pub const CMD_RESPONSE: u8 = 0x04;
pub const STATUS_ACK: u8 = 0x55;

pub fn checksum(payload: &[u8], cmd: u8) -> u16 {
    let len = (payload.len() as u16) + 3;
    let mut sum: u16 = (len & 0xff) + ((len >> 8) & 0xff) + (cmd as u16);
    for b in payload {
        sum = sum.wrapping_add(*b as u16);
    }
    sum
}

/// Build a frame. `escape` applies the legacy 0x01/0x02/0x03 byte-stuffing
/// (needed by some old Timebox firmware; Timebox Evo usually does not need it).
pub fn encode(cmd: u8, payload: &[u8], escape: bool) -> Vec<u8> {
    let len = (payload.len() as u16) + 3;
    let cs = checksum(payload, cmd);

    let mut body: Vec<u8> = Vec::with_capacity(2 + 1 + payload.len() + 2);
    body.extend_from_slice(&len.to_le_bytes());
    body.push(cmd);
    body.extend_from_slice(payload);
    body.extend_from_slice(&cs.to_le_bytes());

    let mut out: Vec<u8> = Vec::with_capacity(body.len() + 2 + 8);
    out.push(START);
    if escape {
        for b in body {
            match b {
                0x01 => out.extend_from_slice(&[0x03, 0x04]),
                0x02 => out.extend_from_slice(&[0x03, 0x05]),
                0x03 => out.extend_from_slice(&[0x03, 0x06]),
                _ => out.push(b),
            }
        }
    } else {
        out.extend_from_slice(&body);
    }
    out.push(END);
    out
}

/// Decode a single frame from a buffer (may contain leading/trailing noise).
/// Returns (cmd, payload) on success.
pub fn decode(buf: &[u8]) -> Option<(u8, Vec<u8>)> {
    // find start/end
    let start = buf.iter().position(|&b| b == START)?;
    let end_rel = buf[start + 1..].iter().position(|&b| b == END)?;
    let end = start + 1 + end_rel;
    let body = &buf[start + 1..end];
    if body.len() < 5 {
        return None;
    }
    // de-escape if it looks escaped (best-effort: try plain first)
    let (cmd, payload) = decode_body(body).or_else(|| decode_body(&unescape(body)))?;
    Some((cmd, payload))
}

fn decode_body(body: &[u8]) -> Option<(u8, Vec<u8>)> {
    if body.len() < 5 {
        return None;
    }
    let len = u16::from_le_bytes([body[0], body[1]]) as usize;
    let cmd = body[2];
    if len < 3 {
        return None;
    }
    let payload_len = len - 3;
    let needed = 2 + 1 + payload_len + 2;
    if body.len() < needed {
        return None;
    }
    let payload = body[3..3 + payload_len].to_vec();
    let cs_got = u16::from_le_bytes([body[3 + payload_len], body[3 + payload_len + 1]]);
    let cs_want = checksum(&payload, cmd);
    if cs_got != cs_want {
        return None;
    }
    Some((cmd, payload))
}

fn unescape(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i] == 0x03 && i + 1 < body.len() {
            match body[i + 1] {
                0x04 => {
                    out.push(0x01);
                    i += 2;
                    continue;
                }
                0x05 => {
                    out.push(0x02);
                    i += 2;
                    continue;
                }
                0x06 => {
                    out.push(0x03);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(body[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_brightness() {
        let frame = encode(0x74, &[50], false);
        assert_eq!(frame[0], START);
        assert_eq!(*frame.last().unwrap(), END);
        let (cmd, payload) = decode(&frame).expect("decode");
        assert_eq!(cmd, 0x74);
        assert_eq!(payload, vec![50]);
    }

    #[test]
    fn roundtrip_escaped() {
        // payload contains 0x01 which must be escaped
        let frame = encode(0x45, &[0x01, 0x01], true);
        assert!(frame.windows(2).any(|w| w == [0x03, 0x04]));
        let (cmd, payload) = decode(&frame).expect("decode");
        assert_eq!(cmd, 0x45);
        assert_eq!(payload, vec![0x01, 0x01]);
    }

    #[test]
    fn checksum_matches_known() {
        // brightness 50: len=4 (0x04 0x00), cmd=0x74, payload=0x32 => sum = 4+0+0x74+0x32 = 0xAA
        let cs = checksum(&[50], 0x74);
        assert_eq!(cs, 0x00AA);
    }
}
