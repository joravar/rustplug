//! Non-blocking async radio worker for `egui` (native `tokio` LocalSet + browser `spawn_local`).

use std::sync::mpsc as std_mpsc;

use ferrite_console_core::plan::Set;
use ferrite_console_core::presets::PresetView;
use ferrite_console_core::settings::Extras;
use futures::channel::mpsc as async_mpsc;
use futures::StreamExt;
#[cfg(not(target_arch = "wasm32"))]
use rustplug_link_io::PortInfo;
use rustplug_link_io::{
    AsyncLink, AsyncTransport, ConnectState, DemoAsyncTransport, PendingAuth, PresetWriteOutcome,
    SettingsWriteOutcome, WriteOutcome,
};

pub enum WorkerCmd {
    ConnectDemo,
    #[cfg(not(target_arch = "wasm32"))]
    RefreshPorts,
    #[cfg(not(target_arch = "wasm32"))]
    ConnectNativeSerial(String),
    #[cfg(target_arch = "wasm32")]
    AttachTransport(Box<dyn AsyncTransport>),
    #[cfg(target_arch = "wasm32")]
    ReportError(String),
    SubmitPin(String),
    CancelPin,
    ReadAll,
    WriteSet(Set),
    WritePresets(Vec<PresetView>),
    WriteSettings {
        base_rec: Vec<u8>,
        base_ex: Extras,
        want_rec: Vec<u8>,
        want_ex: Extras,
    },
    Disconnect,
}

#[derive(Clone, Debug)]
pub struct ConnectedInfo {
    pub label: String,
    pub firmware: String,
    pub build: String,
    pub callsign: String,
    pub region: u8,
    pub channels: u16,
    pub zones: u16,
}

#[derive(Clone, Debug)]
pub enum WorkerEvent {
    #[cfg(not(target_arch = "wasm32"))]
    Ports(Vec<PortInfo>),
    Busy(String),
    Progress { stage: String, done: usize, total: usize },
    PinRequired { label: String, firmware: String },
    Connected(ConnectedInfo),
    ReadComplete {
        set: Set,
        presets: Option<Vec<PresetView>>,
        settings: Option<(Vec<u8>, Extras)>,
        warnings: Vec<String>,
    },
    WriteComplete(WriteOutcome),
    PresetWriteComplete(PresetWriteOutcome),
    SettingsWriteComplete(SettingsWriteOutcome),
    Disconnected(String),
    Error(String),
}

pub struct RadioWorker {
    cmd_tx: async_mpsc::UnboundedSender<WorkerCmd>,
    ev_rx: std_mpsc::Receiver<WorkerEvent>,
}

impl RadioWorker {
    pub fn start(ctx: egui::Context) -> Self {
        let (cmd_tx, cmd_rx) = async_mpsc::unbounded();
        let (ev_tx, ev_rx) = std_mpsc::channel();

        #[cfg(not(target_arch = "wasm32"))]
        {
            std::thread::Builder::new()
                .name("rustplug-worker".into())
                .spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("build tokio current_thread runtime");
                    let local = tokio::task::LocalSet::new();
                    local.block_on(&rt, run_loop(cmd_rx, ev_tx, ctx));
                })
                .expect("spawn rustplug worker thread");
            Self { cmd_tx, ev_rx }
        }

        #[cfg(target_arch = "wasm32")]
        {
            wasm_bindgen_futures::spawn_local(run_loop(cmd_rx, ev_tx, ctx));
            Self { cmd_tx, ev_rx }
        }
    }

    pub fn send(&self, cmd: WorkerCmd) {
        let _ = self.cmd_tx.unbounded_send(cmd);
    }

    #[cfg(target_arch = "wasm32")]
    pub fn sender(&self) -> async_mpsc::UnboundedSender<WorkerCmd> {
        self.cmd_tx.clone()
    }

    pub fn try_recv(&self) -> Option<WorkerEvent> {
        self.ev_rx.try_recv().ok()
    }
}

fn emit(tx: &std_mpsc::Sender<WorkerEvent>, ctx: &egui::Context, ev: WorkerEvent) {
    let _ = tx.send(ev);
    ctx.request_repaint();
}

async fn run_loop(
    mut cmd_rx: async_mpsc::UnboundedReceiver<WorkerCmd>,
    ev_tx: std_mpsc::Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    let mut link: Option<AsyncLink> = None;
    let mut pending_auth: Option<PendingAuth> = None;

    while let Some(cmd) = cmd_rx.next().await {
        match cmd {
            #[cfg(not(target_arch = "wasm32"))]
            WorkerCmd::RefreshPorts => match rustplug_link_io::native_serial::list_serial_ports() {
                Ok(ports) => emit(&ev_tx, &ctx, WorkerEvent::Ports(ports)),
                Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(e.to_string())),
            },

            WorkerCmd::ConnectDemo => {
                close_existing(&mut link, &mut pending_auth).await;
                connect_transport(
                    Box::new(DemoAsyncTransport::new()),
                    &mut link,
                    &mut pending_auth,
                    &ev_tx,
                    &ctx,
                )
                .await;
            }

            #[cfg(not(target_arch = "wasm32"))]
            WorkerCmd::ConnectNativeSerial(port_name) => {
                close_existing(&mut link, &mut pending_auth).await;
                emit(&ev_tx, &ctx, WorkerEvent::Busy(format!("Opening {port_name}…")));
                match rustplug_link_io::native_serial::NativeSerialTransport::open(&port_name) {
                    Ok(t) => {
                        connect_transport(Box::new(t), &mut link, &mut pending_auth, &ev_tx, &ctx).await;
                    }
                    Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(e.to_string())),
                }
            }

            #[cfg(target_arch = "wasm32")]
            WorkerCmd::AttachTransport(transport) => {
                close_existing(&mut link, &mut pending_auth).await;
                connect_transport(transport, &mut link, &mut pending_auth, &ev_tx, &ctx).await;
            }

            #[cfg(target_arch = "wasm32")]
            WorkerCmd::ReportError(msg) => {
                emit(&ev_tx, &ctx, WorkerEvent::Error(msg));
            }

            WorkerCmd::SubmitPin(pin) => {
                let Some(auth) = pending_auth.take() else { continue };
                emit(&ev_tx, &ctx, WorkerEvent::Busy("Checking PIN…".into()));
                match auth.authenticate(&pin).await {
                    Ok(active) => on_connected(active, &mut link, &ev_tx, &ctx).await,
                    Err(boxed) => {
                        let (e, retry) = *boxed;
                        pending_auth = Some(retry);
                        emit(&ev_tx, &ctx, WorkerEvent::Error(format!("PIN rejected: {e}")));
                    }
                }
            }

            WorkerCmd::CancelPin => {
                if let Some(p) = pending_auth.take() {
                    p.cancel().await;
                }
                emit(&ev_tx, &ctx, WorkerEvent::Disconnected("Connection cancelled.".into()));
            }

            WorkerCmd::ReadAll => {
                let Some(active) = link.as_mut() else {
                    emit(&ev_tx, &ctx, WorkerEvent::Error("Not connected to a radio.".into()));
                    continue;
                };
                read_all(active, &ev_tx, &ctx).await;
            }

            WorkerCmd::WriteSet(want) => {
                let Some(active) = link.as_mut() else {
                    emit(&ev_tx, &ctx, WorkerEvent::Error("Not connected to a radio.".into()));
                    continue;
                };
                emit(&ev_tx, &ctx, WorkerEvent::Busy("Starting safe channel write…".into()));
                let res = active
                    .write_set(&want, |stage, done, total| {
                        emit(&ev_tx, &ctx, WorkerEvent::Progress { stage: stage.to_string(), done, total });
                    })
                    .await;
                match res {
                    Ok(outcome) => emit(&ev_tx, &ctx, WorkerEvent::WriteComplete(outcome)),
                    Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Write failed: {e}"))),
                }
            }

            WorkerCmd::WritePresets(want) => {
                let Some(active) = link.as_mut() else {
                    emit(&ev_tx, &ctx, WorkerEvent::Error("Not connected to a radio.".into()));
                    continue;
                };
                emit(&ev_tx, &ctx, WorkerEvent::Busy("Starting safe presets write…".into()));
                let res = active
                    .write_presets(&want, |stage, done, total| {
                        emit(&ev_tx, &ctx, WorkerEvent::Progress { stage: stage.to_string(), done, total });
                    })
                    .await;
                match res {
                    Ok(outcome) => emit(&ev_tx, &ctx, WorkerEvent::PresetWriteComplete(outcome)),
                    Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Preset write failed: {e}"))),
                }
            }

            WorkerCmd::WriteSettings { base_rec, base_ex, want_rec, want_ex } => {
                let Some(active) = link.as_mut() else {
                    emit(&ev_tx, &ctx, WorkerEvent::Error("Not connected to a radio.".into()));
                    continue;
                };
                emit(&ev_tx, &ctx, WorkerEvent::Busy("Starting safe settings write…".into()));
                let res = active
                    .write_settings(&base_rec, &base_ex, &want_rec, &want_ex, |stage, done, total| {
                        emit(&ev_tx, &ctx, WorkerEvent::Progress { stage: stage.to_string(), done, total });
                    })
                    .await;
                match res {
                    Ok(outcome) => emit(&ev_tx, &ctx, WorkerEvent::SettingsWriteComplete(outcome)),
                    Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Settings write failed: {e}"))),
                }
            }

            WorkerCmd::Disconnect => {
                close_existing(&mut link, &mut pending_auth).await;
                emit(&ev_tx, &ctx, WorkerEvent::Disconnected("Disconnected.".into()));
            }
        }
    }
}

async fn close_existing(link: &mut Option<AsyncLink>, auth: &mut Option<PendingAuth>) {
    if let Some(p) = auth.take() {
        p.cancel().await;
    }
    if let Some(old) = link.take() {
        old.disconnect().await;
    }
}

async fn connect_transport(
    transport: Box<dyn AsyncTransport>,
    link_slot: &mut Option<AsyncLink>,
    auth_slot: &mut Option<PendingAuth>,
    ev_tx: &std_mpsc::Sender<WorkerEvent>,
    ctx: &egui::Context,
) {
    emit(ev_tx, ctx, WorkerEvent::Busy(format!("Handshaking with {}…", transport.label())));
    match AsyncLink::connect(transport).await {
        Ok(ConnectState::Connected(active)) => {
            on_connected(active, link_slot, ev_tx, ctx).await;
        }
        Ok(ConnectState::PinRequired(auth)) => {
            let label = auth.transport_label();
            let firmware = auth.hello.firmware.clone();
            *auth_slot = Some(auth);
            emit(ev_tx, ctx, WorkerEvent::PinRequired { label, firmware });
        }
        Err(e) => {
            emit(ev_tx, ctx, WorkerEvent::Error(format!("Connect failed: {e}")));
        }
    }
}

async fn on_connected(
    mut active: AsyncLink,
    link_slot: &mut Option<AsyncLink>,
    ev_tx: &std_mpsc::Sender<WorkerEvent>,
    ctx: &egui::Context,
) {
    let info = active.info.clone();
    let conn = ConnectedInfo {
        label: active.transport_label(),
        firmware: active.hello.firmware.clone(),
        build: active
            .hello
            .build
            .as_ref()
            .map(|b| b.label())
            .unwrap_or_else(|| "unknown".into()),
        callsign: info.as_ref().map(|i| i.callsign.clone()).unwrap_or_default(),
        region: info.as_ref().map(|i| i.region).unwrap_or(0),
        channels: info.as_ref().map(|i| i.channels).unwrap_or(0),
        zones: info.as_ref().map(|i| i.zones).unwrap_or(0),
    };
    emit(ev_tx, ctx, WorkerEvent::Connected(conn));
    read_all(&mut active, ev_tx, ctx).await;
    *link_slot = Some(active);
}

async fn read_all(
    active: &mut AsyncLink,
    ev_tx: &std_mpsc::Sender<WorkerEvent>,
    ctx: &egui::Context,
) {
    let set_res = active
        .read_set(|stage, done, total| {
            emit(ev_tx, ctx, WorkerEvent::Progress { stage: stage.to_string(), done, total });
        })
        .await;
    let (set, mut warnings) = match set_res {
        Ok(ok) => ok,
        Err(e) => {
            emit(ev_tx, ctx, WorkerEvent::Error(format!("Read failed: {e}")));
            return;
        }
    };

    emit(ev_tx, ctx, WorkerEvent::Busy("Reading range presets…".into()));
    let presets = match active.read_presets().await {
        Ok((list, w)) => {
            warnings.extend(w);
            Some(list)
        }
        Err(_) => None,
    };

    emit(ev_tx, ctx, WorkerEvent::Busy("Reading radio settings…".into()));
    let settings = active.read_settings().await.ok();

    emit(ev_tx, ctx, WorkerEvent::ReadComplete { set, presets, settings, warnings });
}
