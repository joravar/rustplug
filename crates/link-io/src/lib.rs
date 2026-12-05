//! Pure-Rust transport abstraction and Ferrite Link Protocol v1 driver.
//!
//! Supports:
//! - In-memory `DemoRadio` on all targets (native & browser WASM)
//! - Native USB-serial cable (`serialport`, zero `libudev` dependency)
//! - Optional native Bluetooth (`btleplug`, `--features native-ble`)
//! - Browser Web Serial (`navigator.serial`) and Web Bluetooth (`navigator.bluetooth`) on `wasm32`

pub mod bootloader;
pub mod client;
pub mod features;
pub mod kiss;
pub mod rigctl;
pub mod scope;
#[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
pub mod native_ble;
#[cfg(not(target_arch = "wasm32"))]
pub mod native_serial;
pub mod sim_transport;
pub mod time;
pub mod transport;
#[cfg(target_arch = "wasm32")]
pub mod web_ble;
#[cfg(target_arch = "wasm32")]
pub mod web_serial;

use std::collections::BTreeMap;

use ferrite_console_core::answers::{hello_payload_lz, status_text, Hello, Info};
use ferrite_console_core::channels::MAX_CHANNELS;
use ferrite_console_core::demo::DemoRadio;
use ferrite_console_core::link::{msg, what, Status};
use ferrite_console_core::plan::{Problem, Set};
use ferrite_console_core::radioside::MAX_ZONES;
use ferrite_console_core::session::{Answer, Session};
use thiserror::Error;

pub use bootloader::{
    backup_stock_via_reader, flash_update_via_bootloader, migrate_layout_v2_to_v3,
    restore_stock_over_cable, run_firmware_update_flow, write_ffw_spi_parts,
    FirmwareUpdateOutcome, StockBackupOutcome,
};
pub use client::{AsyncLink, ConnectState, PendingAuth};
pub use features::{ContactEntry, SatelliteRadioState, UnsolicitedFrame};
pub use sim_transport::SimAsyncTransport;
pub use transport::{AsyncTransport, DemoAsyncTransport, TransportEvent};

pub const CLIENT_NAME: &str = "RustPlug";

/// USB vendor IDs of common programming cable chips (CH340, CP210x, FTDI, Prolific).
pub const CABLE_USB_VIDS: [(u16, &str); 4] = [
    (0x1a86, "CH340"),
    (0x10c4, "CP210x"),
    (0x0403, "FTDI"),
    (0x067b, "Prolific"),
];

/// BLE GATT UUIDs for the RT-950 Pro BT513 module.
pub const BLE_SERVICE_UUID16: u16 = 0xffe0;
pub const BLE_DATA_UUID16: u16 = 0xffe1;
pub const BLE_CONTROL_UUID16: u16 = 0xff31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportKind {
    Demo,
    Cable,
    Bluetooth,
}

/// Discovered serial port (native desktop picker).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortInfo {
    pub name: String,
    pub detail: String,
    pub is_cable_chip: bool,
}

/// Discovered Bluetooth radio (native desktop picker).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BleDeviceInfo {
    pub id: String,
    pub name: String,
    pub rssi: Option<i16>,
}

/// Result of a safe backup-first write operation for channels & zones.
#[derive(Clone, Debug)]
pub struct WriteOutcome {
    /// Fresh snapshot read from the radio immediately before writing.
    pub backup: Set,
    /// Fresh snapshot read back from the radio after `END`.
    pub readback: Set,
    /// Number of ops + positions written.
    pub ops_written: usize,
    /// True when readback matches the intended `Set` with zero remaining diff ops.
    pub verified: bool,
}

/// Result of a safe backup-first write operation for range presets.
#[derive(Clone, Debug)]
pub struct PresetWriteOutcome {
    pub backup: Vec<ferrite_console_core::presets::PresetView>,
    pub readback: Vec<ferrite_console_core::presets::PresetView>,
    pub ops_written: usize,
    pub verified: bool,
}

/// Result of a safe backup-first write operation for radio settings.
#[derive(Clone, Debug)]
pub struct SettingsWriteOutcome {
    pub backup: (Vec<u8>, ferrite_console_core::settings::Extras),
    pub readback: (Vec<u8>, ferrite_console_core::settings::Extras),
    pub verified: bool,
}

#[derive(Debug, Error)]
pub enum LinkError {
    #[error("payload exceeds maximum link frame size")]
    PayloadTooLong,
    #[error("radio did not answer request 0x{ty:02x}")]
    NoAnswer { ty: u8 },
    #[error("timed out waiting for radio response to 0x{ty:02x}")]
    Timeout { ty: u8 },
    #[error("radio refused request 0x{ty:02x}: {reason}")]
    RadioStatus { ty: u8, status: u8, reason: String },
    #[error("malformed {what} answer from radio")]
    Malformed { what: &'static str },
    #[error("unsupported radio protocol version {0}")]
    UnsupportedProtocol(u8),
    #[error("write refused by firmware dry-run ({} problem(s))", .0.len())]
    PlanRefused(Vec<Problem>),
    #[error("disconnected: {0}")]
    Disconnected(String),
    #[error("{0}")]
    Transport(String),
}

impl LinkError {
    /// The radio answered "unknown type": it doesn't have this feature at all (the Demo radio, or older firmware),
    /// as against refusing this particular request.
    pub fn is_unsupported(&self) -> bool {
        matches!(self, LinkError::RadioStatus { status, .. } if *status == Status::UnknownType as u8)
    }
}

/// Synchronous byte-exchange transport (kept for quick unit tests / DemoRadio).
pub trait SyncTransport {
    fn name(&self) -> &str;
    fn exchange(&mut self, tx: &[u8]) -> Result<Vec<u8>, LinkError>;
}

/// Synchronous in-memory demo radio.
pub struct DemoTransport {
    radio: DemoRadio,
}

impl Default for DemoTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl DemoTransport {
    pub fn new() -> Self {
        Self { radio: DemoRadio::new() }
    }
}

impl SyncTransport for DemoTransport {
    fn name(&self) -> &str {
        "Demo Radio (in-memory)"
    }

    fn exchange(&mut self, tx: &[u8]) -> Result<Vec<u8>, LinkError> {
        Ok(self.radio.feed(tx))
    }
}

/// Synchronous link client over `SyncTransport`.
pub struct LinkClient<T: SyncTransport> {
    transport: T,
    session: Session,
    clock_ms: f64,
    pub hello: Hello,
    pub info: Info,
}

impl<T: SyncTransport> LinkClient<T> {
    pub fn connect(mut transport: T) -> Result<Self, LinkError> {
        let mut session = Session::new();
        let mut clock_ms = 1_000.0;

        let _ = transport.exchange(&Session::opening())?;
        session.discard();
        let sync = session.take_cable(clock_ms);
        let _ = transport.exchange(&sync)?;
        clock_ms += 50.0;

        let hello_ans = Self::ask_raw(
            &mut transport,
            &mut session,
            &mut clock_ms,
            msg::HELLO,
            &hello_payload_lz(CLIENT_NAME, false),
        )?;
        let hello = Hello::parse(&hello_ans.rest).ok_or(LinkError::Malformed { what: "HELLO" })?;
        if !hello.current() {
            return Err(LinkError::UnsupportedProtocol(hello.protocol));
        }

        let info_ans = Self::ask_raw(&mut transport, &mut session, &mut clock_ms, msg::INFO, &[])?;
        let info = Info::parse(&info_ans.rest).ok_or(LinkError::Malformed { what: "INFO" })?;

        Ok(Self { transport, session, clock_ms, hello, info })
    }

    pub fn transport_name(&self) -> &str {
        self.transport.name()
    }

    fn ask_raw(
        transport: &mut T,
        session: &mut Session,
        clock_ms: &mut f64,
        ty: u8,
        payload: &[u8],
    ) -> Result<Answer, LinkError> {
        *clock_ms += 10.0;
        let req = session.request(ty, payload, *clock_ms).map_err(|_| LinkError::PayloadTooLong)?;
        let rx = transport.exchange(&req.wire)?;
        let answers = session.feed(&rx);
        let ans = answers
            .into_iter()
            .find(|a| a.answers(ty, req.seq))
            .ok_or(LinkError::NoAnswer { ty })?;

        if ans.status != Status::Ok as u8 {
            return Err(LinkError::RadioStatus {
                ty,
                status: ans.status,
                reason: status_text(ans.status, &ans.rest),
            });
        }
        Ok(ans)
    }

    pub fn read_many(&mut self, what_id: u8, first: u16, end: u16) -> Result<BTreeMap<u16, Vec<u8>>, LinkError> {
        let mut out = BTreeMap::new();
        let mut at = first;

        while at < end {
            let count = end - at;
            let mut payload = [0u8; 5];
            payload[0] = what_id;
            payload[1..3].copy_from_slice(&at.to_le_bytes());
            payload[3..5].copy_from_slice(&count.to_le_bytes());

            let ans = Self::ask_raw(
                &mut self.transport,
                &mut self.session,
                &mut self.clock_ms,
                msg::READ_MANY,
                &payload,
            )?;

            if ans.rest.len() < 2 {
                return Err(LinkError::Malformed { what: "READ_MANY" });
            }
            let next = u16::from_le_bytes([ans.rest[0], ans.rest[1]]);
            let mut off = 2usize;
            while off + 3 <= ans.rest.len() {
                let idx = u16::from_le_bytes([ans.rest[off], ans.rest[off + 1]]);
                let len = ans.rest[off + 2] as usize;
                off += 3;
                if off + len > ans.rest.len() {
                    return Err(LinkError::Malformed { what: "READ_MANY record" });
                }
                out.insert(idx, ans.rest[off..off + len].to_vec());
                off += len;
            }
            if next <= at {
                break;
            }
            at = next;
        }
        Ok(out)
    }

    pub fn read_channels_and_zones(&mut self) -> Result<(Set, Vec<String>), LinkError> {
        let zone_map = self.read_many(what::ZONE, 0, MAX_ZONES as u16)?;
        let chan_map = self.read_many(what::CHANNEL, 0, MAX_CHANNELS)?;

        let zones: Vec<Vec<u8>> = zone_map.into_values().collect();
        let channels: Vec<Vec<u8>> = chan_map.into_values().collect();
        Ok(Set::from_records(&zones, &channels))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_connect_and_read_channels() {
        let mut client = LinkClient::connect(DemoTransport::new()).expect("connect to demo radio");
        assert!(client.hello.current());
        assert!(client.info.channels > 0);

        let (set, bad) = client.read_channels_and_zones().expect("read demo channels");
        assert!(bad.is_empty(), "unexpected decode warnings: {bad:?}");
        assert_eq!(set.channels.len(), client.info.channels as usize);
        assert_eq!(set.zones.len(), client.info.zones as usize);
    }

    #[test]
    fn demo_radio_lacking_a_feature_is_unsupported_not_an_error() {
        let mut c = LinkClient::connect(DemoTransport::new()).expect("connect to demo radio");
        // The clock (0x63) is one of the requests the Demo radio doesn't model.
        let err = LinkClient::ask_raw(&mut c.transport, &mut c.session, &mut c.clock_ms, 0x63, &[0; 4])
            .err()
            .expect("the demo radio has no clock");
        assert!(err.is_unsupported(), "{err}");

        let refused = LinkError::RadioStatus { ty: 0x63, status: Status::BadArg as u8, reason: "bad".into() };
        assert!(!refused.is_unsupported());
        assert!(!LinkError::Timeout { ty: 0x63 }.is_unsupported());
    }
}
