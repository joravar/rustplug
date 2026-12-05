//! Non-blocking async radio worker for `egui` (native `tokio` LocalSet + browser `spawn_local`).
//!
//! Drives every Ferrite Link Protocol v1 capability, bootloader firmware updates, first-time
//! whole-chip reader backups, back-to-stock restores, live `SimCore` simulator connections,
//! 12 kHz receive audio, and unsolicited APRS / Event Log / BLE Live View streams.

#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use std::sync::{mpsc as std_mpsc, Arc};

use ferrite_console_core::answers::Layouts;
use ferrite_core::link::Ptt;
use ferrite_console_core::aprs::{Event as RadioPushEvent, Message as AprsMessage, Station as AprsStation};
use ferrite_console_core::keys::Action;
use ferrite_console_core::lists::{DtmfMemory, PagerName, QuickMessage, Waypoint};
use ferrite_console_core::liveview::{Applied, Client as LiveViewClient};
use ferrite_console_core::log::Record as LogRecord;
use ferrite_console_core::migrate::Summary as MigrateSummary;
use ferrite_console_core::plan::Set;
use ferrite_console_core::presets::PresetView;
use ferrite_console_core::settings::Extras;
use ferrite_console_core::ui::Ui;
use futures::channel::mpsc as async_mpsc;
use futures::future::{select, Either};
use futures::{pin_mut, StreamExt};
use rustplug_fw_studio::media::SstvSlot;
use rustplug_fw_studio::packager::BuildArtifact;
#[cfg(not(target_arch = "wasm32"))]
use rustplug_fw_studio::packager::FirmwareFlavour;
use rustplug_fw_studio::SharedSim;
#[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
use rustplug_link_io::BleDeviceInfo;
#[cfg(not(target_arch = "wasm32"))]
use rustplug_link_io::PortInfo;
use rustplug_link_io::{
    AsyncLink, AsyncTransport, ConnectState, ContactEntry, DemoAsyncTransport,
    FirmwareUpdateOutcome, PendingAuth, PresetWriteOutcome, SatelliteRadioState,
    SettingsWriteOutcome, SimAsyncTransport, StockBackupOutcome, TransportKind, UnsolicitedFrame,
    WriteOutcome,
};

pub enum WorkerCmd {
    ConnectDemo,
    ConnectSim(Arc<SharedSim>),
    #[cfg(not(target_arch = "wasm32"))]
    RefreshPorts,
    #[cfg(not(target_arch = "wasm32"))]
    ConnectNativeSerial(String),
    #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
    ScanBle,
    #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
    ConnectNativeBle(String),
    #[cfg(target_arch = "wasm32")]
    AttachTransport(Box<dyn AsyncTransport>),
    #[cfg(target_arch = "wasm32")]
    ReportError(String),
    SubmitPin(String),
    CancelPin,
    Disconnect,

    // Core Codeplug R/W
    ReadAll,
    WriteSet(Set),
    WritePresets(Vec<PresetView>),
    WriteSettings {
        base_rec: Vec<u8>,
        base_ex: Extras,
        want_rec: Vec<u8>,
        want_ex: Extras,
    },

    // Live View, Keys, Tuning, Baud & Receive Audio
    SetLivePolling { active: bool, with_items: bool },
    RefreshLiveOnce { with_items: bool },
    PressKey { name: String, action: Action },
    TurnKnob(i32),
    TuneSlot {
        slot: u8,
        hz: u64,
        mode: String,
        tx_tone: String,
        rx_tone: String,
        shift_hz: i64,
    },
    SetCableBaud(u32),
    SetAudio(bool),

    // Lists: DTMF, Quick Messages, Waypoints, Pager Names
    ReadDtmf,
    WriteDtmf(Vec<DtmfMemory>),
    ReadQuick,
    WriteQuick(Vec<QuickMessage>),
    ReadWaypoints,
    WriteWaypoints { old: Vec<Waypoint>, want: Vec<Waypoint> },
    ReadPagerNames,
    WritePagerNames(Vec<Option<PagerName>>),

    // APRS
    ReadAprsAll,
    SendAprsMsg { to: String, text: String },
    DeleteAprsMsg { inbound: bool, peer: String, text: String },
    WriteContacts { save: Vec<ContactEntry>, del: Vec<String> },
    WriteAprsSettings {
        settings_rec: Vec<u8>,
        base_rec: Vec<u8>,
        base_ex: Extras,
        want_rec: Vec<u8>,
        want_ex: Extras,
    },

    // Activity / Event Log & Terminal
    ReadEventLog,
    SendTerminalCmd(String),

    // Satellites & UTC Clock
    ReadSatellites,
    WriteSatellites {
        records: Vec<Vec<u8>>,
        decl_tenths: Option<i16>,
        file_built: u32,
        now_unix: u32,
    },
    /// Set the radio's UTC clock. `quiet` (the automatic sync on connect) says nothing if the radio has no clock.
    SyncClock { now_unix: u32, quiet: bool },
    /// The Waterfall page is open (or closed): read the band scope's sweep at each idle tick.
    SetScopePolling(bool),

    // SSTV Pictures
    ReadSstv,
    WriteSstv {
        slot: usize,
        rgb565: Vec<u8>,
        file_name: String,
        now_unix: u32,
    },

    // Firmware Studio (Update, Layout 2->3 Migration, First-Time Install Backup, Back to Stock, SSB, ARM Build)
    #[cfg(not(target_arch = "wasm32"))]
    RunFirmwareUpdate {
        port_name: Option<String>,
        ffw_bytes: Vec<u8>,
        dev_unsigned: bool,
        /// The owner said to go on with the battery under 50% (decision 477).
        battery_go_on: bool,
    },
    RunLayoutMigration,
    #[cfg(not(target_arch = "wasm32"))]
    RunStockBackup {
        port_name: String,
        reader_btf: Vec<u8>,
        stamp: String,
    },
    RunStockRestore {
        backup_bin: Vec<u8>,
        backup_name: String,
        confirmed_uid: Option<String>,
        stock_btf: Vec<u8>,
        battery_go_on: bool,
    },
    WriteSsbLive(Vec<u8>),
    /// A rigctld client's request (Bridges): answered on `reply` (the server thread waits for it).
    #[cfg(not(target_arch = "wasm32"))]
    Rig { req: rustplug_link_io::rigctl::RigRequest, reply: std_mpsc::Sender<rustplug_link_io::rigctl::RigReply> },
    #[cfg(not(target_arch = "wasm32"))]
    BuildArmFirmware {
        flavour: FirmwareFlavour,
        ferrite_dir: PathBuf,
    },
}

#[derive(Clone, Debug)]
pub struct ConnectedInfo {
    pub label: String,
    pub kind: TransportKind,
    pub firmware: String,
    pub build: String,
    pub caps: u8,
    pub baud_rate: u32,
    pub layouts: Option<Layouts>,
    pub callsign: String,
    pub region: u8,
    pub channels: u16,
    pub zones: u16,
    pub uid_text: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ExtendedRadioSnapshot {
    pub dtmf: Option<Vec<DtmfMemory>>,
    pub quick: Option<Vec<QuickMessage>>,
    pub waypoints: Option<Vec<Waypoint>>,
    pub pager_names: Option<Vec<Option<PagerName>>>,
    pub contacts: Option<Vec<ContactEntry>>,
    pub aprs_settings: Option<(Vec<u8>, Extras)>,
    pub aprs_heard: Option<Vec<AprsStation>>,
    pub aprs_msgs: Option<Vec<AprsMessage>>,
    pub event_log: Option<Vec<LogRecord>>,
    pub satellites: Option<SatelliteRadioState>,
}

#[derive(Clone, Debug)]
pub enum WorkerEvent {
    #[cfg(not(target_arch = "wasm32"))]
    Ports(Vec<PortInfo>),
    #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
    BleDevices(Vec<BleDeviceInfo>),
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
    ExtendedLoaded(Box<ExtendedRadioSnapshot>),
    WriteComplete(WriteOutcome),
    PresetWriteComplete(PresetWriteOutcome),
    SettingsWriteComplete(SettingsWriteOutcome),

    // Live View & Audio & Push Events
    LiveUi(Ui),
    SlotTuned { slot: u8, hz: u64, mode: String },
    BaudChanged(u32),
    AudioState { listening: bool, sample_rate: u16 },
    AudioChunk {
        samples: Vec<i16>,
        slot: Option<u8>,
        squelch_open: bool,
        #[allow(dead_code)]
        is_broadcast: bool,
        #[allow(dead_code)]
        is_hf: bool,
    },
    RadioEvent(RadioPushEvent),

    // Lists & APRS
    DtmfLoaded { list: Vec<DtmfMemory>, wrote: bool },
    QuickLoaded { list: Vec<QuickMessage>, wrote: bool },
    WaypointsLoaded { list: Vec<Waypoint>, wrote: bool },
    PagerNamesLoaded { list: Vec<Option<PagerName>>, wrote: bool },
    AprsLoaded {
        heard: Vec<AprsStation>,
        msgs: Vec<AprsMessage>,
        contacts: Option<Vec<ContactEntry>>,
        aprs_settings: Option<(Vec<u8>, Extras)>,
    },
    /// Whether a rigctld client has the radio keyed (remote PTT).
    RigPtt(bool),
    /// LINK-66: the radio's own place (GPS fix or fixed position) for APRS distances; `(lat, lon, from_gps)`.
    RadioPlace(Option<(f64, f64, bool)>),
    ContactsWritten(Vec<ContactEntry>),
    AprsSettingsWritten((Vec<u8>, Extras)),

    // Activity Log & Terminal
    EventLogLoaded(Vec<LogRecord>),
    TerminalOutput { cmd: String, output: String },

    // Satellites & Clock
    SatellitesLoaded { state: SatelliteRadioState, wrote: bool },
    ClockSynced(u32),

    // Waterfall
    Scope(rustplug_link_io::scope::ScopeFrame),
    /// The radio's firmware has no `SCOPE` (official Ferrite): polling stopped.
    ScopeUnsupported,

    // SSTV
    SstvLoaded { slots: Vec<SstvSlot>, wrote: bool },

    // Firmware Studio
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    FirmwareUpdated(FirmwareUpdateOutcome),
    LayoutMigrated { backup_bytes: Vec<u8>, summary: MigrateSummary },
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    StockBackedUp(StockBackupOutcome),
    StockRestored,
    SsbWritten(String),
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    FirmwareBuilt(Box<BuildArtifact>),

    Notice(String),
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
    let mut live_polling = false;
    let mut live_with_items = true;
    let mut scope_polling = false;
    let mut audio_listening = false;
    let mut live_client = LiveViewClient::new();
    let mut last_sub_renew_ms = 0.0f64;
    // rigctld bridge: the slot remote PTT keyed (kept alive here), its last keepalive, and a short STATE cache
    let mut rig_keyed: Option<u8> = None;
    let mut rig_alive_ms = 0.0f64;
    #[cfg(not(target_arch = "wasm32"))]
    let mut rig_cache: Option<(f64, rustplug_link_io::rigctl::RigSnapshot)> = None;

    loop {
        if link.is_none() && rig_keyed.take().is_some() {
            emit(&ev_tx, &ctx, WorkerEvent::RigPtt(false));
        }
        let next_cmd = if link.is_some() {
            let idle_ms = if audio_listening {
                35
            } else if live_polling || scope_polling {
                200
            } else {
                450
            };
            let cmd_fut = cmd_rx.next();
            let timer_fut = rustplug_link_io::time::sleep_ms(idle_ms);
            pin_mut!(cmd_fut);
            pin_mut!(timer_fut);
            match select(cmd_fut, timer_fut).await {
                Either::Left((maybe_cmd, _)) => match maybe_cmd {
                    Some(c) => Some(c),
                    None => break,
                },
                Either::Right((_, _)) => None,
            }
        } else {
            match cmd_rx.next().await {
                Some(c) => Some(c),
                None => break,
            }
        };

        if let Some(cmd) = next_cmd {
            match cmd {
                #[cfg(not(target_arch = "wasm32"))]
                WorkerCmd::RefreshPorts => match rustplug_link_io::native_serial::list_serial_ports() {
                    Ok(ports) => emit(&ev_tx, &ctx, WorkerEvent::Ports(ports)),
                    Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(e.to_string())),
                },

                #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
                WorkerCmd::ScanBle => {
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Scanning Bluetooth for RT-950 Pro…".into()));
                    match rustplug_link_io::native_ble::scan_ble_radios(2_500).await {
                        Ok(devs) => {
                            let n = devs.len();
                            emit(&ev_tx, &ctx, WorkerEvent::BleDevices(devs));
                            emit(&ev_tx, &ctx, WorkerEvent::Notice(format!("Found {n} Bluetooth radio(s).")));
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(e.to_string())),
                    }
                }

                #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
                WorkerCmd::ConnectNativeBle(dev_id) => {
                    close_existing(&mut link, &mut pending_auth).await;
                    audio_listening = false;
                    live_client.reset();
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Connecting over Bluetooth…".into()));
                    match rustplug_link_io::native_ble::NativeBleTransport::open(&dev_id).await {
                        Ok(t) => {
                            connect_transport(Box::new(t), &mut link, &mut pending_auth, &ev_tx, &ctx).await;
                            last_sub_renew_ms = rustplug_link_io::time::now_ms();
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(e.to_string())),
                    }
                }

                WorkerCmd::ConnectDemo => {
                    close_existing(&mut link, &mut pending_auth).await;
                    audio_listening = false;
                    live_client.reset();
                    connect_transport(
                        Box::new(DemoAsyncTransport::new()),
                        &mut link,
                        &mut pending_auth,
                        &ev_tx,
                        &ctx,
                    )
                    .await;
                    last_sub_renew_ms = rustplug_link_io::time::now_ms();
                }

                WorkerCmd::ConnectSim(sim_arc) => {
                    close_existing(&mut link, &mut pending_auth).await;
                    audio_listening = false;
                    live_client.reset();
                    let t = SimAsyncTransport::from_shared(sim_arc, 2_500);
                    connect_transport(Box::new(t), &mut link, &mut pending_auth, &ev_tx, &ctx).await;
                    last_sub_renew_ms = rustplug_link_io::time::now_ms();
                }

                #[cfg(not(target_arch = "wasm32"))]
                WorkerCmd::ConnectNativeSerial(port_name) => {
                    close_existing(&mut link, &mut pending_auth).await;
                    audio_listening = false;
                    live_client.reset();
                    emit(&ev_tx, &ctx, WorkerEvent::Busy(format!("Opening {port_name}…")));
                    match rustplug_link_io::native_serial::NativeSerialTransport::open(&port_name) {
                        Ok(t) => {
                            connect_transport(Box::new(t), &mut link, &mut pending_auth, &ev_tx, &ctx).await;
                            last_sub_renew_ms = rustplug_link_io::time::now_ms();
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(e.to_string())),
                    }
                }

                #[cfg(target_arch = "wasm32")]
                WorkerCmd::AttachTransport(transport) => {
                    close_existing(&mut link, &mut pending_auth).await;
                    audio_listening = false;
                    live_client.reset();
                    connect_transport(transport, &mut link, &mut pending_auth, &ev_tx, &ctx).await;
                    last_sub_renew_ms = rustplug_link_io::time::now_ms();
                }

                #[cfg(target_arch = "wasm32")]
                WorkerCmd::ReportError(msg) => emit(&ev_tx, &ctx, WorkerEvent::Error(msg)),

                WorkerCmd::SubmitPin(pin) => {
                    let Some(auth) = pending_auth.take() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Checking PIN…".into()));
                    match auth.authenticate(&pin).await {
                        Ok(active) => {
                            on_connected(active, &mut link, &ev_tx, &ctx).await;
                            last_sub_renew_ms = rustplug_link_io::time::now_ms();
                        }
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

                WorkerCmd::Disconnect => {
                    if audio_listening {
                        if let Some(active) = link.as_mut() {
                            let _ = active.set_receive_audio(false).await;
                        }
                        audio_listening = false;
                    }
                    close_existing(&mut link, &mut pending_auth).await;
                    emit(&ev_tx, &ctx, WorkerEvent::Disconnected("Disconnected.".into()));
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

                WorkerCmd::SetScopePolling(on) => {
                    scope_polling = on && link.is_some();
                }

                // ---- Live View, Keys, Slot Tune, Baud & Audio ----
                WorkerCmd::SetLivePolling { active: on, with_items } => {
                    live_polling = on;
                    live_with_items = with_items;
                    if let Some(active) = link.as_mut() {
                        if active.kind() == TransportKind::Bluetooth {
                            let mask = base_sub_mask(on);
                            live_client.reset();
                            let _ = active.subscribe_events(mask, 5, false, with_items).await;
                        } else if on {
                            if let Ok(ui) = active.read_ui(with_items).await {
                                emit(&ev_tx, &ctx, WorkerEvent::LiveUi(ui));
                            }
                        }
                    }
                }

                WorkerCmd::RefreshLiveOnce { with_items } => {
                    if let Some(active) = link.as_mut() {
                        match active.read_ui(with_items).await {
                            Ok(ui) => emit(&ev_tx, &ctx, WorkerEvent::LiveUi(ui)),
                            Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("UI readback: {e}"))),
                        }
                    }
                }

                WorkerCmd::PressKey { name, action } => {
                    let Some(active) = link.as_mut() else { continue };
                    match active.send_key(&name, action).await {
                        Ok(()) => {
                            if active.kind() != TransportKind::Bluetooth {
                                if let Ok(ui) = active.read_ui(live_with_items).await {
                                    emit(&ev_tx, &ctx, WorkerEvent::LiveUi(ui));
                                }
                            }
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Key {name}: {e}"))),
                    }
                }

                WorkerCmd::TurnKnob(steps) => {
                    let Some(active) = link.as_mut() else { continue };
                    match active.turn_knob(steps).await {
                        Ok(()) => {
                            if active.kind() != TransportKind::Bluetooth {
                                if let Ok(ui) = active.read_ui(live_with_items).await {
                                    emit(&ev_tx, &ctx, WorkerEvent::LiveUi(ui));
                                }
                            }
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Knob: {e}"))),
                    }
                }

                WorkerCmd::TuneSlot { slot, hz, mode, tx_tone, rx_tone, shift_hz } => {
                    let Some(active) = link.as_mut() else {
                        emit(&ev_tx, &ctx, WorkerEvent::Error("Connect to a radio first to tune a VFO slot.".into()));
                        continue;
                    };
                    match active.tune_slot(slot, hz, &mode, &tx_tone, &rx_tone, shift_hz).await {
                        Ok(()) => {
                            emit(&ev_tx, &ctx, WorkerEvent::SlotTuned { slot, hz, mode });
                            if let Ok(ui) = active.read_ui(live_with_items).await {
                                emit(&ev_tx, &ctx, WorkerEvent::LiveUi(ui));
                            }
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Tune slot failed: {e}"))),
                    }
                }

                WorkerCmd::SetCableBaud(rate) => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy(format!("Switching cable to {rate} baud…")));
                    match active.set_cable_baud(rate).await {
                        Ok(actual) => emit(&ev_tx, &ctx, WorkerEvent::BaudChanged(actual)),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Baud switch failed: {e}"))),
                    }
                }

                WorkerCmd::SetAudio(on) => {
                    let Some(active) = link.as_mut() else { continue };
                    match active.set_receive_audio(on).await {
                        Ok(rate) => {
                            audio_listening = on;
                            emit(&ev_tx, &ctx, WorkerEvent::AudioState { listening: on, sample_rate: rate });
                        }
                        Err(e) => {
                            audio_listening = false;
                            emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Receive audio: {e}")));
                        }
                    }
                }

                // ---- Lists ----
                WorkerCmd::ReadDtmf => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Reading DTMF memories…".into()));
                    match active.read_dtmf().await {
                        Ok(list) => emit(&ev_tx, &ctx, WorkerEvent::DtmfLoaded { list, wrote: false }),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Read DTMF: {e}"))),
                    }
                }
                WorkerCmd::WriteDtmf(want) => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Writing DTMF memories…".into()));
                    match active.write_dtmf(&want).await {
                        Ok(list) => emit(&ev_tx, &ctx, WorkerEvent::DtmfLoaded { list, wrote: true }),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Write DTMF: {e}"))),
                    }
                }

                WorkerCmd::ReadQuick => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Reading quick messages…".into()));
                    match active.read_quick_messages().await {
                        Ok(list) => emit(&ev_tx, &ctx, WorkerEvent::QuickLoaded { list, wrote: false }),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Read quick messages: {e}"))),
                    }
                }
                WorkerCmd::WriteQuick(want) => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Writing quick messages…".into()));
                    match active.write_quick_messages(&want).await {
                        Ok(list) => emit(&ev_tx, &ctx, WorkerEvent::QuickLoaded { list, wrote: true }),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Write quick messages: {e}"))),
                    }
                }

                WorkerCmd::ReadWaypoints => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Reading waypoints…".into()));
                    match active.read_waypoints().await {
                        Ok(list) => emit(&ev_tx, &ctx, WorkerEvent::WaypointsLoaded { list, wrote: false }),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Read waypoints: {e}"))),
                    }
                }
                WorkerCmd::WriteWaypoints { old, want } => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Writing waypoints…".into()));
                    match active.write_waypoints(&old, &want).await {
                        Ok(list) => emit(&ev_tx, &ctx, WorkerEvent::WaypointsLoaded { list, wrote: true }),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Write waypoints: {e}"))),
                    }
                }

                WorkerCmd::ReadPagerNames => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Reading pager capcode names…".into()));
                    match active.read_pager_names().await {
                        Ok(list) => emit(&ev_tx, &ctx, WorkerEvent::PagerNamesLoaded { list, wrote: false }),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Read pager names: {e}"))),
                    }
                }
                WorkerCmd::WritePagerNames(want) => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Writing pager capcode names…".into()));
                    match active.write_pager_names(&want).await {
                        Ok(list) => emit(&ev_tx, &ctx, WorkerEvent::PagerNamesLoaded { list, wrote: true }),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Write pager names: {e}"))),
                    }
                }

                // ---- APRS ----
                WorkerCmd::ReadAprsAll => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Reading APRS stations, messages & settings…".into()));
                    let heard = active.read_aprs_heard().await.unwrap_or_default();
                    let msgs = active.read_aprs_messages().await.unwrap_or_default();
                    let contacts = active.read_contacts().await.ok();
                    let aprs_settings = active.read_aprs_settings().await.ok();
                    emit(
                        &ev_tx,
                        &ctx,
                        WorkerEvent::AprsLoaded { heard, msgs, contacts, aprs_settings },
                    );
                    if let Ok(place) = active.read_radio_place().await {
                        emit(&ev_tx, &ctx, WorkerEvent::RadioPlace(place));
                    }
                }

                WorkerCmd::SendAprsMsg { to, text } => {
                    let Some(active) = link.as_mut() else {
                        emit(&ev_tx, &ctx, WorkerEvent::Error("Not connected to radio.".into()));
                        continue;
                    };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy(format!("Queueing APRS message to {to}…")));
                    match active.send_aprs_message(&to, &text).await {
                        Ok(()) => {
                            let msgs = active.read_aprs_messages().await.unwrap_or_default();
                            let heard = active.read_aprs_heard().await.unwrap_or_default();
                            emit(
                                &ev_tx,
                                &ctx,
                                WorkerEvent::AprsLoaded {
                                    heard,
                                    msgs,
                                    contacts: None,
                                    aprs_settings: None,
                                },
                            );
                            emit(&ev_tx, &ctx, WorkerEvent::Notice(format!("APRS message queued to {to}.")));
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("APRS send refused: {e}"))),
                    }
                }

                WorkerCmd::DeleteAprsMsg { inbound, peer, text } => {
                    let Some(active) = link.as_mut() else { continue };
                    match active.delete_aprs_message(inbound, &peer, &text).await {
                        Ok(()) => {
                            let msgs = active.read_aprs_messages().await.unwrap_or_default();
                            let heard = active.read_aprs_heard().await.unwrap_or_default();
                            emit(
                                &ev_tx,
                                &ctx,
                                WorkerEvent::AprsLoaded {
                                    heard,
                                    msgs,
                                    contacts: None,
                                    aprs_settings: None,
                                },
                            );
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Delete message: {e}"))),
                    }
                }

                WorkerCmd::WriteContacts { save, del } => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Writing APRS contacts…".into()));
                    match active.write_contacts(&save, &del).await {
                        Ok(list) => emit(&ev_tx, &ctx, WorkerEvent::ContactsWritten(list)),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Write contacts: {e}"))),
                    }
                }

                WorkerCmd::WriteAprsSettings { settings_rec, base_rec, base_ex, want_rec, want_ex } => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Writing APRS settings…".into()));
                    match active
                        .write_aprs_settings(&settings_rec, &base_rec, &base_ex, &want_rec, &want_ex)
                        .await
                    {
                        Ok(pair) => emit(&ev_tx, &ctx, WorkerEvent::AprsSettingsWritten(pair)),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Write APRS settings: {e}"))),
                    }
                }

                // ---- Event Log & Terminal ----
                WorkerCmd::ReadEventLog => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Reading radio event log…".into()));
                    match active.read_event_log(1_500).await {
                        Ok(recs) => emit(&ev_tx, &ctx, WorkerEvent::EventLogLoaded(recs)),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Event log read: {e}"))),
                    }
                }

                WorkerCmd::SendTerminalCmd(line) => {
                    let Some(active) = link.as_mut() else {
                        emit(&ev_tx, &ctx, WorkerEvent::Error("Not connected to radio.".into()));
                        continue;
                    };
                    match active.send_terminal_cmd(&line).await {
                        Ok(output) => emit(&ev_tx, &ctx, WorkerEvent::TerminalOutput { cmd: line, output }),
                        Err(e) => emit(
                            &ev_tx,
                            &ctx,
                            WorkerEvent::TerminalOutput {
                                cmd: line,
                                output: format!("Error: {e}\n"),
                            },
                        ),
                    }
                }

                // ---- Satellites & Clock ----
                WorkerCmd::ReadSatellites => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Reading satellites & clock…".into()));
                    match active.read_satellites().await {
                        Ok(state) => emit(&ev_tx, &ctx, WorkerEvent::SatellitesLoaded { state, wrote: false }),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Read satellites: {e}"))),
                    }
                }

                WorkerCmd::WriteSatellites { records, decl_tenths, file_built, now_unix } => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Writing orbital elements & WMM2025 declination…".into()));
                    match active.write_satellites(&records, decl_tenths, file_built, now_unix).await {
                        Ok(state) => emit(&ev_tx, &ctx, WorkerEvent::SatellitesLoaded { state, wrote: true }),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Write satellites: {e}"))),
                    }
                }

                WorkerCmd::SyncClock { now_unix, quiet } => {
                    let Some(active) = link.as_mut() else { continue };
                    match active.set_clock(now_unix).await {
                        Ok(()) => emit(&ev_tx, &ctx, WorkerEvent::ClockSynced(now_unix)),
                        // A radio with no settable clock (the Demo radio): nothing to say when it was automatic.
                        Err(e) if e.is_unsupported() => {
                            if !quiet {
                                emit(&ev_tx, &ctx, WorkerEvent::Notice("This radio has no clock to set.".into()));
                            }
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Set UTC clock: {e}"))),
                    }
                }

                // ---- SSTV ----
                WorkerCmd::ReadSstv => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Reading 4 SSTV picture slots…".into()));
                    let res = active
                        .read_sstv_slots(|stage, done, total| {
                            emit(&ev_tx, &ctx, WorkerEvent::Progress { stage: stage.into(), done, total });
                        })
                        .await;
                    match res {
                        Ok(slots) => emit(&ev_tx, &ctx, WorkerEvent::SstvLoaded { slots, wrote: false }),
                        Err(e) if e.is_unsupported() => emit(
                            &ev_tx,
                            &ctx,
                            WorkerEvent::Notice("This radio has no SSTV pictures to read.".into()),
                        ),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Read SSTV: {e}"))),
                    }
                }

                WorkerCmd::WriteSstv { slot, rgb565, file_name, now_unix } => {
                    let Some(active) = link.as_mut() else { continue };
                    emit(&ev_tx, &ctx, WorkerEvent::Busy("Writing 320x256 SSTV picture to Slot 0…".into()));
                    let res = active
                        .write_sstv_slot(slot, &rgb565, &file_name, now_unix, |stage, done, total| {
                            emit(&ev_tx, &ctx, WorkerEvent::Progress { stage: stage.into(), done, total });
                        })
                        .await;
                    match res {
                        Ok(_) => match active.read_sstv_slots(|_, _, _| {}).await {
                            Ok(slots) => emit(&ev_tx, &ctx, WorkerEvent::SstvLoaded { slots, wrote: true }),
                            Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("SSTV readback: {e}"))),
                        },
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Write SSTV: {e}"))),
                    }
                }

                // ---- Firmware Studio ----
                #[cfg(not(target_arch = "wasm32"))]
                WorkerCmd::RunFirmwareUpdate { port_name, ffw_bytes, dev_unsigned, battery_go_on } => {
                    if !battery_guard(&mut link, "updating", battery_go_on, &ev_tx, &ctx).await {
                        continue;
                    }
                    let (transport, send_reboot) = if let Some(existing) = link.take() {
                        if existing.kind() == TransportKind::Cable {
                            (existing.into_transport(), true)
                        } else {
                            existing.disconnect().await;
                            let Some(pn) = port_name else {
                                emit(&ev_tx, &ctx, WorkerEvent::Error("Select the USB cable COM port for Firmware Update.".into()));
                                continue;
                            };
                            match rustplug_link_io::native_serial::NativeSerialTransport::open(&pn) {
                                Ok(t) => (Box::new(t) as Box<dyn AsyncTransport>, false),
                                Err(e) => {
                                    emit(&ev_tx, &ctx, WorkerEvent::Error(e.to_string()));
                                    continue;
                                }
                            }
                        }
                    } else {
                        let Some(pn) = port_name else {
                            emit(&ev_tx, &ctx, WorkerEvent::Error("Select a USB cable COM port first.".into()));
                            continue;
                        };
                        match rustplug_link_io::native_serial::NativeSerialTransport::open(&pn) {
                            Ok(t) => (Box::new(t) as Box<dyn AsyncTransport>, false),
                            Err(e) => {
                                emit(&ev_tx, &ctx, WorkerEvent::Error(e.to_string()));
                                continue;
                            }
                        }
                    };

                    let res = rustplug_link_io::run_firmware_update_flow(
                        transport,
                        send_reboot,
                        &ffw_bytes,
                        dev_unsigned,
                        |stage, done, total| {
                            emit(&ev_tx, &ctx, WorkerEvent::Progress { stage: stage.into(), done, total });
                        },
                    )
                    .await;
                    match res {
                        Ok((ConnectState::Connected(active), outcome)) => {
                            emit(&ev_tx, &ctx, WorkerEvent::FirmwareUpdated(outcome));
                            on_connected(active, &mut link, &ev_tx, &ctx).await;
                        }
                        Ok((ConnectState::PinRequired(auth), outcome)) => {
                            emit(&ev_tx, &ctx, WorkerEvent::FirmwareUpdated(outcome));
                            let label = auth.transport_label();
                            let firmware = auth.hello.firmware.clone();
                            pending_auth = Some(auth);
                            emit(&ev_tx, &ctx, WorkerEvent::PinRequired { label, firmware });
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Firmware update failed: {e}"))),
                    }
                }

                WorkerCmd::RunLayoutMigration => {
                    let Some(active) = link.as_mut() else {
                        emit(&ev_tx, &ctx, WorkerEvent::Error("Not connected to radio.".into()));
                        continue;
                    };
                    let res = rustplug_link_io::migrate_layout_v2_to_v3(active, |stage, done, total| {
                        emit(&ev_tx, &ctx, WorkerEvent::Progress { stage: stage.into(), done, total });
                    })
                    .await;
                    match res {
                        Ok((backup_bytes, summary)) => {
                            let _ = active.refresh_info().await;
                            emit(&ev_tx, &ctx, WorkerEvent::LayoutMigrated { backup_bytes, summary });
                            read_all(active, &ev_tx, &ctx).await;
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Layout migration failed: {e}"))),
                    }
                }

                #[cfg(not(target_arch = "wasm32"))]
                WorkerCmd::RunStockBackup { port_name, reader_btf, stamp } => {
                    close_existing(&mut link, &mut pending_auth).await;
                    emit(&ev_tx, &ctx, WorkerEvent::Busy(format!("Opening {port_name} for stock backup…")));
                    let mut serial = match rustplug_link_io::native_serial::NativeSerialTransport::open(&port_name) {
                        Ok(t) => t,
                        Err(e) => {
                            emit(&ev_tx, &ctx, WorkerEvent::Error(e.to_string()));
                            continue;
                        }
                    };
                    let res = rustplug_link_io::backup_stock_via_reader(
                        &mut serial,
                        &reader_btf,
                        &stamp,
                        |stage, done, total| {
                            emit(&ev_tx, &ctx, WorkerEvent::Progress { stage: stage.into(), done, total });
                        },
                    )
                    .await;
                    let _ = serial.close().await;
                    match res {
                        Ok(outcome) => emit(&ev_tx, &ctx, WorkerEvent::StockBackedUp(outcome)),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Stock backup failed: {e}"))),
                    }
                }

                WorkerCmd::RunStockRestore { backup_bin, backup_name, confirmed_uid, stock_btf, battery_go_on } => {
                    if !battery_guard(&mut link, "going back to stock", battery_go_on, &ev_tx, &ctx).await {
                        continue;
                    }
                    let Some(active) = link.take() else {
                        emit(&ev_tx, &ctx, WorkerEvent::Error("Connect to the radio over USB cable first to run Back to Stock.".into()));
                        continue;
                    };
                    let res = rustplug_link_io::restore_stock_over_cable(
                        active,
                        &backup_bin,
                        &backup_name,
                        confirmed_uid,
                        &stock_btf,
                        |stage, done, total| {
                            emit(&ev_tx, &ctx, WorkerEvent::Progress { stage: stage.into(), done, total });
                        },
                    )
                    .await;
                    match res {
                        Ok(()) => {
                            emit(&ev_tx, &ctx, WorkerEvent::StockRestored);
                            emit(&ev_tx, &ctx, WorkerEvent::Disconnected("Restored to stock firmware.".into()));
                        }
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("Back to stock failed: {e}"))),
                    }
                }

                #[cfg(not(target_arch = "wasm32"))]
                WorkerCmd::Rig { req, reply } => {
                    use rustplug_link_io::rigctl::{rprt, RigReply, RigRequest};
                    let now = rustplug_link_io::time::now_ms();
                    let Some(active) = link.as_mut() else {
                        let _ = reply.send(RigReply::Err(rprt::EIO, "not connected".into()));
                        continue;
                    };
                    let err = |e: rustplug_link_io::LinkError| -> RigReply {
                        let code = match &e {
                            rustplug_link_io::LinkError::RadioStatus { .. } => rprt::ERJCTED,
                            rustplug_link_io::LinkError::Timeout { .. } => rprt::ETIMEOUT,
                            _ => rprt::EIO,
                        };
                        RigReply::Err(code, e.to_string())
                    };
                    let r = match req {
                        RigRequest::State => match &rig_cache {
                            Some((t, s)) if now - t < 250.0 => RigReply::State(s.clone()),
                            _ => match active.read_rig_state().await {
                                Ok(s) => {
                                    rig_cache = Some((now, s.clone()));
                                    RigReply::State(s)
                                }
                                Err(e) => err(e),
                            },
                        },
                        RigRequest::SetFreq { slot, hz } => {
                            rig_cache = None;
                            active.rig_set_freq(slot, hz).await.map_or_else(err, |_| RigReply::Ok)
                        }
                        RigRequest::SetMode { slot, mode } => {
                            rig_cache = None;
                            active.rig_set_mode(slot, mode).await.map_or_else(err, |_| RigReply::Ok)
                        }
                        RigRequest::Ptt { slot, on: true } => {
                            rig_cache = None;
                            match active.remote_ptt(Ptt::On(slot)).await {
                                Ok(()) => {
                                    rig_keyed = Some(slot);
                                    rig_alive_ms = now;
                                    emit(&ev_tx, &ctx, WorkerEvent::RigPtt(true));
                                    RigReply::Ok
                                }
                                Err(e) => {
                                    emit(&ev_tx, &ctx, WorkerEvent::Notice(format!("Remote PTT refused: {e}")));
                                    err(e)
                                }
                            }
                        }
                        RigRequest::Ptt { on: false, .. } => {
                            rig_cache = None;
                            let r = active.remote_ptt(Ptt::Off).await;
                            if rig_keyed.take().is_some() {
                                emit(&ev_tx, &ctx, WorkerEvent::RigPtt(false));
                            }
                            r.map_or_else(err, |_| RigReply::Ok)
                        }
                    };
                    let _ = reply.send(r);
                }

                WorkerCmd::WriteSsbLive(stock_btf) => {
                    let Some(active) = link.as_mut() else {
                        emit(&ev_tx, &ctx, WorkerEvent::Error("Connect to radio first to send SSB patch live.".into()));
                        continue;
                    };
                    let res = active
                        .write_ssb_patch_live(&stock_btf, |stage, done, total| {
                            emit(&ev_tx, &ctx, WorkerEvent::Progress { stage: stage.into(), done, total });
                        })
                        .await;
                    match res {
                        Ok(msg) => emit(&ev_tx, &ctx, WorkerEvent::SsbWritten(msg)),
                        Err(e) => emit(&ev_tx, &ctx, WorkerEvent::Error(format!("SSB_WRITE failed: {e}"))),
                    }
                }

                #[cfg(not(target_arch = "wasm32"))]
                WorkerCmd::BuildArmFirmware { flavour, ferrite_dir } => {
                    emit(
                        &ev_tx,
                        &ctx,
                        WorkerEvent::Busy(format!("Building ARM Cortex-M4F target: {}…", flavour.label())),
                    );
                    let tx2 = ev_tx.clone();
                    let ctx2 = ctx.clone();
                    std::thread::spawn(move || {
                        match rustplug_fw_studio::packager::build_arm_firmware(flavour, &ferrite_dir) {
                            Ok(art) => emit(&tx2, &ctx2, WorkerEvent::FirmwareBuilt(Box::new(art))),
                            Err(e) => emit(&tx2, &ctx2, WorkerEvent::Error(e)),
                        }
                    });
                }
            }
        } else if let Some(active) = link.as_mut() {
            // Periodic background poll for unsolicited frames (`AUDIO_DATA`, `EVENT`) + Live View refresh.
            match active.poll_unsolicited(12).await {
                Ok(frames) => {
                    for f in frames {
                        match f {
                            UnsolicitedFrame::Audio {
                                samples,
                                slot,
                                squelch_open,
                                is_broadcast,
                                is_hf,
                            } => {
                                emit(
                                    &ev_tx,
                                    &ctx,
                                    WorkerEvent::AudioChunk {
                                        samples,
                                        slot,
                                        squelch_open,
                                        is_broadcast,
                                        is_hf,
                                    },
                                );
                            }
                            UnsolicitedFrame::UiDelta(bytes) => match live_client.apply(&bytes) {
                                Applied::Shown => {
                                    let ui = ferrite_console_core::ui::parse(&live_client.text());
                                    emit(&ev_tx, &ctx, WorkerEvent::LiveUi(ui));
                                }
                                Applied::Resync => {
                                    let mask = base_sub_mask(live_polling);
                                    let _ = active.subscribe_events(mask, 5, false, live_with_items).await;
                                }
                                Applied::Partial => {}
                            },
                            UnsolicitedFrame::Event(ev) => {
                                emit(&ev_tx, &ctx, WorkerEvent::RadioEvent(ev));
                            }
                        }
                    }
                }
                Err(rustplug_link_io::LinkError::Disconnected(why)) => {
                    audio_listening = false;
                    link = None;
                    emit(&ev_tx, &ctx, WorkerEvent::Disconnected(why));
                    continue;
                }
                Err(_) => {}
            }

            if live_polling && active.kind() != TransportKind::Bluetooth {
                if let Ok(ui) = active.read_ui(live_with_items).await {
                    emit(&ev_tx, &ctx, WorkerEvent::LiveUi(ui));
                }
            }

            // The Waterfall page: the band scope's latest sweep (RustPlug's test firmware only).
            if scope_polling {
                match active.read_scope().await {
                    Ok(frame) => emit(&ev_tx, &ctx, WorkerEvent::Scope(frame)),
                    Err(e) if e.is_unsupported() => {
                        scope_polling = false;
                        emit(&ev_tx, &ctx, WorkerEvent::ScopeUnsupported);
                    }
                    Err(_) => {}
                }
            }

            let now = rustplug_link_io::time::now_ms();
            if now - last_sub_renew_ms > 24_000.0 {
                last_sub_renew_ms = now;
                let mask = base_sub_mask(live_polling && active.kind() == TransportKind::Bluetooth);
                let _ = active.subscribe_events(mask, 5, true, live_with_items).await;
            }

            // LINK-20: a keyed remote PTT needs a keepalive at least every 2 s, or the radio unkeys.
            if rig_keyed.is_some() && now - rig_alive_ms > 700.0 {
                rig_alive_ms = now;
                if let Err(e) = active.remote_ptt(Ptt::Alive).await {
                    rig_keyed = None;
                    emit(&ev_tx, &ctx, WorkerEvent::RigPtt(false));
                    emit(&ev_tx, &ctx, WorkerEvent::Notice(format!("Remote PTT ended: {e}")));
                }
            }
        }
    }
}

fn base_sub_mask(with_ble_ui: bool) -> u8 {
    use ferrite_core::link::event;
    let mut m = event::SUB_HEARD | event::SUB_MSGS | event::SUB_LOG;
    if with_ble_ui {
        m |= event::SUB_UI;
    }
    m
}

/// Decision 477: check the connected radio's battery before writing firmware or stock data. Emits the refusal or advice;
/// `false` when the step must not start. With no link (the radio is in its bootloader) there is nothing to read.
async fn battery_guard(
    link: &mut Option<AsyncLink>,
    what: &str,
    go_on: bool,
    ev_tx: &std_mpsc::Sender<WorkerEvent>,
    ctx: &egui::Context,
) -> bool {
    let Some(active) = link.as_mut() else { return true };
    let pct = active.read_battery_pct().await;
    match rustplug_link_io::client::battery_check(pct, what, go_on) {
        Ok(None) => true,
        Ok(Some(advice)) => {
            emit(ev_tx, ctx, WorkerEvent::Notice(advice));
            true
        }
        Err(why) => {
            emit(ev_tx, ctx, WorkerEvent::Error(why));
            false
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
    let uid_text = info
        .as_ref()
        .and_then(|i| i.uid.as_deref())
        .and_then(|u| <[u8; 12]>::try_from(u).ok())
        .map(|arr| {
            let w0 = u32::from_le_bytes([arr[0], arr[1], arr[2], arr[3]]);
            let w1 = u32::from_le_bytes([arr[4], arr[5], arr[6], arr[7]]);
            let w2 = u32::from_le_bytes([arr[8], arr[9], arr[10], arr[11]]);
            ferrite_console_core::install::uid_text([w0, w1, w2])
        });
    let conn = ConnectedInfo {
        label: active.transport_label(),
        kind: active.kind(),
        firmware: active.hello.firmware.clone(),
        build: active
            .hello
            .build
            .as_ref()
            .map(|b| b.label())
            .unwrap_or_else(|| "unknown".into()),
        caps: active.hello.caps,
        baud_rate: active.baud_rate,
        layouts: active.hello.layouts,
        callsign: info.as_ref().map(|i| i.callsign.clone()).unwrap_or_default(),
        region: info.as_ref().map(|i| i.region).unwrap_or(0),
        channels: info.as_ref().map(|i| i.channels).unwrap_or(0),
        zones: info.as_ref().map(|i| i.zones).unwrap_or(0),
        uid_text,
    };
    emit(ev_tx, ctx, WorkerEvent::Connected(conn));

    // If chip layout needs migration (`pending()`), wait for user's "Finish the update…" click rather than failing READ_MANY.
    if active.hello.layouts.is_some_and(|l| l.pending()) {
        emit(
            ev_tx,
            ctx,
            WorkerEvent::Notice(
                "Radio layout migration (Layout 2 -> Layout 3) is waiting. Click \"Finish the update…\" in the top banner or Firmware tab."
                    .into(),
            ),
        );
        *link_slot = Some(active);
        return;
    }

    let _ = active.subscribe_events(base_sub_mask(false), 5, false, true).await;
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

    // Best-effort read of extended lists, APRS, Event Log, and Satellites (non-fatal on DemoRadio).
    let dtmf = active.read_dtmf().await.ok();
    let quick = active.read_quick_messages().await.ok();
    let waypoints = active.read_waypoints().await.ok();
    let pager_names = active.read_pager_names().await.ok();
    let contacts = active.read_contacts().await.ok();
    let aprs_settings = active.read_aprs_settings().await.ok();
    let aprs_heard = active.read_aprs_heard().await.ok();
    let aprs_msgs = active.read_aprs_messages().await.ok();
    let event_log = active.read_event_log(500).await.ok();
    let satellites = active.read_satellites().await.ok();
    if let Ok(place) = active.read_radio_place().await {
        emit(ev_tx, ctx, WorkerEvent::RadioPlace(place));
    }

    emit(
        ev_tx,
        ctx,
        WorkerEvent::ExtendedLoaded(Box::new(ExtendedRadioSnapshot {
            dtmf,
            quick,
            waypoints,
            pager_names,
            contacts,
            aprs_settings,
            aprs_heard,
            aprs_msgs,
            event_log,
            satellites,
        })),
    );
}
