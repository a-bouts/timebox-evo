use crate::device::Target;
use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};

pub fn resolve_name(name: &str, channel: u8) -> Result<Target> {
    let name = name.trim();
    if name.is_empty() {
        return Err(anyhow!("device name is empty"));
    }

    // If the user passed a path-like name, treat it as a serial device directly.
    if name.starts_with('/') {
        return Ok(Target::Serial {
            path: name.to_string(),
        });
    }

    // If it looks like a MAC address, use RFCOMM directly (convenience).
    if looks_like_mac(name) {
        return Ok(Target::Rfcomm {
            mac: name.to_string(),
            channel,
        });
    }

    let mut candidates = scan_serial_candidates(name)?;

    if candidates.is_empty() {
        // Linux fallback: try resolving via bluetoothctl to a MAC address.
        #[cfg(target_os = "linux")]
        {
            if let Some(mac) = resolve_mac_via_bluetoothctl(name) {
                return Ok(Target::Rfcomm { mac, channel });
            }
        }

        let hint = list_hint();
        return Err(anyhow!(
            "no serial device matching name '{}' was found.\n\
             - On macOS: pair the device in Bluetooth settings, then look for /dev/cu.* (e.g. --name Timebox-Evo or --device /dev/cu.Timebox-Evo-SerialPort).\n\
             - On Linux: use --mac <address> (or bind /dev/rfcommN).\n\
             {}",
            name,
            hint
        ));
    }

    // Prefer cu.* (macOS callout, doesn't block on DCD) over tty.*
    candidates.sort_by_key(|p| rank(p.as_path()));
    let chosen = candidates.remove(0);
    Ok(Target::Serial {
        path: chosen.to_string_lossy().into_owned(),
    })
}

fn rank(path: &Path) -> u8 {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if name.starts_with("cu.") {
        0
    } else if name.starts_with("rfcomm") {
        1
    } else if name.starts_with("tty.") {
        2
    } else {
        3
    }
}

fn scan_serial_candidates(name: &str) -> Result<Vec<PathBuf>> {
    let needle = normalize(name);
    let mut out = Vec::new();
    let dir = match std::fs::read_dir("/dev") {
        Ok(d) => d,
        Err(_) => return Ok(out),
    };
    for entry in dir.flatten() {
        let fname = entry.file_name();
        let Some(fname) = fname.to_str() else {
            continue;
        };
        if !(fname.starts_with("cu.") || fname.starts_with("tty.") || fname.starts_with("rfcomm")) {
            continue;
        }
        let hay = normalize(fname);
        if hay.contains(&needle) {
            out.push(entry.path());
        }
    }
    Ok(out)
}

fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn looks_like_mac(s: &str) -> bool {
    let parts: Vec<&str> = s.trim().split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
}

fn list_hint() -> String {
    let mut names: Vec<String> = std::fs::read_dir("/dev")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("cu.") || n.starts_with("tty.") || n.starts_with("rfcomm"))
        .collect();
    names.sort();
    if names.is_empty() {
        "No /dev/cu.* or /dev/tty.* serial devices found.".to_string()
    } else {
        let shown: Vec<String> = names.into_iter().take(20).collect();
        format!("Available serial devices: {}", shown.join(", "))
    }
}

#[cfg(target_os = "linux")]
fn resolve_mac_via_bluetoothctl(name: &str) -> Option<String> {
    // Best-effort: `bluetoothctl devices` outputs lines like:
    // "Device AA:BB:CC:DD:EE:FF Timebox-Evo"
    let output = std::process::Command::new("bluetoothctl")
        .arg("devices")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let needle = normalize(name);
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        // format: Device <MAC> <Name...>
        let mut parts = line.split_whitespace();
        let Some(tag) = parts.next() else { continue };
        if tag != "Device" {
            continue;
        }
        let Some(mac) = parts.next() else { continue };
        let dev_name: String = parts.collect::<Vec<_>>().join(" ");
        if dev_name.is_empty() {
            continue;
        }
        let hay = normalize(&dev_name);
        if hay.contains(&needle) || needle.contains(&hay) {
            return Some(mac.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips() {
        assert_eq!(normalize("Timebox-Evo"), "timeboxevo");
        assert_eq!(
            normalize("cu.Timebox-Evo-SerialPort"),
            "cutimeboxevoserialport"
        );
    }

    #[test]
    fn mac_detection() {
        assert!(looks_like_mac("11:75:58:AA:BB:CC"));
        assert!(!looks_like_mac("Timebox-Evo"));
    }
}
