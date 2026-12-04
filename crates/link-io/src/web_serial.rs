//! Browser Web Serial transport (`navigator.serial`) written in 100% pure Rust via `wasm-bindgen`.
//!
//! Filters for common USB-serial programming cable chips (CH340, CP210x, FTDI, Prolific),
//! opens at 115200 8N1 with a 64 KB buffer, recovers from non-fatal framing/overrun errors,
//! and feeds bytes into an async channel for `AsyncLink`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ferrite_console_core::timing::CABLE_BAUD;
use futures::channel::mpsc;
use futures::StreamExt;
use js_sys::{Array, Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};

use crate::transport::{AsyncTransport, BoxFuture, TransportEvent};
use crate::{LinkError, TransportKind, CABLE_USB_VIDS};

const NON_FATAL_ERRORS: [&str; 4] = ["BufferOverrunError", "FramingError", "ParityError", "BreakError"];

#[wasm_bindgen]
extern "C" {
    type Serial;
    #[wasm_bindgen(method, js_name = requestPort)]
    fn request_port(this: &Serial, options: &JsValue) -> Promise;

    type SerialPort;
    #[wasm_bindgen(method)]
    fn open(this: &SerialPort, options: &JsValue) -> Promise;
    #[wasm_bindgen(method)]
    fn close(this: &SerialPort) -> Promise;
    #[wasm_bindgen(method, getter)]
    fn readable(this: &SerialPort) -> JsValue;
    #[wasm_bindgen(method, getter)]
    fn writable(this: &SerialPort) -> JsValue;
    #[wasm_bindgen(method, js_name = getInfo)]
    fn get_info(this: &SerialPort) -> JsValue;
    #[wasm_bindgen(method, js_name = addEventListener)]
    fn add_event_listener(this: &SerialPort, event: &str, listener: &js_sys::Function);
    #[wasm_bindgen(method, js_name = removeEventListener)]
    fn remove_event_listener(this: &SerialPort, event: &str, listener: &js_sys::Function);

    type ReadableStreamLike;
    #[wasm_bindgen(method, js_name = getReader)]
    fn get_reader(this: &ReadableStreamLike) -> StreamReader;

    type StreamReader;
    #[wasm_bindgen(method)]
    fn read(this: &StreamReader) -> Promise;
    #[wasm_bindgen(method)]
    fn cancel(this: &StreamReader) -> Promise;
    #[wasm_bindgen(method, js_name = releaseLock)]
    fn release_lock(this: &StreamReader);

    type WritableStreamLike;
    #[wasm_bindgen(method, js_name = getWriter)]
    fn get_writer(this: &WritableStreamLike) -> StreamWriter;

    type StreamWriter;
    #[wasm_bindgen(method)]
    fn write(this: &StreamWriter, chunk: &Uint8Array) -> Promise;
    #[wasm_bindgen(method, js_name = releaseLock)]
    fn release_lock(this: &StreamWriter);
}

fn js_err(e: JsValue) -> String {
    if let Ok(msg) = Reflect::get(&e, &JsValue::from_str("message")) {
        if let Some(s) = msg.as_string() {
            return s;
        }
    }
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}

fn js_err_name(e: &JsValue) -> String {
    Reflect::get(e, &JsValue::from_str("name"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}

/// Returns true if the current browser exposes `navigator.serial` (Chrome / Edge desktop).
pub fn is_supported() -> bool {
    web_sys::window()
        .and_then(|w| Reflect::get(&w.navigator(), &JsValue::from_str("serial")).ok())
        .is_some_and(|v| !v.is_undefined() && !v.is_null())
}

pub struct WebSerialTransport {
    label: String,
    port: SerialPort,
    rx: mpsc::UnboundedReceiver<TransportEvent>,
    closing: Rc<Cell<bool>>,
    /// The read loop's current reader: cancelled to unlock the port's stream, without which `port.close()` is
    /// refused and the port stays open (and busy for every other tab and program) until the page goes away.
    reader: Rc<RefCell<Option<StreamReader>>>,
    /// Resolves when the read loop has released its reader.
    loop_done: Option<futures::channel::oneshot::Receiver<()>>,
    closed: bool,
    _disconnect_cb: Closure<dyn FnMut()>,
}

/// Cancels the read loop's reader, waits for the loop to let go of the stream, then closes the port, as Ferrite
/// Console's `shut()` does.
async fn shut(
    port: &SerialPort,
    reader: &Rc<RefCell<Option<StreamReader>>>,
    loop_done: Option<futures::channel::oneshot::Receiver<()>>,
) {
    let cancel = reader.borrow().as_ref().map(|r| r.cancel());
    if let Some(p) = cancel {
        let _ = JsFuture::from(p).await;
    }
    if let Some(done) = loop_done {
        let _ = done.await;
    }
    let _ = JsFuture::from(port.close()).await;
}

impl WebSerialTransport {
    /// Prompt the user via Chrome/Edge's Web Serial chooser and open the cable at 115200 8N1.
    /// Must be called from a user gesture (e.g., button click).
    pub async fn request() -> Result<Self, LinkError> {
        let window = web_sys::window().ok_or_else(|| LinkError::Transport("No browser window".into()))?;
        let serial_val = Reflect::get(&window.navigator(), &JsValue::from_str("serial"))
            .map_err(|e| LinkError::Transport(js_err(e)))?;
        if serial_val.is_undefined() || serial_val.is_null() {
            return Err(LinkError::Transport(
                "This browser has no Web Serial support — use Chrome or Edge on desktop.".into(),
            ));
        }
        let serial: Serial = serial_val.unchecked_into();

        // Build `{ filters: [{ usbVendorId: 0x1a86 }, ...] }`.
        let filters = Array::new();
        for &(vid, _) in &CABLE_USB_VIDS {
            let f = Object::new();
            let _ = Reflect::set(&f, &JsValue::from_str("usbVendorId"), &JsValue::from_f64(vid as f64));
            filters.push(&f);
        }
        let opts = Object::new();
        let _ = Reflect::set(&opts, &JsValue::from_str("filters"), &filters);

        let port_val = JsFuture::from(serial.request_port(&opts))
            .await
            .map_err(|e| LinkError::Transport(format!("Port selection cancelled or failed: {}", js_err(e))))?;
        let port: SerialPort = port_val.unchecked_into();

        // Open at 115200 8N1 with 64 KB buffer.
        let open_opts = Object::new();
        let _ = Reflect::set(&open_opts, &JsValue::from_str("baudRate"), &JsValue::from_f64(CABLE_BAUD as f64));
        let _ = Reflect::set(&open_opts, &JsValue::from_str("dataBits"), &JsValue::from_f64(8.0));
        let _ = Reflect::set(&open_opts, &JsValue::from_str("stopBits"), &JsValue::from_f64(1.0));
        let _ = Reflect::set(&open_opts, &JsValue::from_str("parity"), &JsValue::from_str("none"));
        let _ = Reflect::set(&open_opts, &JsValue::from_str("bufferSize"), &JsValue::from_f64(65536.0));

        JsFuture::from(port.open(&open_opts))
            .await
            .map_err(|e| LinkError::Transport(format!("Couldn't open serial port: {}", js_err(e))))?;

        let info = port.get_info();
        let vid = Reflect::get(&info, &JsValue::from_str("usbVendorId"))
            .ok()
            .and_then(|v| v.as_f64())
            .map(|v| v as u16);
        let label = match vid.and_then(|v| CABLE_USB_VIDS.iter().find(|(id, _)| *id == v)) {
            Some((_, chip)) => format!("Cable ({chip})"),
            None => "Cable (Web Serial)".into(),
        };

        let (ev_tx, ev_rx) = mpsc::unbounded();
        let closing = Rc::new(Cell::new(false));

        let tx_disc = ev_tx.clone();
        let closing_disc = Rc::clone(&closing);
        let disconnect_cb = Closure::wrap(Box::new(move || {
            if !closing_disc.get() {
                let _ = tx_disc.unbounded_send(TransportEvent::Closed("The cable was unplugged.".into()));
            }
        }) as Box<dyn FnMut()>);
        port.add_event_listener("disconnect", disconnect_cb.as_ref().unchecked_ref());

        // Spawn background reader loop for Web Serial readable stream.
        let port_for_loop: SerialPort = JsValue::from(&port).unchecked_into();
        let closing_loop = Rc::clone(&closing);
        let reader_slot: Rc<RefCell<Option<StreamReader>>> = Rc::new(RefCell::new(None));
        let reader_loop = Rc::clone(&reader_slot);
        let (done_tx, done_rx) = futures::channel::oneshot::channel::<()>();
        spawn_local(async move {
            let mut non_fatal_count = 0u32;
            'streams: while !closing_loop.get() {
                let readable_val = port_for_loop.readable();
                if readable_val.is_null() || readable_val.is_undefined() {
                    if !closing_loop.get() {
                        let _ = ev_tx.unbounded_send(TransportEvent::Closed("Cable readable stream closed.".into()));
                    }
                    break;
                }
                let readable: ReadableStreamLike = readable_val.unchecked_into();
                let reader = readable.get_reader();
                *reader_loop.borrow_mut() = Some(JsValue::from(&reader).unchecked_into());
                // Every way out of this loop releases the reader, so the port can close.
                let again = loop {
                    match JsFuture::from(reader.read()).await {
                        Ok(chunk_obj) => {
                            let done = Reflect::get(&chunk_obj, &JsValue::from_str("done"))
                                .ok()
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            if done {
                                break false; // cancelled: closing
                            }
                            if let Ok(val) = Reflect::get(&chunk_obj, &JsValue::from_str("value")) {
                                if !val.is_null() && !val.is_undefined() {
                                    let bytes = Uint8Array::new(&val).to_vec();
                                    if !bytes.is_empty()
                                        && ev_tx.unbounded_send(TransportEvent::Data(bytes)).is_err()
                                    {
                                        let _ = JsFuture::from(reader.cancel()).await;
                                        break false; // nobody is listening any more
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            let name = js_err_name(&e);
                            if !closing_loop.get()
                                && NON_FATAL_ERRORS.contains(&name.as_str())
                                && non_fatal_count < 20
                            {
                                non_fatal_count += 1;
                                break true; // the port hands out a new stream: read on
                            }
                            if !closing_loop.get() {
                                let _ = ev_tx.unbounded_send(TransportEvent::Closed(format!(
                                    "Cable stopped: {}",
                                    js_err(e)
                                )));
                            }
                            break false;
                        }
                    }
                };
                *reader_loop.borrow_mut() = None;
                reader.release_lock();
                if !again {
                    break 'streams;
                }
            }
            let _ = done_tx.send(());
        });

        Ok(Self {
            label,
            port,
            rx: ev_rx,
            closing,
            reader: reader_slot,
            loop_done: Some(done_rx),
            closed: false,
            _disconnect_cb: disconnect_cb,
        })
    }
}

impl AsyncTransport for WebSerialTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::Cable
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn write<'a>(&'a mut self, bytes: &'a [u8]) -> BoxFuture<'a, Result<(), LinkError>> {
        let data = bytes.to_vec();
        Box::pin(async move {
            let writable_val = self.port.writable();
            if writable_val.is_null() || writable_val.is_undefined() {
                return Err(LinkError::Disconnected("Serial port is not writable".into()));
            }
            let writable: WritableStreamLike = writable_val.unchecked_into();
            let writer = writable.get_writer();
            let arr = Uint8Array::from(data.as_slice());
            let res = JsFuture::from(writer.write(&arr))
                .await
                .map(|_| ())
                .map_err(|e| LinkError::Disconnected(format!("Web Serial write failed: {}", js_err(e))));
            writer.release_lock();
            res
        })
    }

    fn recv<'a>(&'a mut self) -> BoxFuture<'a, Option<TransportEvent>> {
        Box::pin(async move { self.rx.next().await })
    }

    fn close<'a>(&'a mut self) -> BoxFuture<'a, ()> {
        self.closing.set(true);
        self.closed = true;
        let done = self.loop_done.take();
        Box::pin(async move {
            shut(&self.port, &self.reader, done).await;
            self.rx.close();
        })
    }
}

/// A transport dropped without `close` (a connect that failed, say: HELLO unanswered) still lets go of the port,
/// so the next try, in this tab or any other program, can open it.
impl Drop for WebSerialTransport {
    fn drop(&mut self) {
        // The listener's closure is freed with this transport: the port must not call it after.
        self.port.remove_event_listener("disconnect", self._disconnect_cb.as_ref().unchecked_ref());
        if self.closed {
            return;
        }
        self.closing.set(true);
        let port: SerialPort = JsValue::from(&self.port).unchecked_into();
        let reader = Rc::clone(&self.reader);
        let done = self.loop_done.take();
        spawn_local(async move { shut(&port, &reader, done).await });
    }
}
