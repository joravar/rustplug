//! Optional native Bluetooth (BT513) transport via `btleplug` (`--features native-ble`).
//!
//! Service `FFE0`, data characteristic `FFE1` (notify + write-without-response, 20-byte chunks
//! 25 ms apart), optional LINK-15.1 speed unlock on `FF31`.

use std::time::Duration;

use btleplug::api::bleuuid::uuid_from_u16;
use btleplug::api::{
    Central as _, CharPropFlags, Characteristic, Manager as _, Peripheral as _, ScanFilter, WriteType,
};
use btleplug::platform::{Manager, Peripheral};
use ferrite_console_core::timing::{BLE_CHUNK, BLE_PACE_MS};
use futures::channel::mpsc;
use futures::StreamExt;
use uuid::Uuid;

use crate::time::sleep_ms;
use crate::transport::{AsyncTransport, BoxFuture, TransportEvent};
use crate::{
    BleDeviceInfo, LinkError, TransportKind, BLE_CONTROL_UUID16, BLE_DATA_UUID16, BLE_SERVICE_UUID16,
};

const SERVICE: Uuid = uuid_from_u16(BLE_SERVICE_UUID16);
const DATA: Uuid = uuid_from_u16(BLE_DATA_UUID16);
const CONTROL: Uuid = uuid_from_u16(BLE_CONTROL_UUID16);
const RADIO_NAME: &str = "walkie-talkie";

/// Scan briefly for nearby BT513 radios advertising `FFE0` or `"walkie-talkie"`.
pub async fn scan_ble_radios(scan_ms: u64) -> Result<Vec<BleDeviceInfo>, LinkError> {
    let manager = Manager::new()
        .await
        .map_err(|e| LinkError::Transport(format!("Bluetooth unavailable: {e}")))?;
    let adapter = manager
        .adapters()
        .await
        .map_err(|e| LinkError::Transport(format!("Bluetooth adapter error: {e}")))?
        .into_iter()
        .next()
        .ok_or_else(|| LinkError::Transport("No Bluetooth adapter found".into()))?;

    adapter
        .start_scan(ScanFilter::default())
        .await
        .map_err(|e| LinkError::Transport(format!("Couldn't start Bluetooth scan: {e}")))?;
    tokio::time::sleep(Duration::from_millis(scan_ms)).await;
    let _ = adapter.stop_scan().await;

    let mut out = Vec::new();
    for p in adapter
        .peripherals()
        .await
        .map_err(|e| LinkError::Transport(e.to_string()))?
    {
        let Ok(Some(props)) = p.properties().await else { continue };
        let is_radio =
            props.services.contains(&SERVICE) || props.local_name.as_deref() == Some(RADIO_NAME);
        if is_radio {
            out.push(BleDeviceInfo {
                id: p.id().to_string(),
                name: props.local_name.unwrap_or_else(|| "radio".into()),
                rssi: props.rssi,
            });
        }
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.rssi.unwrap_or(i16::MIN)));
    Ok(out)
}

pub struct NativeBleTransport {
    label: String,
    peripheral: Peripheral,
    data_char: Characteristic,
    control_char: Option<Characteristic>,
    rx: mpsc::UnboundedReceiver<TransportEvent>,
    notif_task: Option<tokio::task::JoinHandle<()>>,
}

impl NativeBleTransport {
    /// Connect to a previously scanned Bluetooth radio by its platform device ID.
    pub async fn open(id: &str) -> Result<Self, LinkError> {
        let manager = Manager::new()
            .await
            .map_err(|e| LinkError::Transport(format!("Bluetooth unavailable: {e}")))?;
        let adapter = manager
            .adapters()
            .await
            .map_err(|e| LinkError::Transport(e.to_string()))?
            .into_iter()
            .next()
            .ok_or_else(|| LinkError::Transport("No Bluetooth adapter found".into()))?;

        let peripheral = adapter
            .peripherals()
            .await
            .map_err(|e| LinkError::Transport(e.to_string()))?
            .into_iter()
            .find(|p| p.id().to_string().eq_ignore_ascii_case(id))
            .ok_or_else(|| LinkError::Transport(format!("Bluetooth radio {id} not found; scan again.")))?;

        peripheral
            .connect()
            .await
            .map_err(|e| LinkError::Transport(format!("Bluetooth connect failed: {e}")))?;
        peripheral
            .discover_services()
            .await
            .map_err(|e| LinkError::Transport(format!("GATT service discovery failed: {e}")))?;

        let chars = peripheral.characteristics();
        let data_char = chars
            .iter()
            .find(|c| c.uuid == DATA)
            .cloned()
            .ok_or_else(|| LinkError::Transport("Radio missing GATT characteristic FFE1".into()))?;
        let control_char = chars.iter().find(|c| c.uuid == CONTROL).cloned();

        peripheral
            .subscribe(&data_char)
            .await
            .map_err(|e| LinkError::Transport(format!("Failed to subscribe to FFE1: {e}")))?;

        let mut stream = peripheral
            .notifications()
            .await
            .map_err(|e| LinkError::Transport(format!("Failed to open GATT notifications: {e}")))?;

        let (ev_tx, ev_rx) = mpsc::unbounded();
        let notif_task = tokio::spawn(async move {
            while let Some(n) = stream.next().await {
                if n.uuid == DATA && !n.value.is_empty() {
                    if ev_tx.unbounded_send(TransportEvent::Data(n.value)).is_err() {
                        break;
                    }
                }
            }
            let _ = ev_tx.unbounded_send(TransportEvent::Closed("Bluetooth disconnected.".into()));
        });

        let name = peripheral
            .properties()
            .await
            .ok()
            .flatten()
            .and_then(|p| p.local_name)
            .unwrap_or_else(|| "radio".into());

        Ok(Self {
            label: format!("Bluetooth: {name}"),
            peripheral,
            data_char,
            control_char,
            rx: ev_rx,
            notif_task: Some(notif_task),
        })
    }
}

impl AsyncTransport for NativeBleTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::Bluetooth
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn write<'a>(&'a mut self, bytes: &'a [u8]) -> BoxFuture<'a, Result<(), LinkError>> {
        let data = bytes.to_vec();
        let write_type = if self.data_char.properties.contains(CharPropFlags::WRITE_WITHOUT_RESPONSE) {
            WriteType::WithoutResponse
        } else {
            WriteType::WithResponse
        };
        Box::pin(async move {
            for chunk in data.chunks(BLE_CHUNK) {
                self.peripheral
                    .write(&self.data_char, chunk, write_type)
                    .await
                    .map_err(|e| LinkError::Disconnected(format!("BLE write failed: {e}")))?;
                sleep_ms(BLE_PACE_MS).await;
            }
            Ok(())
        })
    }

    fn recv<'a>(&'a mut self) -> BoxFuture<'a, Option<TransportEvent>> {
        Box::pin(async move { self.rx.next().await })
    }

    fn ble_unlock<'a>(&'a mut self) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let Some(ctrl) = &self.control_char else { return false };
            // LINK-15.1: `3F 3F 3F 3F 02` + 15 pseudo-random bytes written with response.
            let mut token = [0u8; 20];
            token[..5].copy_from_slice(&[0x3F, 0x3F, 0x3F, 0x3F, 0x02]);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0x9E37_79B9_7F4A_7C15);
            let mut x = (nanos as u64) ^ ((nanos >> 64) as u64).rotate_left(17);
            for b in &mut token[5..] {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                *b = x as u8;
            }
            self.peripheral
                .write(ctrl, &token, WriteType::WithResponse)
                .await
                .is_ok()
        })
    }

    fn close<'a>(&'a mut self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(t) = self.notif_task.take() {
                t.abort();
            }
            let _ = self.peripheral.unsubscribe(&self.data_char).await;
            let _ = self.peripheral.disconnect().await;
            self.rx.close();
        })
    }
}
