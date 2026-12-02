//! Cross-platform async transport trait + in-memory `DemoAsyncTransport`.

use std::future::Future;
use std::pin::Pin;

use ferrite_console_core::demo::DemoRadio;
use futures::channel::mpsc;
use futures::StreamExt;

use crate::{LinkError, TransportKind};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// Events emitted by an open byte transport.
#[derive(Clone, Debug)]
pub enum TransportEvent {
    /// Raw bytes received from the radio.
    Data(Vec<u8>),
    /// Transport closed or disconnected with a user-facing reason.
    Closed(String),
}

/// Unified byte transport implemented by Demo, Native Serial/BLE, and Browser Web Serial/BLE.
pub trait AsyncTransport {
    fn kind(&self) -> TransportKind;
    fn label(&self) -> String;

    /// Write raw bytes to the radio (chunked/paced internally for BLE).
    fn write<'a>(&'a mut self, bytes: &'a [u8]) -> BoxFuture<'a, Result<(), LinkError>>;

    /// Receive the next chunk of bytes or disconnect event.
    fn recv<'a>(&'a mut self) -> BoxFuture<'a, Option<TransportEvent>>;

    /// Switch serial baud rate in place (no-op / unsupported on BLE and Demo).
    fn set_baud<'a>(&'a mut self, _rate: u32) -> BoxFuture<'a, Result<(), LinkError>> {
        Box::pin(async { Ok(()) })
    }

    /// Optional LINK-15.1 BLE speed unlock (`FF31`). Returns true if unlocked.
    fn ble_unlock<'a>(&'a mut self) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }

    /// Cleanly close the transport.
    fn close<'a>(&'a mut self) -> BoxFuture<'a, ()>;
}

/// In-memory demo radio wrapped as an `AsyncTransport` (works identically on native and WASM).
pub struct DemoAsyncTransport {
    radio: DemoRadio,
    tx: mpsc::UnboundedSender<TransportEvent>,
    rx: mpsc::UnboundedReceiver<TransportEvent>,
    closed: bool,
}

impl Default for DemoAsyncTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl DemoAsyncTransport {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::unbounded();
        Self { radio: DemoRadio::new(), tx, rx, closed: false }
    }
}

impl AsyncTransport for DemoAsyncTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::Demo
    }

    fn label(&self) -> String {
        "Demo Radio (in-memory)".into()
    }

    fn write<'a>(&'a mut self, bytes: &'a [u8]) -> BoxFuture<'a, Result<(), LinkError>> {
        let out = if self.closed {
            Err(LinkError::Disconnected("Demo radio closed".into()))
        } else {
            let reply = self.radio.feed(bytes);
            if !reply.is_empty() {
                let _ = self.tx.unbounded_send(TransportEvent::Data(reply));
            }
            Ok(())
        };
        Box::pin(async move { out })
    }

    fn recv<'a>(&'a mut self) -> BoxFuture<'a, Option<TransportEvent>> {
        Box::pin(async move { self.rx.next().await })
    }

    fn close<'a>(&'a mut self) -> BoxFuture<'a, ()> {
        self.closed = true;
        self.tx.close_channel();
        Box::pin(async {})
    }
}
