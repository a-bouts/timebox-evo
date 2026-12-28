//! Local control of a Divoom Timebox Evo over Bluetooth Classic (RFCOMM / serial),
//! without the Divoom cloud.
//!
//! Protocol framing and payloads are inspired by `hass-divoom` and
//! `node-divoom-timebox-evo`. This is an unofficial project, not affiliated
//! with or endorsed by Divoom.

pub mod device;
pub mod protocol;
pub mod resolve;
pub mod server;
pub mod transport;
