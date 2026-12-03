//! Live pixel-exact RT-950 Pro firmware simulator (`SimCore`) exposed as an `AsyncTransport`.
//!
//! Sharing an `Arc<Mutex<SimCore>>` between the GUI Simulator view and `AsyncLink` means
//! any key press, channel write, APRS message, satellite upload, or setting change in Studio
//! updates the simulated 240x320 ST7789 hardware screen in real time!

use std::sync::Arc;

use futures::channel::mpsc;
use futures::StreamExt;
use rustplug_fw_studio::simcore::SimCore;
use rustplug_fw_studio::SharedSim;

use crate::time::sleep_ms;
use crate::transport::{AsyncTransport, BoxFuture, TransportEvent};
use crate::{LinkError, TransportKind};

pub struct SimAsyncTransport {
    sim: Arc<SharedSim>,
    rx_buf: mpsc::UnboundedReceiver<TransportEvent>,
    tx_buf: mpsc::UnboundedSender<TransportEvent>,
    sim_ms: u32,
    closed: bool,
}

impl SimAsyncTransport {
    /// Create a fresh booted `SimCore` instance and wrap it as a Cable `AsyncTransport`.
    pub fn new_booted() -> (Self, Arc<SharedSim>) {
        let mut core = SimCore::new(1, false);
        let utc = (crate::time::now_ms() / 1000.0).max(1_796_200_000.0) as u64;
        core.set_clock(utc);
        // Step past the 2000ms boot splash so `core.live()` is immediately true.
        core.step(2_200);
        let shared = Arc::new(SharedSim::new(core));
        (Self::from_shared(Arc::clone(&shared), 2_200), shared)
    }

    /// Attach to an already-running `Arc<SharedSim>` from the Simulator tab.
    pub fn from_shared(sim: Arc<SharedSim>, initial_ms: u32) -> Self {
        {
            if let Ok(mut guard) = sim.lock() {
                // Ensure the simulated radio is past boot screen so link frames are answered.
                let target = initial_ms.max(2_200);
                guard.step(target);
                let _ = guard.term_take();
            }
        }
        let (tx_buf, rx_buf) = mpsc::unbounded();
        Self {
            sim,
            rx_buf,
            tx_buf,
            sim_ms: initial_ms.max(2_200),
            closed: false,
        }
    }

    fn pump(&mut self, incoming: Option<&[u8]>) -> Result<(), LinkError> {
        if self.closed {
            return Err(LinkError::Disconnected("Simulated radio closed".into()));
        }
        let mut guard = self
            .sim
            .lock()
            .map_err(|_| LinkError::Transport("Simulator lock poisoned".into()))?;
        self.sim_ms = self.sim_ms.wrapping_add(20);
        guard.step(self.sim_ms);
        if let Some(bytes) = incoming {
            guard.term_feed(bytes);
            self.sim_ms = self.sim_ms.wrapping_add(10);
            guard.step(self.sim_ms);
        }
        let out = guard.term_take();
        if !out.is_empty() {
            let _ = self.tx_buf.unbounded_send(TransportEvent::Data(out));
        }
        Ok(())
    }
}

impl AsyncTransport for SimAsyncTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::Cable
    }

    fn label(&self) -> String {
        "Simulated RT-950 Pro (SimCore)".into()
    }

    fn write<'a>(&'a mut self, bytes: &'a [u8]) -> BoxFuture<'a, Result<(), LinkError>> {
        let res = self.pump(Some(bytes));
        Box::pin(async move { res })
    }

    fn recv<'a>(&'a mut self) -> BoxFuture<'a, Option<TransportEvent>> {
        Box::pin(async move {
            for _ in 0..8 {
                let _ = self.pump(None);
                // Non-blocking check on buffered reply bytes first.
                if let Ok(ev) = self.rx_buf.try_recv() {
                    return Some(ev);
                }
                sleep_ms(5).await;
            }
            self.rx_buf.next().await
        })
    }

    fn set_baud<'a>(&'a mut self, _rate: u32) -> BoxFuture<'a, Result<(), LinkError>> {
        Box::pin(async { Ok(()) })
    }

    fn close<'a>(&'a mut self) -> BoxFuture<'a, ()> {
        self.closed = true;
        self.tx_buf.close_channel();
        Box::pin(async {})
    }
}
