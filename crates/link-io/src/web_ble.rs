//! Browser Web Bluetooth transport (`navigator.bluetooth`) written in 100% pure Rust via `wasm-bindgen`.
//!
//! Connects to the RT-950 Pro BT513 module: service `0xFFE0`, characteristic `0xFFE1`
//! (notify + 20-byte writes paced 25 ms apart), optional LINK-15.1 speed unlock on `0xFF31`.

use std::cell::Cell;
use std::rc::Rc;

use ferrite_console_core::timing::{BLE_CHUNK, BLE_PACE_MS};
use futures::channel::mpsc;
use futures::StreamExt;
use js_sys::{Array, DataView, Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use crate::time::sleep_ms;
use crate::transport::{AsyncTransport, BoxFuture, TransportEvent};
use crate::{LinkError, TransportKind, BLE_CONTROL_UUID16, BLE_DATA_UUID16, BLE_SERVICE_UUID16};

#[wasm_bindgen]
extern "C" {
    type Bluetooth;
    #[wasm_bindgen(method, js_name = requestDevice)]
    fn request_device(this: &Bluetooth, options: &JsValue) -> Promise;

    type BluetoothDevice;
    #[wasm_bindgen(method, getter)]
    fn name(this: &BluetoothDevice) -> Option<String>;
    #[wasm_bindgen(method, getter)]
    fn gatt(this: &BluetoothDevice) -> BluetoothGatt;
    #[wasm_bindgen(method, js_name = addEventListener)]
    fn add_event_listener(this: &BluetoothDevice, event: &str, listener: &js_sys::Function);

    type BluetoothGatt;
    #[wasm_bindgen(method, getter)]
    fn connected(this: &BluetoothGatt) -> bool;
    #[wasm_bindgen(method)]
    fn connect(this: &BluetoothGatt) -> Promise;
    #[wasm_bindgen(method)]
    fn disconnect(this: &BluetoothGatt);

    type BluetoothGattServer;
    #[wasm_bindgen(method, js_name = getPrimaryService)]
    fn get_primary_service(this: &BluetoothGattServer, uuid: u32) -> Promise;

    type BluetoothGattService;
    #[wasm_bindgen(method, js_name = getCharacteristic)]
    fn get_characteristic(this: &BluetoothGattService, uuid: u32) -> Promise;

    type BluetoothGattCharacteristic;
    #[wasm_bindgen(method, js_name = startNotifications)]
    fn start_notifications(this: &BluetoothGattCharacteristic) -> Promise;
    #[wasm_bindgen(method, js_name = stopNotifications)]
    fn stop_notifications(this: &BluetoothGattCharacteristic) -> Promise;
    #[wasm_bindgen(method, js_name = writeValueWithoutResponse)]
    fn write_value_without_response(this: &BluetoothGattCharacteristic, value: &Uint8Array) -> Promise;
    #[wasm_bindgen(method, js_name = writeValue)]
    fn write_value(this: &BluetoothGattCharacteristic, value: &Uint8Array) -> Promise;
    #[wasm_bindgen(method, js_name = addEventListener)]
    fn add_event_listener(this: &BluetoothGattCharacteristic, event: &str, listener: &js_sys::Function);
}

fn js_err(e: JsValue) -> String {
    if let Ok(msg) = Reflect::get(&e, &JsValue::from_str("message")) {
        if let Some(s) = msg.as_string() {
            return s;
        }
    }
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}

/// Returns true if the current browser exposes `navigator.bluetooth`.
pub fn is_supported() -> bool {
    web_sys::window()
        .and_then(|w| Reflect::get(&w.navigator(), &JsValue::from_str("bluetooth")).ok())
        .is_some_and(|v| !v.is_undefined() && !v.is_null())
}

pub struct WebBleTransport {
    label: String,
    device: BluetoothDevice,
    service: BluetoothGattService,
    data_char: BluetoothGattCharacteristic,
    rx: mpsc::UnboundedReceiver<TransportEvent>,
    closing: Rc<Cell<bool>>,
    _notify_cb: Closure<dyn FnMut(JsValue)>,
    _disconnect_cb: Closure<dyn FnMut()>,
}

impl WebBleTransport {
    /// Prompt the user via Chrome/Edge's Web Bluetooth chooser for service `0xFFE0`.
    /// Must be called from a user gesture (e.g., button click).
    pub async fn request() -> Result<Self, LinkError> {
        let window = web_sys::window().ok_or_else(|| LinkError::Transport("No browser window".into()))?;
        let bt_val = Reflect::get(&window.navigator(), &JsValue::from_str("bluetooth"))
            .map_err(|e| LinkError::Transport(js_err(e)))?;
        if bt_val.is_undefined() || bt_val.is_null() {
            return Err(LinkError::Transport(
                "This browser has no Web Bluetooth support — use Chrome or Edge over HTTPS or localhost.".into(),
            ));
        }
        let bt: Bluetooth = bt_val.unchecked_into();

        // `{ filters: [{ services: [0xffe0] }] }`
        let services = Array::new();
        services.push(&JsValue::from_f64(BLE_SERVICE_UUID16 as f64));
        let filter = Object::new();
        let _ = Reflect::set(&filter, &JsValue::from_str("services"), &services);
        let filters = Array::new();
        filters.push(&filter);
        let opts = Object::new();
        let _ = Reflect::set(&opts, &JsValue::from_str("filters"), &filters);

        let dev_val = JsFuture::from(bt.request_device(&opts))
            .await
            .map_err(|e| LinkError::Transport(format!("Bluetooth selection cancelled or failed: {}", js_err(e))))?;
        let device: BluetoothDevice = dev_val.unchecked_into();

        let server_val = JsFuture::from(device.gatt().connect())
            .await
            .map_err(|e| LinkError::Transport(format!("GATT connect failed: {}", js_err(e))))?;
        let server: BluetoothGattServer = server_val.unchecked_into();

        let svc_val = JsFuture::from(server.get_primary_service(BLE_SERVICE_UUID16 as u32))
            .await
            .map_err(|e| LinkError::Transport(format!("Service FFE0 not found: {}", js_err(e))))?;
        let service: BluetoothGattService = svc_val.unchecked_into();

        let ch_val = JsFuture::from(service.get_characteristic(BLE_DATA_UUID16 as u32))
            .await
            .map_err(|e| LinkError::Transport(format!("Characteristic FFE1 not found: {}", js_err(e))))?;
        let data_char: BluetoothGattCharacteristic = ch_val.unchecked_into();

        let (ev_tx, ev_rx) = mpsc::unbounded();
        let closing = Rc::new(Cell::new(false));

        let tx_notify = ev_tx.clone();
        let notify_cb = Closure::wrap(Box::new(move |ev: JsValue| {
            if let Ok(target) = Reflect::get(&ev, &JsValue::from_str("target")) {
                if let Ok(val) = Reflect::get(&target, &JsValue::from_str("value")) {
                    if let Ok(dv) = val.dyn_into::<DataView>() {
                        let arr = Uint8Array::new_with_byte_offset_and_length(
                            &dv.buffer(),
                            dv.byte_offset() as u32,
                            dv.byte_length() as u32,
                        );
                        let bytes = arr.to_vec();
                        if !bytes.is_empty() {
                            let _ = tx_notify.unbounded_send(TransportEvent::Data(bytes));
                        }
                    }
                }
            }
        }) as Box<dyn FnMut(JsValue)>);
        data_char.add_event_listener("characteristicvaluechanged", notify_cb.as_ref().unchecked_ref());

        let tx_disc = ev_tx;
        let closing_disc = Rc::clone(&closing);
        let disconnect_cb = Closure::wrap(Box::new(move || {
            if !closing_disc.get() {
                let _ = tx_disc.unbounded_send(TransportEvent::Closed(
                    "Bluetooth disconnected (out of range or radio Bluetooth off).".into(),
                ));
            }
        }) as Box<dyn FnMut()>);
        device.add_event_listener("gattserverdisconnected", disconnect_cb.as_ref().unchecked_ref());

        JsFuture::from(data_char.start_notifications())
            .await
            .map_err(|e| LinkError::Transport(format!("Failed to start BLE notifications: {}", js_err(e))))?;

        let name = device.name().unwrap_or_else(|| "radio".into());
        Ok(Self {
            label: format!("Bluetooth: {name}"),
            device,
            service,
            data_char,
            rx: ev_rx,
            closing,
            _notify_cb: notify_cb,
            _disconnect_cb: disconnect_cb,
        })
    }
}

impl AsyncTransport for WebBleTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::Bluetooth
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn write<'a>(&'a mut self, bytes: &'a [u8]) -> BoxFuture<'a, Result<(), LinkError>> {
        let data = bytes.to_vec();
        let has_no_resp = Reflect::get(&self.data_char, &JsValue::from_str("writeValueWithoutResponse"))
            .ok()
            .is_some_and(|v| v.is_function());

        Box::pin(async move {
            for chunk in data.chunks(BLE_CHUNK) {
                let arr = Uint8Array::from(chunk);
                let prom = if has_no_resp {
                    self.data_char.write_value_without_response(&arr)
                } else {
                    self.data_char.write_value(&arr)
                };
                JsFuture::from(prom)
                    .await
                    .map_err(|e| LinkError::Disconnected(format!("Web Bluetooth write failed: {}", js_err(e))))?;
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
            let Ok(ctrl_val) = JsFuture::from(self.service.get_characteristic(BLE_CONTROL_UUID16 as u32)).await else {
                return false;
            };
            let ctrl: BluetoothGattCharacteristic = ctrl_val.unchecked_into();
            let mut token = [0u8; 20];
            token[..5].copy_from_slice(&[0x3F, 0x3F, 0x3F, 0x3F, 0x02]);
            if let Some(crypto) = web_sys::window().and_then(|w| w.crypto().ok()) {
                let _ = crypto.get_random_values_with_u8_array(&mut token[5..]);
            }
            let arr = Uint8Array::from(token.as_slice());
            JsFuture::from(ctrl.write_value(&arr)).await.is_ok()
        })
    }

    fn close<'a>(&'a mut self) -> BoxFuture<'a, ()> {
        self.closing.set(true);
        self.rx.close();
        Box::pin(async move {
            let _ = JsFuture::from(self.data_char.stop_notifications()).await;
            if self.device.gatt().connected() {
                self.device.gatt().disconnect();
            }
        })
    }
}

/// A transport dropped without `close` (a connect that failed) still lets go of the radio's Bluetooth link.
impl Drop for WebBleTransport {
    fn drop(&mut self) {
        self.closing.set(true);
        if self.device.gatt().connected() {
            self.device.gatt().disconnect();
        }
    }
}
