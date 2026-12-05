use std::sync::mpsc;

use egui::{Color32, CornerRadius, Frame, Margin, RichText, Stroke};
use ferrite_console_core::aprs::Event as RadioPushEvent;
use ferrite_console_core::chirp;
use ferrite_console_core::plan::{Plan, Set};
use ferrite_console_core::presets;
use ferrite_console_core::sats;
use ferrite_console_core::settings;
use rustplug_codeplug::{
    pack_from_json, pack_to_json, read_codeplug_bytes, write_ferrite_zip, ArchiveContact,
    CodeplugArchive, RadioMeta, ZonePack,
};
use rustplug_link_io::{AsyncLink, ContactEntry, TransportKind};
#[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
use rustplug_link_io::BleDeviceInfo;
#[cfg(not(target_arch = "wasm32"))]
use rustplug_link_io::PortInfo;
use rustplug_lint::{lint_all, LintIssue, Region, Severity};

use crate::editor::{EditorState, PersistedDraft, ZoneFilter};
use crate::file_io::{self, BinaryPickKind, FileDialogResult, TextPickKind};
use crate::history::History;
use crate::theme::{self, Palette, ThemeMode};
use crate::ui::activity::ActivityUiState;
use crate::ui::aprs::AprsUiState;
use crate::ui::channels::ChannelsUiState;
use crate::ui::codeplug::CodeplugUiState;
use crate::ui::decoders::DecodersUiState;
use crate::ui::dtmf::DtmfUiState;
use crate::ui::firmware::{FirmwareSubTab, FirmwareUiState};
use crate::ui::library::{LibraryUiActions, LibraryUiState};
use crate::ui::lint::LintUiState;
use crate::ui::live::{LiveUiState, SlotTuneRequest};
use crate::ui::presets::PresetsUiState;
use crate::ui::satellites::SatellitesUiState;
use crate::ui::settings::SettingsUiState;
use crate::ui::simulator::SimulatorUiState;
use crate::ui::sstv::SstvUiState;
use crate::ui::terminal::TerminalUiState;
use crate::ui::zones::ZonesUiState;
use crate::worker::{ConnectedInfo, RadioWorker, WorkerCmd, WorkerEvent};

const DRAFT_STORAGE_KEY: &str = "rustplug.draft.v1";
const PACKS_STORAGE_KEY: &str = "rustplug.zone_packs.v1";
const HISTORY_STORAGE_KEY: &str = "rustplug.station_history.v1";
const THEME_STORAGE_KEY: &str = "rustplug.theme.v1";
/// Your callsign for the Hardware Simulator's radio (in place of the firmware sample's VA7FER).
const SIM_CALL_STORAGE_KEY: &str = "rustplug.sim_callsign.v1";

/// Top-level sidebar sections covering 100% of Ferrite Console + Firmware Studio + Simulator.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    ChannelsAndZones,
    LiveView,
    Waterfall,
    RadioSettings,
    Aprs,
    Decoders,
    Satellites,
    Sstv,
    Firmware,
    Simulator,
    ActivityLog,
    Terminal,
    Bridges,
    Linter,
    Codeplugs,
    About,
}

/// Sub-tabs inside `Section::ChannelsAndZones`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChannelsSubTab {
    Channels,
    Zones,
    Presets,
    Library,
}

/// Sub-tabs inside `Section::RadioSettings`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsSubTab {
    RadioSettings,
    DtmfMemories,
}

struct ProgressState {
    stage: String,
    done: usize,
    total: usize,
}

struct ChirpImportModal {
    file_name: String,
    csv: String,
    zone_name: String,
}

pub struct RustPlugApp {
    theme_mode: ThemeMode,
    section: Section,
    prev_section: Section,
    ch_sub: ChannelsSubTab,
    set_sub: SettingsSubTab,
    welcome_open: bool,

    worker: RadioWorker,
    file_tx: mpsc::Sender<FileDialogResult>,
    file_rx: mpsc::Receiver<FileDialogResult>,

    connected: Option<ConnectedInfo>,
    busy: Option<ProgressState>,
    status_line: String,
    error_line: Option<String>,
    notice_line: Option<String>,

    editor: EditorState,
    last_backup: Option<Set>,
    issues: Vec<LintIssue>,

    // Per-section UI states
    channels_ui: ChannelsUiState,
    zones_ui: ZonesUiState,
    presets_ui: PresetsUiState,
    library_ui: LibraryUiState,
    library_modal_open: bool,
    live_ui: LiveUiState,
    waterfall_ui: crate::ui::waterfall::WaterfallUiState,
    settings_ui: SettingsUiState,
    dtmf_ui: DtmfUiState,
    aprs_ui: AprsUiState,
    bridges_ui: crate::ui::bridges::BridgesUiState,
    decoders_ui: DecodersUiState,
    satellites_ui: SatellitesUiState,
    sstv_ui: SstvUiState,
    firmware_ui: FirmwareUiState,
    simulator_ui: SimulatorUiState,
    activity_ui: ActivityUiState,
    terminal_ui: TerminalUiState,
    lint_ui: LintUiState,
    codeplug_ui: CodeplugUiState,

    // Modals
    #[cfg(not(target_arch = "wasm32"))]
    port_picker_open: bool,
    #[cfg(not(target_arch = "wasm32"))]
    ports: Vec<PortInfo>,
    #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
    ble_picker_open: bool,
    #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
    ble_devices: Vec<BleDeviceInfo>,
    pin_modal: Option<(String, String)>,
    pin_input: String,
    write_review: Option<Plan>,
    preset_write_review: Option<presets::Plan>,
    settings_write_review: Option<settings::Plan>,
    chirp_modal: Option<ChirpImportModal>,
    move_modal_input: Option<String>,
    renumber_modal_input: Option<String>,
}

impl RustPlugApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install_fonts(&cc.egui_ctx);

        let mut theme_mode = ThemeMode::Dark;
        let mut editor = EditorState::default();
        let mut codeplug_ui = CodeplugUiState::default();
        let mut aprs_ui = AprsUiState::default();
        let mut notice_line = None;
        let mut simulator_ui = SimulatorUiState::default();

        if let Some(storage) = cc.storage {
            if let Some(t) = storage.get_string(THEME_STORAGE_KEY) {
                if let Ok(m) = serde_json::from_str::<ThemeMode>(&t) {
                    theme_mode = m;
                }
            }
            if let Some(raw) = storage.get_string(DRAFT_STORAGE_KEY) {
                if let Ok(draft) = serde_json::from_str::<PersistedDraft>(&raw) {
                    if !draft.table.channels.is_empty() {
                        let count = draft.table.channels.len();
                        editor.load_draft(draft);
                        notice_line = Some(format!(
                            "Restored local draft ({count} channels) from previous session."
                        ));
                    }
                }
            }
            if let Some(raw_packs) = storage.get_string(PACKS_STORAGE_KEY) {
                if let Ok(packs) = serde_json::from_str::<Vec<ZonePack>>(&raw_packs) {
                    codeplug_ui.packs = packs;
                }
            }
            if let Some(call) = storage.get_string(SIM_CALL_STORAGE_KEY) {
                if !call.is_empty() {
                    simulator_ui.apply_callsign(&call);
                }
            }
            if let Some(raw) = storage.get_string(HISTORY_STORAGE_KEY) {
                if let Ok(mut h) = serde_json::from_str::<History>(&raw) {
                    h.prune(rustplug_link_io::time::unix_ms());
                    aprs_ui.history = h;
                }
            }
        }

        theme::apply_theme(&cc.egui_ctx, theme_mode);

        let worker = RadioWorker::start(cc.egui_ctx.clone());
        #[cfg(not(target_arch = "wasm32"))]
        worker.send(WorkerCmd::RefreshPorts);

        let (file_tx, file_rx) = mpsc::channel();
        let lint_ui = LintUiState::default();
        let issues = lint_all(&editor.table, editor.home, &editor.presets, lint_ui.config);
        let mut channels_ui = ChannelsUiState::default();
        if let Some(first) = editor.table.channels.first() {
            channels_ui.select_channel(first.number);
        }

        Self {
            theme_mode,
            section: Section::ChannelsAndZones,
            prev_section: Section::ChannelsAndZones,
            ch_sub: ChannelsSubTab::Channels,
            set_sub: SettingsSubTab::RadioSettings,
            welcome_open: true,
            worker,
            file_tx,
            file_rx,
            connected: None,
            busy: None,
            status_line: "Disconnected".into(),
            error_line: None,
            notice_line,
            editor,
            last_backup: None,
            issues,
            channels_ui,
            zones_ui: ZonesUiState::default(),
            presets_ui: PresetsUiState::default(),
            library_ui: LibraryUiState::default(),
            library_modal_open: false,
            live_ui: LiveUiState::default(),
            waterfall_ui: Default::default(),
            settings_ui: SettingsUiState::default(),
            dtmf_ui: DtmfUiState::default(),
            aprs_ui,
            bridges_ui: Default::default(),
            decoders_ui: DecodersUiState::default(),
            satellites_ui: SatellitesUiState::default(),
            sstv_ui: SstvUiState::default(),
            firmware_ui: FirmwareUiState::default(),
            simulator_ui,
            activity_ui: ActivityUiState::default(),
            terminal_ui: TerminalUiState::default(),
            lint_ui,
            codeplug_ui,
            #[cfg(not(target_arch = "wasm32"))]
            port_picker_open: false,
            #[cfg(not(target_arch = "wasm32"))]
            ports: Vec::new(),
            #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
            ble_picker_open: false,
            #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
            ble_devices: Vec::new(),
            pin_modal: None,
            pin_input: String::new(),
            write_review: None,
            preset_write_review: None,
            settings_write_review: None,
            chirp_modal: None,
            move_modal_input: None,
            renumber_modal_input: None,
        }
    }

    fn recompute_lint(&mut self) {
        self.issues = lint_all(
            &self.editor.table,
            self.editor.home,
            &self.editor.presets,
            self.lint_ui.config,
        );
    }

    fn dispatch_tune(&mut self, req: SlotTuneRequest) {
        self.live_ui.record_recent_tune(req.clone());
        self.worker.send(WorkerCmd::TuneSlot {
            slot: req.slot,
            hz: req.hz,
            mode: req.mode,
            tx_tone: req.tx_tone,
            rx_tone: req.rx_tone,
            shift_hz: req.shift_hz,
        });
    }

    fn handle_library_actions(&mut self, ctx: &egui::Context, act: LibraryUiActions) {
        if act.dirty {
            self.recompute_lint();
        }
        if let Some(n) = act.notice {
            self.notice_line = Some(n);
        }
        if let Some(e) = act.error {
            self.error_line = Some(e);
        }
        if let Some(t1) = act.tune {
            self.dispatch_tune(t1);
        }
        if let Some(t2) = act.tune_second {
            self.dispatch_tune(t2);
        }
        if act.import_sites_file {
            file_io::pick_text_file(
                TextPickKind::LibrarySitesFile,
                "Import Columnar Tile JSON or RepeaterBook CSV",
                "Site Data (.json, .csv)",
                &["json", "csv"],
                self.file_tx.clone(),
                ctx.clone(),
            );
        }
        if act.close_modal {
            self.library_modal_open = false;
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.welcome_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.welcome_open = false;
            return;
        }
        if ctx.wants_keyboard_input() {
            return;
        }
        let undo = ctx.input(|i| i.modifiers.command && !i.modifiers.shift && i.key_pressed(egui::Key::Z));
        let redo = ctx.input(|i| {
            (i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::Z))
                || (i.modifiers.command && i.key_pressed(egui::Key::Y))
        });
        if (undo && self.editor.undo()) || (redo && self.editor.redo()) {
            self.recompute_lint();
        }
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Some(ev) = self.worker.try_recv() {
            match ev {
                #[cfg(not(target_arch = "wasm32"))]
                WorkerEvent::Ports(ports) => self.ports = ports,
                #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
                WorkerEvent::BleDevices(devs) => {
                    self.busy = None;
                    self.ble_devices = devs;
                }
                WorkerEvent::Busy(stage) => {
                    self.error_line = None;
                    self.busy = Some(ProgressState { stage, done: 0, total: 0 });
                }
                WorkerEvent::Progress { stage, done, total } => {
                    self.busy = Some(ProgressState { stage, done, total });
                }
                WorkerEvent::PinRequired { label, firmware } => {
                    self.busy = None;
                    self.welcome_open = false;
                    self.pin_input.clear();
                    self.pin_modal = Some((label, firmware));
                }
                WorkerEvent::Connected(info) => {
                    self.welcome_open = false;
                    self.pin_modal = None;
                    self.error_line = None;
                    self.lint_ui.config.region = Region::from_radio_byte(info.region);
                    self.status_line = format!("Connected: {}", info.label);
                    let live_now = self.section == Section::LiveView;
                    self.connected = Some(info);
                    self.waterfall_ui.on_connected();
                    if self.section == Section::Waterfall {
                        self.worker.send(WorkerCmd::SetScopePolling(true));
                    }
                    if live_now {
                        self.worker.send(WorkerCmd::SetLivePolling {
                            active: true,
                            with_items: self.live_ui.with_items,
                        });
                    }
                    if self.satellites_ui.set_clock_on_connect {
                        self.worker.send(WorkerCmd::SyncClock {
                            now_unix: SatellitesUiState::now_unix(),
                            quiet: true,
                        });
                    }
                }
                WorkerEvent::ReadComplete { set, presets, settings, warnings } => {
                    self.busy = None;
                    self.editor.load_from_radio(set, presets, settings);
                    self.recompute_lint();
                    if self.channels_ui.selected.is_none()
                        || !self
                            .editor
                            .table
                            .channels
                            .iter()
                            .any(|c| Some(c.number) == self.channels_ui.selected)
                    {
                        if let Some(first) = self.editor.table.channels.first() {
                            self.channels_ui.select_channel(first.number);
                        }
                    }
                    if !warnings.is_empty() {
                        self.error_line = Some(warnings.join(" | "));
                    }
                }
                WorkerEvent::ExtendedLoaded(snap) => {
                    if let Some(d) = snap.dtmf {
                        self.dtmf_ui.set_from_radio(d);
                    }
                    if let Some(q) = snap.quick {
                        self.aprs_ui.set_quick(q);
                    }
                    if let Some(w) = snap.waypoints {
                        self.aprs_ui.set_waypoints(w);
                    }
                    if let Some(pn) = snap.pager_names {
                        self.decoders_ui.set_pager_names(pn);
                    }
                    if let Some(ct) = snap.contacts {
                        self.aprs_ui.set_contacts(ct);
                    }
                    if let Some(ap) = snap.aprs_settings {
                        self.aprs_ui.set_aprs_settings(ap);
                    }
                    if let Some(hd) = snap.aprs_heard {
                        self.aprs_ui.set_heard(hd);
                    }
                    if let Some(ms) = snap.aprs_msgs {
                        self.aprs_ui.msgs = ms;
                    }
                    if let Some(lg) = snap.event_log {
                        self.activity_ui.set_records(lg);
                    }
                    if let Some(st) = snap.satellites {
                        let now = SatellitesUiState::now_unix();
                        let held_ids: std::collections::BTreeSet<u32> = st.held.iter().map(|s| s.id).collect();
                        let same_set = held_ids == self.satellites_ui.picked_ids;
                        let should_sync = self.satellites_ui.auto_sync_on_connect
                            && sats::sync_due(self.satellites_ui.catalog.built, same_set, st.info, now);
                        self.satellites_ui.radio_state = Some(st);
                        if should_sync {
                            let (records, decl_tenths, file_built, now_unix) =
                                self.satellites_ui.build_write_payload(now);
                            self.worker.send(WorkerCmd::WriteSatellites {
                                records,
                                decl_tenths,
                                file_built,
                                now_unix,
                            });
                        }
                    }
                }
                WorkerEvent::WriteComplete(outcome) => {
                    self.busy = None;
                    self.last_backup = Some(outcome.backup);
                    self.editor.base = outcome.readback.clone();
                    self.editor.table = outcome.readback;
                    self.recompute_lint();
                    self.notice_line = Some(if outcome.verified {
                        format!(
                            "Wrote {} channel/zone op(s) and verified readback cleanly.",
                            outcome.ops_written
                        )
                    } else {
                        format!(
                            "Wrote {} op(s), but readback differed from expected table.",
                            outcome.ops_written
                        )
                    });
                }
                WorkerEvent::PresetWriteComplete(outcome) => {
                    self.busy = None;
                    self.editor.base_presets = outcome.readback.clone();
                    self.editor.presets = outcome.readback;
                    self.recompute_lint();
                    self.notice_line = Some(if outcome.verified {
                        format!(
                            "Wrote {} preset op(s) and verified readback cleanly.",
                            outcome.ops_written
                        )
                    } else {
                        "Wrote presets, but readback differed.".into()
                    });
                }
                WorkerEvent::SettingsWriteComplete(outcome) => {
                    self.busy = None;
                    self.editor.base_settings = Some(outcome.readback.clone());
                    self.editor.settings = Some(outcome.readback);
                    self.notice_line = Some(if outcome.verified {
                        "Wrote radio settings (3-way merged) and verified readback.".into()
                    } else {
                        "Wrote radio settings, but readback differed.".into()
                    });
                }
                WorkerEvent::LiveUi(ui) => {
                    self.live_ui.screen = Some(ui);
                }
                WorkerEvent::Scope(frame) => self.waterfall_ui.push(frame),
                WorkerEvent::ScopeUnsupported => self.waterfall_ui.unsupported = true,
                WorkerEvent::SlotTuned { slot, hz, mode } => {
                    let ch = (b'A' + slot.min(2)) as char;
                    self.notice_line = Some(format!(
                        "Tuned Slot {ch} to {:.4} MHz ({mode}).",
                        hz as f64 / 1e6
                    ));
                }
                WorkerEvent::BaudChanged(rate) => {
                    self.busy = None;
                    if let Some(c) = &mut self.connected {
                        c.baud_rate = rate;
                    }
                    self.notice_line = Some(format!("Switched USB cable to {rate} baud."));
                }
                WorkerEvent::AudioState { listening, sample_rate } => {
                    self.live_ui.listening = listening;
                    self.live_ui.sample_rate = sample_rate;
                }
                WorkerEvent::AudioChunk { samples, slot, squelch_open, .. } => {
                    self.live_ui.on_audio_chunk(&samples, slot, squelch_open);
                }
                WorkerEvent::RadioEvent(rev) => {
                    if let RadioPushEvent::Log { record } = &rev {
                        self.activity_ui.push_live_record(record.clone());
                    }
                    self.aprs_ui.on_push_event(&rev);
                }
                WorkerEvent::DtmfLoaded { list, wrote } => {
                    self.busy = None;
                    self.dtmf_ui.set_from_radio(list);
                    if wrote {
                        self.notice_line = Some("Wrote 16 DTMF memories and verified readback.".into());
                    }
                }
                WorkerEvent::QuickLoaded { list, wrote } => {
                    self.busy = None;
                    self.aprs_ui.set_quick(list);
                    if wrote {
                        self.notice_line = Some("Wrote APRS quick messages and verified readback.".into());
                    }
                }
                WorkerEvent::WaypointsLoaded { list, wrote } => {
                    self.busy = None;
                    let n = list.len();
                    self.aprs_ui.set_waypoints(list);
                    if wrote {
                        self.notice_line = Some(format!("Synced waypoints ({n} on radio)."));
                    }
                }
                WorkerEvent::PagerNamesLoaded { list, wrote } => {
                    self.busy = None;
                    self.decoders_ui.set_pager_names(list);
                    if wrote {
                        self.notice_line = Some("Wrote POCSAG pager capcode names.".into());
                    }
                }
                WorkerEvent::RigPtt(on) => self.bridges_ui.rig_keyed = on,
                WorkerEvent::RadioPlace(place) => {
                    self.aprs_ui.me = place;
                }
                WorkerEvent::AprsLoaded { heard, msgs, contacts, aprs_settings } => {
                    self.busy = None;
                    self.aprs_ui.set_heard(heard);
                    self.aprs_ui.msgs = msgs;
                    if let Some(ct) = contacts {
                        self.aprs_ui.set_contacts(ct);
                    }
                    if let Some(ap) = aprs_settings {
                        self.aprs_ui.set_aprs_settings(ap);
                    }
                }
                WorkerEvent::ContactsWritten(list) => {
                    self.busy = None;
                    let n = list.len();
                    self.aprs_ui.set_contacts(list);
                    self.notice_line = Some(format!("Wrote APRS contacts ({n} stored)."));
                }
                WorkerEvent::AprsSettingsWritten(pair) => {
                    self.busy = None;
                    self.aprs_ui.set_aprs_settings(pair);
                    self.notice_line = Some("Wrote APRS settings and verified readback.".into());
                }
                WorkerEvent::EventLogLoaded(recs) => {
                    self.busy = None;
                    self.activity_ui.set_records(recs);
                }
                WorkerEvent::TerminalOutput { cmd, output } => {
                    self.terminal_ui.append_exchange(&cmd, &output);
                }
                WorkerEvent::SatellitesLoaded { state, wrote } => {
                    self.busy = None;
                    let n = state.held.len();
                    self.satellites_ui.radio_state = Some(state);
                    if wrote {
                        self.notice_line = Some(format!(
                            "Wrote {n} satellite orbital element set(s) & WMM2025 declination to radio."
                        ));
                    }
                }
                WorkerEvent::ClockSynced(ts) => {
                    self.notice_line = Some(format!("Synchronized radio UTC clock ({ts})."));
                }
                WorkerEvent::SstvLoaded { slots, wrote } => {
                    self.busy = None;
                    self.sstv_ui.set_slots(slots);
                    if wrote {
                        self.notice_line = Some("Wrote 320×256 RGB565 SSTV picture to Slot 0 and verified CRC-32!".into());
                    }
                }
                WorkerEvent::FirmwareUpdated(out) => {
                    self.busy = None;
                    self.notice_line = Some(format!(
                        "Firmware updated to {} ({}) · {} SPI parts written!",
                        out.version_after, out.build_after, out.parts_written
                    ));
                }
                WorkerEvent::LayoutMigrated { backup_bytes, summary } => {
                    self.busy = None;
                    if let Some(c) = &mut self.connected {
                        c.layouts = None;
                    }
                    self.notice_line = Some(format!(
                        "Migrated Layout 2 → Layout 3 ({} channels, {} zones). Saving Layout 2 backup…",
                        summary.channels, summary.zones
                    ));
                    file_io::save_bytes_file(
                        "rt950pro-layout2-backup.frlb".into(),
                        "Layout 2 Migration Backup",
                        "frlb",
                        backup_bytes,
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                WorkerEvent::StockBackedUp(outcome) => {
                    self.busy = None;
                    let fname = outcome.suggested_file_name.clone();
                    self.firmware_ui.on_stock_backed_up(outcome);
                    self.notice_line = Some(format!(
                        "Whole-chip SPI backup read & CRC-verified! Click \"2. Save {fname}…\" to unlock install."
                    ));
                }
                WorkerEvent::StockRestored => {
                    self.busy = None;
                    self.notice_line = Some("Radio restored to factory stock firmware!".into());
                }
                WorkerEvent::SsbWritten(msg) => {
                    self.busy = None;
                    self.notice_line = Some(msg);
                }
                WorkerEvent::FirmwareBuilt(art) => {
                    self.busy = None;
                    self.notice_line = Some(format!(
                        "Built {} v{} ({}) — {} bytes!",
                        art.flavour.label(),
                        art.version,
                        art.build_id,
                        art.btf.len()
                    ));
                    self.firmware_ui.last_artifact = Some(*art);
                }
                WorkerEvent::Notice(msg) => {
                    self.busy = None;
                    self.notice_line = Some(msg);
                }
                WorkerEvent::Disconnected(why) => {
                    self.busy = None;
                    self.connected = None;
                    self.pin_modal = None;
                    self.live_ui.on_disconnected();
                    self.status_line = why;
                }
                WorkerEvent::Error(msg) => {
                    self.busy = None;
                    self.error_line = Some(msg);
                }
            }
        }

        while let Ok(res) = self.file_rx.try_recv() {
            match res {
                FileDialogResult::ChirpOpened { file_name, text } => {
                    let zone_name = chirp::zone_name_for(&file_name, &self.editor.table.zones);
                    self.chirp_modal = Some(ChirpImportModal { file_name, csv: text, zone_name });
                }
                FileDialogResult::CodeplugOpened { file_name, bytes, for_diff } => {
                    match read_codeplug_bytes(&bytes) {
                        Ok(archive) => {
                            if for_diff {
                                self.codeplug_ui.set_incoming(file_name, archive, &self.editor);
                                self.section = Section::Codeplugs;
                            } else {
                                let mut parts = Vec::new();
                                self.editor.push_undo();
                                if let Some(ch) = archive.channels {
                                    parts.push(format!("{} channels", ch.channels.len()));
                                    self.editor.table = ch;
                                }
                                if let Some(pr) = archive.presets {
                                    parts.push(format!("{} presets", pr.len()));
                                    self.editor.presets = pr;
                                }
                                if let Some(st) = archive.settings {
                                    parts.push("settings".into());
                                    self.editor.settings = Some(st);
                                }
                                if let Some(ap) = archive.aprs_settings {
                                    parts.push("aprs".into());
                                    self.aprs_ui.aprs_settings = Some(ap);
                                }
                                if let Some(ct) = archive.contacts {
                                    parts.push(format!("{} contacts", ct.len()));
                                    self.aprs_ui.contacts = ct
                                        .into_iter()
                                        .map(|c| ContactEntry { call: c.call, name: c.name })
                                        .collect();
                                }
                                if let Some(qk) = archive.quick {
                                    parts.push("quick".into());
                                    self.aprs_ui.quick = qk;
                                }
                                if let Some(wp) = archive.waypoints {
                                    parts.push(format!("{} waypoints", wp.len()));
                                    self.aprs_ui.waypoints = wp;
                                }
                                if let Some(dt) = archive.dtmf {
                                    parts.push("dtmf".into());
                                    self.dtmf_ui.list = dt;
                                }
                                self.welcome_open = false;
                                self.recompute_lint();
                                self.notice_line = Some(format!(
                                    "Opened {file_name} ({}) as unwritten changes (Ctrl+Z to undo).",
                                    parts.join(", ")
                                ));
                            }
                        }
                        Err(e) => self.error_line = Some(format!("Couldn't open {file_name}: {e}")),
                    }
                }
                FileDialogResult::ZonePackOpened { file_name, text } => match pack_from_json(&text) {
                    Ok(pack) => {
                        let name = pack.name.clone();
                        let n = pack.channels.len();
                        self.codeplug_ui.packs.push(pack);
                        self.notice_line = Some(format!(
                            "Imported Zone Pack {name:?} ({n} channels) from {file_name}."
                        ));
                    }
                    Err(e) => self.error_line = Some(format!("Couldn't import {file_name}: {e}")),
                },
                FileDialogResult::BinaryOpened { kind, file_name, bytes } => match kind {
                    BinaryPickKind::FirmwareFfwOrBtf => {
                        match self.firmware_ui.load_ffw_or_btf(file_name, bytes) {
                            Ok(msg) => self.notice_line = Some(msg),
                            Err(e) => self.error_line = Some(e),
                        }
                    }
                    BinaryPickKind::StockSsbBtf => {
                        match self.firmware_ui.load_ssb_stock_btf(file_name, bytes) {
                            Ok(msg) => self.notice_line = Some(msg),
                            Err(e) => self.error_line = Some(e),
                        }
                    }
                    BinaryPickKind::ReaderBtf => {
                        self.firmware_ui.load_reader_btf(file_name, bytes);
                    }
                    BinaryPickKind::WholeChipBackupBin => {
                        self.firmware_ui.load_restore_backup(file_name, bytes);
                    }
                    BinaryPickKind::StockBtf => {
                        self.firmware_ui.load_restore_stock_btf(file_name, bytes);
                    }
                    BinaryPickKind::SstvPicture => {
                        match self.sstv_ui.stage_image_bytes(file_name.clone(), &bytes) {
                            Ok(()) => {
                                self.notice_line = Some(format!(
                                    "Cropped {file_name} to 320×256 RGB565 — ready to write to Slot 0."
                                ));
                            }
                            Err(e) => self.error_line = Some(e),
                        }
                    }
                },
                FileDialogResult::TextOpened { kind, file_name, text } => match kind {
                    TextPickKind::ContactsCsv => {
                        let n = self.aprs_ui.import_contacts_csv_text(&text);
                        self.notice_line = Some(format!("Imported {n} contact(s) from {file_name}."));
                    }
                    TextPickKind::WaypointsCsv => {
                        let n = self.aprs_ui.import_waypoints_csv_text(&text);
                        self.notice_line = Some(format!("Imported {n} waypoint(s) from {file_name}."));
                    }
                    TextPickKind::SatelliteCatalogJson => match self.satellites_ui.load_catalog_json(&text) {
                        Ok(n) => {
                            self.notice_line =
                                Some(format!("Loaded {n} workable FM/APRS satellites from {file_name}."));
                        }
                        Err(e) => self.error_line = Some(format!("{file_name}: {e}")),
                    },
                    TextPickKind::LibrarySitesFile => {
                        match self.library_ui.import_sites_text(&file_name, &text) {
                            Ok(n) => {
                                self.notice_line = Some(format!(
                                    "Imported {n} frequency site(s) from {file_name} into Near Me."
                                ));
                            }
                            Err(e) => self.error_line = Some(format!("{file_name}: {e}")),
                        }
                    }
                },
                FileDialogResult::SavedBackupGate { file_name } => {
                    self.firmware_ui.backup_saved_to_disk = true;
                    self.notice_line = Some(format!(
                        "Saved factory backup {file_name} — Step 3 (Install Ferrite) is now unlocked!"
                    ));
                }
                FileDialogResult::Saved { message } => self.notice_line = Some(message),
                FileDialogResult::Error(err) => self.error_line = Some(err),
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn trigger_web_serial(&mut self, ctx: &egui::Context) {
        let tx = self.worker.sender();
        let ctx = ctx.clone();
        self.error_line = None;
        self.busy = Some(ProgressState {
            stage: "Waiting for browser serial port chooser…".into(),
            done: 0,
            total: 0,
        });
        wasm_bindgen_futures::spawn_local(async move {
            match rustplug_link_io::web_serial::WebSerialTransport::request().await {
                Ok(t) => {
                    let _ = tx.unbounded_send(WorkerCmd::AttachTransport(Box::new(t)));
                }
                Err(e) => {
                    let _ = tx.unbounded_send(WorkerCmd::ReportError(e.to_string()));
                }
            }
            ctx.request_repaint();
        });
    }

    #[cfg(target_arch = "wasm32")]
    fn trigger_web_ble(&mut self, ctx: &egui::Context) {
        let tx = self.worker.sender();
        let ctx = ctx.clone();
        self.error_line = None;
        self.busy = Some(ProgressState {
            stage: "Waiting for browser Bluetooth chooser…".into(),
            done: 0,
            total: 0,
        });
        wasm_bindgen_futures::spawn_local(async move {
            match rustplug_link_io::web_ble::WebBleTransport::request().await {
                Ok(t) => {
                    let _ = tx.unbounded_send(WorkerCmd::AttachTransport(Box::new(t)));
                }
                Err(e) => {
                    let _ = tx.unbounded_send(WorkerCmd::ReportError(e.to_string()));
                }
            }
            ctx.request_repaint();
        });
    }

    fn save_ferrite_archive(&mut self, ctx: &egui::Context) {
        let radio_meta = self
            .connected
            .as_ref()
            .map(|c| RadioMeta {
                callsign: (!c.callsign.is_empty()).then(|| c.callsign.clone()),
                firmware: (!c.firmware.is_empty()).then(|| c.firmware.clone()),
                build: (!c.build.is_empty()).then(|| c.build.clone()),
            })
            .unwrap_or_default();
        let mut arc = CodeplugArchive::from_editor(
            Some(self.editor.table.clone()),
            (!self.editor.presets.is_empty()).then(|| self.editor.presets.clone()),
            self.editor.settings.clone(),
            radio_meta,
            "2026-12-02T00:00:00Z".into(),
        );
        // Populate all remaining `.ferrite` v2 parts (`aprs`, `contacts`, `quick`, `waypoints`, `dtmf`):
        if let Some(ap) = &self.aprs_ui.aprs_settings {
            arc.aprs_settings = Some(ap.clone());
            arc.manifest.parts.push("aprs".into());
        }
        if !self.aprs_ui.contacts.is_empty() {
            arc.contacts = Some(
                self.aprs_ui
                    .contacts
                    .iter()
                    .map(|c| ArchiveContact {
                        call: c.call.clone(),
                        name: c.name.clone(),
                    })
                    .collect(),
            );
            arc.manifest.parts.push("contacts".into());
        }
        if self.aprs_ui.quick.iter().any(|q| q.own) {
            arc.quick = Some(self.aprs_ui.quick.clone());
            arc.manifest.parts.push("quick".into());
        }
        if !self.aprs_ui.waypoints.is_empty() {
            arc.waypoints = Some(self.aprs_ui.waypoints.clone());
            arc.manifest.parts.push("waypoints".into());
        }
        if self
            .dtmf_ui
            .list
            .iter()
            .any(|m| !m.symbols.is_empty() || !m.name.is_empty())
        {
            arc.dtmf = Some(self.dtmf_ui.list.clone());
            arc.manifest.parts.push("dtmf".into());
        }

        match write_ferrite_zip(&arc) {
            Ok(bytes) => {
                let call = self
                    .connected
                    .as_ref()
                    .filter(|c| !c.callsign.is_empty())
                    .map(|c| c.callsign.as_str())
                    .unwrap_or("rustplug");
                file_io::save_bytes_file(
                    format!("{call}-codeplug.ferrite"),
                    "Ferrite Codeplug (.ferrite)",
                    "ferrite",
                    bytes,
                    self.file_tx.clone(),
                    ctx.clone(),
                );
            }
            Err(e) => self.error_line = Some(format!("Couldn't build .ferrite archive: {e}")),
        }
    }

    /// 236px Left Navigation Sidebar mirroring Ferrite Console's `App.svelte` + Hardware Simulator.
    fn render_sidebar(&mut self, ctx: &egui::Context, p: Palette) {
        let pending_ch = self.editor.pending_channel_count() + self.editor.pending_preset_count();
        let pending_set = self.editor.pending_settings_count() + self.dtmf_ui.pending_count();
        let err_count = self.issues.iter().filter(|i| i.severity == Severity::Error).count();
        let total_issues = self.issues.len();
        let unread_aprs = self.aprs_ui.msgs.iter().filter(|m| m.state == "unread").count();

        let side_frame = Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .inner_margin(Margin::symmetric(14, 16));

        egui::SidePanel::left("ferrite_sidebar")
            .resizable(false)
            .exact_width(236.0)
            .frame(side_frame)
            .show(ctx, |ui| {
                theme::wordmark(ui, p, 28.0);
                ui.add_space(12.0);

                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;

                    let ch_badge_str = format!("{pending_ch}");
                    let ch_badge = (pending_ch > 0).then_some((ch_badge_str.as_str(), p.amber, p.bg));
                    if theme::sidebar_item(
                        ui,
                        "Channels & Zones",
                        self.section == Section::ChannelsAndZones,
                        ch_badge,
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::ChannelsAndZones;
                    }

                    if theme::sidebar_item(
                        ui,
                        "Live View & Audio",
                        self.section == Section::LiveView,
                        self.live_ui.listening.then_some(("RX", p.green, p.bg)),
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::LiveView;
                    }

                    if theme::sidebar_item(ui, "Waterfall", self.section == Section::Waterfall, None, p).clicked() {
                        self.section = Section::Waterfall;
                    }

                    let set_badge_str = format!("{pending_set}");
                    let set_badge = (pending_set > 0).then_some((set_badge_str.as_str(), p.amber, p.bg));
                    if theme::sidebar_item(
                        ui,
                        "Radio Settings",
                        self.section == Section::RadioSettings,
                        set_badge,
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::RadioSettings;
                    }

                    let aprs_badge_str = format!("{unread_aprs}");
                    let aprs_badge = (unread_aprs > 0).then_some((aprs_badge_str.as_str(), p.green, p.bg));
                    if theme::sidebar_item(
                        ui,
                        "APRS & Maps",
                        self.section == Section::Aprs,
                        aprs_badge,
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::Aprs;
                    }

                    if theme::sidebar_item(
                        ui,
                        "POCSAG & Decoders",
                        self.section == Section::Decoders,
                        None,
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::Decoders;
                    }

                    if theme::sidebar_item(
                        ui,
                        "Satellites",
                        self.section == Section::Satellites,
                        None,
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::Satellites;
                    }

                    if theme::sidebar_item(
                        ui,
                        "SSTV Pictures",
                        self.section == Section::Sstv,
                        None,
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::Sstv;
                    }

                    ui.add_space(10.0);
                    ui.label(RichText::new("  FIRMWARE & BENCH").small().color(p.sub));
                    ui.add_space(2.0);

                    let mig_pending = self
                        .connected
                        .as_ref()
                        .and_then(|c| c.layouts)
                        .is_some_and(|l| l.pending());
                    if theme::sidebar_item(
                        ui,
                        "Firmware Studio",
                        self.section == Section::Firmware,
                        mig_pending.then_some(("MIGRATE", p.amber, p.bg)),
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::Firmware;
                    }

                    if theme::sidebar_item(
                        ui,
                        "Hardware Simulator",
                        self.section == Section::Simulator,
                        None,
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::Simulator;
                    }

                    ui.add_space(10.0);
                    ui.label(RichText::new("  TOOLS & MORE").small().color(p.sub));
                    ui.add_space(2.0);

                    if theme::sidebar_item(
                        ui,
                        "Event Log",
                        self.section == Section::ActivityLog,
                        None,
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::ActivityLog;
                    }

                    if theme::sidebar_item(
                        ui,
                        "Terminal",
                        self.section == Section::Terminal,
                        None,
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::Terminal;
                    }

                    let bridges_badge = format!("{}", self.bridges_ui.running());
                    if theme::sidebar_item(
                        ui,
                        "Bridges",
                        self.section == Section::Bridges,
                        (self.bridges_ui.running() > 0).then_some((bridges_badge.as_str(), p.green, p.bg)),
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::Bridges;
                    }

                    let lint_badge_str = format!("{total_issues}");
                    let lint_badge = (total_issues > 0).then_some((
                        lint_badge_str.as_str(),
                        if err_count > 0 { p.red } else { p.amber },
                        p.bg,
                    ));
                    if theme::sidebar_item(
                        ui,
                        "Codeplug Linter",
                        self.section == Section::Linter,
                        lint_badge,
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::Linter;
                    }

                    if theme::sidebar_item(
                        ui,
                        "Codeplugs & Packs",
                        self.section == Section::Codeplugs,
                        None,
                        p,
                    )
                    .clicked()
                    {
                        self.section = Section::Codeplugs;
                    }

                    if theme::sidebar_item(ui, "About", self.section == Section::About, None, p).clicked() {
                        self.section = Section::About;
                    }
                });
            });
    }

    /// Slim sticky top Connection Bar matching Ferrite Console's `ConnectionBar.svelte`.
    fn render_connection_bar(&mut self, ctx: &egui::Context, p: Palette) {
        let is_busy = self.busy.is_some();

        let bar_frame = Frame::new()
            .fill(p.bg)
            .stroke(Stroke::new(1.0_f32, p.line))
            .inner_margin(Margin::symmetric(20, 10));

        egui::TopBottomPanel::top("connection_bar")
            .frame(bar_frame)
            .show(ctx, |ui| {
                // Buttons are laid out first (right to left) so they always keep their room; the status text then
                // gets what is left and is cut with "…" instead of running under them.
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button(self.theme_mode.icon_label())
                            .on_hover_text("Switch between Ferrite Dark and Daylight Light themes")
                            .clicked()
                        {
                            self.theme_mode = self.theme_mode.toggle();
                            theme::apply_theme(ctx, self.theme_mode);
                        }

                        let can_save = !self.editor.table.channels.is_empty()
                            || !self.editor.presets.is_empty()
                            || self.editor.settings.is_some();
                        let mut do_open = false;
                        let mut do_save = false;
                        ui.menu_button("File ▾", |ui| {
                            if ui.button("Open .ferrite codeplug…").clicked() {
                                do_open = true;
                                ui.close_menu();
                            }
                            if ui
                                .add_enabled(can_save, egui::Button::new("Save .ferrite codeplug (8 parts)…"))
                                .clicked()
                            {
                                do_save = true;
                                ui.close_menu();
                            }
                        });
                        if do_open {
                            file_io::pick_codeplug_file(false, self.file_tx.clone(), ctx.clone());
                        }
                        if do_save {
                            self.save_ferrite_archive(ctx);
                        }

                        ui.separator();

                        if self.connected.is_none() {
                            if ui
                                .add_enabled(!is_busy, egui::Button::new("Simulator"))
                                .on_hover_text("Connect Studio directly to the in-process RT-950 Pro Hardware Simulator")
                                .clicked()
                            {
                                self.worker.send(WorkerCmd::ConnectSim(self.simulator_ui.shared_sim()));
                            }

                            if ui.add_enabled(!is_busy, egui::Button::new("Demo radio")).clicked() {
                                self.worker.send(WorkerCmd::ConnectDemo);
                            }

                            #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
                            if ui
                                .add_enabled(!is_busy, egui::Button::new("Bluetooth"))
                                .clicked()
                            {
                                self.ble_picker_open = true;
                                self.worker.send(WorkerCmd::ScanBle);
                            }

                            #[cfg(target_arch = "wasm32")]
                            {
                                let ble_ok = rustplug_link_io::web_ble::is_supported();
                                if ui
                                    .add_enabled(!is_busy && ble_ok, egui::Button::new("Bluetooth"))
                                    .on_disabled_hover_text("Requires Chrome or Edge over HTTPS or localhost")
                                    .clicked()
                                {
                                    self.trigger_web_ble(ctx);
                                }
                                let serial_ok = rustplug_link_io::web_serial::is_supported();
                                if ui
                                    .add_enabled(
                                        !is_busy && serial_ok,
                                        theme::primary_button("Connect with cable", p),
                                    )
                                    .on_disabled_hover_text("Requires Chrome or Edge on desktop")
                                    .clicked()
                                {
                                    self.trigger_web_serial(ctx);
                                }
                            }

                            #[cfg(not(target_arch = "wasm32"))]
                            if ui
                                .add_enabled(!is_busy, theme::primary_button("Connect with cable", p))
                                .clicked()
                            {
                                self.port_picker_open = true;
                                self.worker.send(WorkerCmd::RefreshPorts);
                            }
                        } else {
                            if ui.add_enabled(!is_busy, egui::Button::new("Disconnect")).clicked() {
                                self.worker.send(WorkerCmd::Disconnect);
                            }

                            if self.last_backup.is_some()
                                && ui
                                    .add_enabled(!is_busy, egui::Button::new("Rollback"))
                                    .on_hover_text("Load the pre-write radio backup back into the table")
                                    .clicked()
                            {
                                if let Some(bk) = self.last_backup.clone() {
                                    self.editor.push_undo();
                                    self.editor.table = bk;
                                    self.recompute_lint();
                                    self.notice_line = Some(
                                        "Loaded pre-write backup into table. Click Write to restore radio.".into(),
                                    );
                                }
                            }

                            let pending_ch = self.editor.pending_channel_count();
                            let write_lbl = if pending_ch > 0 {
                                format!("Write ({pending_ch})…")
                            } else {
                                "Write…".into()
                            };
                            if ui
                                .add_enabled(
                                    !is_busy && pending_ch > 0,
                                    theme::primary_button(write_lbl, p),
                                )
                                .clicked()
                            {
                                self.write_review =
                                    Some(AsyncLink::dry_run(&self.editor.base, &self.editor.table));
                            }

                            if ui.add_enabled(!is_busy, egui::Button::new("Read")).clicked() {
                                self.notice_line = None;
                                self.worker.send(WorkerCmd::ReadAll);
                            }
                        }

                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let dot_color = if self.busy.is_some() {
                                p.amber
                            } else if self.connected.is_some() {
                                p.green
                            } else {
                                p.dim
                            };
                            theme::status_dot(ui, dot_color);
                            let mut text = self.status_line.clone();
                            if let Some(info) = &self.connected {
                                let who = if info.callsign.is_empty() { "no callsign" } else { &info.callsign };
                                text.push_str(&format!(
                                    "  ·  {who} · {} · {} · {} ch · {} zones",
                                    info.firmware, info.build, info.channels, info.zones
                                ));
                            }
                            ui.add(egui::Label::new(RichText::new(&text).strong()).truncate())
                                .on_hover_text(&text);
                        });
                    });
                });

                // TX-52 (Ferrite 0.9.10): the radio's own PTT is off while Console is on the cable. Its own line, so
                // the bar's buttons never get pushed over.
                if let Some(info) = self.connected.as_ref() {
                    if info.kind == TransportKind::Cable && cable_blocks_ptt(&info.firmware) {
                        ui.label(
                            RichText::new(
                                "⚠ The radio's PTT is off while it is connected over the cable (Ferrite 0.9.10+). It \
                                 works again about 10 s after you disconnect; Bluetooth doesn't block it.",
                            )
                            .small()
                            .color(p.amber),
                        );
                    }
                }

                // Pending Layout 2 -> 3 Migration Banner (`Finish the update…`)
                if self
                    .connected
                    .as_ref()
                    .and_then(|c| c.layouts)
                    .is_some_and(|l| l.pending())
                {
                    ui.add_space(6.0);
                    Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0_f32, p.amber))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(
                                    p.amber,
                                    "SPI Flash Layout 2 → Layout 3 migration is needed to finish updating this radio.",
                                );
                                if ui
                                    .add_enabled(!is_busy, theme::primary_button("Finish the update…", p))
                                    .clicked()
                                {
                                    self.section = Section::Firmware;
                                    self.firmware_ui.sub = FirmwareSubTab::Update;
                                    self.worker.send(WorkerCmd::RunLayoutMigration);
                                }
                            });
                        });
                }

                // Transfer progress strip
                if let Some(prog) = &self.busy {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(&prog.stage).color(p.sub));
                        if prog.total > 0 {
                            let frac = (prog.done as f32 / prog.total as f32).clamp(0.0, 1.0);
                            ui.add(egui::ProgressBar::new(frac).desired_width(220.0).show_percentage());
                        }
                    });
                }

                // Error banner
                let mut dismiss_err = false;
                if let Some(err) = &self.error_line {
                    ui.add_space(6.0);
                    Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0_f32, p.red))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(p.red, err);
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("✕").clicked() {
                                        dismiss_err = true;
                                    }
                                });
                            });
                        });
                }
                if dismiss_err {
                    self.error_line = None;
                }

                // Success / notice banner
                let mut dismiss_note = false;
                if let Some(note) = &self.notice_line {
                    ui.add_space(6.0);
                    Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0_f32, p.green))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(p.green, note);
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("✕").clicked() {
                                        dismiss_note = true;
                                    }
                                });
                            });
                        });
                }
                if dismiss_note {
                    self.notice_line = None;
                }
            });

        // Section-specific sub-tab strips
        match self.section {
            Section::ChannelsAndZones => {
                let tab_frame = Frame::new()
                    .fill(p.bg)
                    .stroke(Stroke::new(1.0_f32, p.line))
                    .inner_margin(Margin::symmetric(20, 0));
                egui::TopBottomPanel::top("channels_sub_tabs")
                    .frame(tab_frame)
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            let ch_lbl = format!("Channels ({})", self.editor.table.channels.len());
                            if theme::sub_tab_button(ui, &ch_lbl, self.ch_sub == ChannelsSubTab::Channels, p) {
                                self.ch_sub = ChannelsSubTab::Channels;
                            }
                            let z_lbl = format!("Zones ({})", self.editor.table.zones.len());
                            if theme::sub_tab_button(ui, &z_lbl, self.ch_sub == ChannelsSubTab::Zones, p) {
                                self.ch_sub = ChannelsSubTab::Zones;
                            }
                            let pr_lbl = format!("Range Presets ({})", self.editor.presets.len());
                            if theme::sub_tab_button(ui, &pr_lbl, self.ch_sub == ChannelsSubTab::Presets, p) {
                                self.ch_sub = ChannelsSubTab::Presets;
                            }
                            if theme::sub_tab_button(
                                ui,
                                "Add from Library",
                                self.ch_sub == ChannelsSubTab::Library,
                                p,
                            ) {
                                self.ch_sub = ChannelsSubTab::Library;
                            }
                        });
                    });
            }
            Section::RadioSettings => {
                let tab_frame = Frame::new()
                    .fill(p.bg)
                    .stroke(Stroke::new(1.0_f32, p.line))
                    .inner_margin(Margin::symmetric(20, 0));
                egui::TopBottomPanel::top("settings_sub_tabs")
                    .frame(tab_frame)
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            if theme::sub_tab_button(
                                ui,
                                "Radio Settings (incl. ACARS & Crossband)",
                                self.set_sub == SettingsSubTab::RadioSettings,
                                p,
                            ) {
                                self.set_sub = SettingsSubTab::RadioSettings;
                            }
                            let dtmf_set = self
                                .dtmf_ui
                                .list
                                .iter()
                                .filter(|m| !m.symbols.is_empty())
                                .count();
                            let d_lbl = format!("DTMF Memories ({dtmf_set}/16)");
                            if theme::sub_tab_button(ui, &d_lbl, self.set_sub == SettingsSubTab::DtmfMemories, p) {
                                self.set_sub = SettingsSubTab::DtmfMemories;
                            }
                        });
                    });
            }
            Section::Aprs => self.aprs_ui.render_sub_tabs(ctx, p),
            Section::Decoders => self.decoders_ui.render_sub_tabs(ctx, &self.activity_ui.records, p),
            Section::Firmware => self.firmware_ui.render_sub_tabs(ctx, p),
            _ => {}
        }
    }

    fn render_welcome_modal(&mut self, ctx: &egui::Context, p: Palette) {
        if !self.welcome_open || self.connected.is_some() {
            return;
        }
        let is_busy = self.busy.is_some();

        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("welcome_scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(185));
            });

        egui::Window::new("welcome_connect_card")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .min_width(460.0)
            .max_width(460.0)
            .order(egui::Order::Foreground)
            .frame(theme::card_frame(p).inner_margin(Margin::same(26)))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    theme::wordmark(ui, p, 34.0);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Pure-Rust Console & Firmware Studio for Ferrite RT-950 Pro radios")
                            .color(p.sub),
                    );
                    ui.add_space(14.0);
                    ui.heading("Connect your radio");
                });
                ui.add_space(10.0);

                // 1. Cable option card (primary)
                if way_card(
                    ui,
                    "USB Programming Cable",
                    "Fast 115200 / 230400 baud link: 4,000 channels, 12 kHz Receive Audio, SSTV upload & Firmware flashing.",
                    true,
                    !is_busy,
                    p,
                ) {
                    self.welcome_open = false;
                    #[cfg(target_arch = "wasm32")]
                    self.trigger_web_serial(ctx);
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        self.port_picker_open = true;
                        self.worker.send(WorkerCmd::RefreshPorts);
                    }
                }
                ui.add_space(8.0);

                // 2. Bluetooth option card
                #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
                {
                    if way_card(
                        ui,
                        "Bluetooth (BT513)",
                        "Wireless BLE GATT (0xFFE0 / 0xFFE1): channels, Live View delta stream, APRS, Satellites & Event Log.",
                        false,
                        !is_busy,
                        p,
                    ) {
                        self.welcome_open = false;
                        self.ble_picker_open = true;
                        self.worker.send(WorkerCmd::ScanBle);
                    }
                    ui.add_space(8.0);
                }

                // 3. Hardware Simulator option card (`SimCore`)
                if way_card(
                    ui,
                    "Live RT-950 Pro Firmware Simulator",
                    "Boot the actual RT-950 Pro firmware in-process (240×320 LCD + FakeRadio) and connect Studio to it!",
                    false,
                    !is_busy,
                    p,
                ) {
                    self.welcome_open = false;
                    self.worker
                        .send(WorkerCmd::ConnectSim(self.simulator_ui.shared_sim()));
                }
                ui.add_space(8.0);

                // 4. Demo Radio option card
                if way_card(
                    ui,
                    "Demo radio",
                    "Quick sample codeplug on an in-memory DemoRadio.",
                    false,
                    !is_busy,
                    p,
                ) {
                    self.welcome_open = false;
                    self.worker.send(WorkerCmd::ConnectDemo);
                }

                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Look around / Build firmware offline").color(p.sub))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE),
                        )
                        .clicked()
                    {
                        self.welcome_open = false;
                    }
                });
            });
    }

    fn render_modals(&mut self, ctx: &egui::Context, p: Palette) {
        // Channel Library Modal (opened from Channels / Zones / Live View)
        if self.library_modal_open {
            let act = self
                .library_ui
                .render_modal(ctx, &mut self.editor, self.connected.is_some(), p);
            self.handle_library_actions(ctx, act);
        }

        // Native serial port picker
        #[cfg(not(target_arch = "wasm32"))]
        if self.port_picker_open {
            let mut open = true;
            let mut chosen: Option<String> = None;
            egui::Window::new("Select Programming Cable Port")
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_width(440.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Choose the USB-serial port connected to your RT-950 Pro:");
                        if ui.button("Refresh").clicked() {
                            self.worker.send(WorkerCmd::RefreshPorts);
                        }
                    });
                    ui.separator();
                    if self.ports.is_empty() {
                        ui.label("No serial ports found. Plug in the programming cable and click Refresh.");
                    } else {
                        for port in &self.ports {
                            ui.horizontal(|ui| {
                                let label = if port.detail.is_empty() {
                                    port.name.clone()
                                } else {
                                    format!("{}  ({})", port.name, port.detail)
                                };
                                if ui.button(label).clicked() {
                                    chosen = Some(port.name.clone());
                                }
                                if port.is_cable_chip {
                                    ui.colored_label(p.green, "Cable chip");
                                }
                            });
                        }
                    }
                });
            if !open {
                self.port_picker_open = false;
            }
            if let Some(port_name) = chosen {
                self.port_picker_open = false;
                self.firmware_ui.selected_port = port_name.clone();
                self.worker.send(WorkerCmd::ConnectNativeSerial(port_name));
            }
        }

        // Native Bluetooth BLE radio picker
        #[cfg(all(not(target_arch = "wasm32"), feature = "native-ble"))]
        if self.ble_picker_open {
            let mut open = true;
            let mut chosen_id: Option<String> = None;
            egui::Window::new("Select Bluetooth RT-950 Pro (BT513)")
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_width(440.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Ensure Bluetooth is enabled on your radio (MENU 0 6 / F6):");
                        if ui.button("Scan Again").clicked() {
                            self.worker.send(WorkerCmd::ScanBle);
                        }
                    });
                    ui.separator();
                    if self.ble_devices.is_empty() {
                        ui.label("No advertising BLE radios found yet.");
                    } else {
                        for dev in &self.ble_devices {
                            ui.horizontal(|ui| {
                                let rssi_txt = dev
                                    .rssi
                                    .map(|r| format!(" ({r} dBm)"))
                                    .unwrap_or_default();
                                if ui.button(format!("{}{rssi_txt}", dev.name)).clicked() {
                                    chosen_id = Some(dev.id.clone());
                                }
                            });
                        }
                    }
                });
            if !open {
                self.ble_picker_open = false;
            }
            if let Some(id) = chosen_id {
                self.ble_picker_open = false;
                self.worker.send(WorkerCmd::ConnectNativeBle(id));
            }
        }

        // Bluetooth PIN modal
        if let Some((label, fw)) = self.pin_modal.clone() {
            let mut submit = false;
            let mut cancel = false;
            egui::Window::new("Radio PIN Required")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!("{label} (Ferrite {fw}) requires your Bluetooth PIN:"));
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.pin_input)
                            .password(true)
                            .hint_text("PIN digits"),
                    );
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit = true;
                    }
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button("Unlock", p)).clicked() {
                            submit = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                });
            if submit && !self.pin_input.is_empty() {
                let pin = std::mem::take(&mut self.pin_input);
                self.worker.send(WorkerCmd::SubmitPin(pin));
            } else if cancel {
                self.pin_modal = None;
                self.worker.send(WorkerCmd::CancelPin);
            }
        }

        // Move selected channels modal
        if let Some(mut val) = self.move_modal_input.clone() {
            let mut close = false;
            let mut apply_start: Option<u16> = None;
            egui::Window::new("Move Selected Channels")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Move {} checked channel(s) to contiguous slots starting at:",
                        self.channels_ui.checked.len()
                    ));
                    let resp = ui.text_edit_singleline(&mut val);
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button("Move", p)).clicked() || enter {
                            if let Ok(n) = val.trim().parse::<u16>() {
                                apply_start = Some(n);
                                close = true;
                            } else {
                                self.error_line = Some("Enter a channel number between 1 and 4000.".into());
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            if close {
                self.move_modal_input = None;
            } else {
                self.move_modal_input = Some(val);
            }
            if let Some(start) = apply_start {
                match self.editor.move_selected_to(&self.channels_ui.checked, start) {
                    Ok(moved) => {
                        self.channels_ui.checked.clear();
                        self.recompute_lint();
                        self.notice_line = Some(format!("Moved {moved} channel(s) starting at #{start}."));
                    }
                    Err(e) => self.error_line = Some(e),
                }
            }
        }

        // Renumber all channels modal
        if let Some(mut val) = self.renumber_modal_input.clone() {
            let mut close = false;
            let mut apply_start: Option<u16> = None;
            egui::Window::new("Renumber All Channels")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Pack all {} channels into continuous numbers starting at:",
                        self.editor.table.channels.len()
                    ));
                    let resp = ui.text_edit_singleline(&mut val);
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button("Renumber", p)).clicked() || enter {
                            if let Ok(n) = val.trim().parse::<u16>() {
                                apply_start = Some(n);
                                close = true;
                            } else {
                                self.error_line = Some("Enter a starting channel number (1–4000).".into());
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            if close {
                self.renumber_modal_input = None;
            } else {
                self.renumber_modal_input = Some(val);
            }
            if let Some(start) = apply_start {
                match self.editor.renumber_all(start) {
                    Ok(moved) => {
                        self.recompute_lint();
                        self.notice_line = Some(format!("Renumbered {moved} channel(s) starting at #{start}."));
                    }
                    Err(e) => self.error_line = Some(e),
                }
            }
        }

        // CHIRP CSV Import mode chooser modal
        if let Some(mut modal) = self.chirp_modal.take() {
            let mut keep = true;
            let mut action: Option<&'static str> = None;
            egui::Window::new(format!("Import CHIRP CSV — {}", modal.file_name))
                .collapsible(false)
                .resizable(false)
                .default_width(440.0)
                .show(ctx, |ui| {
                    ui.label("How should these channels be imported?");
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("New zone name:");
                        ui.text_edit_singleline(&mut modal.zone_name);
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button("Insert into New Zone", p)).clicked() {
                            action = Some("zone");
                            keep = false;
                        }
                        if ui.button("Merge by Number").clicked() {
                            action = Some("merge");
                            keep = false;
                        }
                        if ui.add(theme::danger_button("Replace All", p)).clicked() {
                            action = Some("replace");
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
            if let Some(mode) = action {
                let res = match mode {
                    "zone" => self.editor.import_chirp_new_zone(&modal.csv, &modal.zone_name),
                    "merge" => self.editor.import_chirp_merge(&modal.csv),
                    _ => self.editor.import_chirp_replace(&modal.csv),
                };
                match res {
                    Ok(sum) => {
                        self.recompute_lint();
                        let extra = if sum.notes.is_empty() {
                            String::new()
                        } else {
                            format!(" ({} note(s): {})", sum.notes.len(), sum.notes[0])
                        };
                        self.notice_line = Some(format!(
                            "Imported {} channel(s) ({} skipped){extra}",
                            sum.added_or_updated, sum.skipped
                        ));
                    }
                    Err(e) => self.error_line = Some(format!("CHIRP import failed: {e}")),
                }
            } else if keep {
                self.chirp_modal = Some(modal);
            }
        }

        // Safe Channel Write Dry-Run Review Modal
        if let Some(plan) = self.write_review.clone() {
            let mut close = false;
            let mut confirm = false;
            egui::Window::new("Review Channel & Zone Write")
                .collapsible(false)
                .resizable(true)
                .default_width(540.0)
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(
                            "Dry-run checked against Ferrite's real radio validator. \
                             Writing takes a fresh in-memory backup first and verifies readback after END.",
                        )
                        .color(p.sub),
                    );
                    ui.separator();
                    if !plan.problems.is_empty() {
                        ui.colored_label(
                            p.red,
                            format!("Refused: {} problem(s) must be fixed first:", plan.problems.len()),
                        );
                        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                            for prob in &plan.problems {
                                ui.label(format!("• {} #{}: {}", prob.what, prob.number, prob.error));
                            }
                        });
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "{} change(s) across {} write op(s) ready:",
                                plan.changes.len(),
                                plan.ops.len() + plan.positions.len()
                            ))
                            .strong(),
                        );
                        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                            for ch in &plan.changes {
                                ui.label(format!("• [{}] {} #{} ({})", ch.kind, ch.what, ch.number, ch.name));
                                for f in &ch.fields {
                                    ui.label(
                                        RichText::new(format!("    {}: {} → {}", f.field, f.from, f.to))
                                            .small()
                                            .color(p.sub),
                                    );
                                }
                            }
                        });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                plan.problems.is_empty(),
                                theme::primary_button("Confirm Safe Write", p),
                            )
                            .clicked()
                        {
                            confirm = true;
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            if close {
                self.write_review = None;
            }
            if confirm {
                self.worker.send(WorkerCmd::WriteSet(self.editor.table.clone()));
            }
        }

        // Safe Presets Write Review Modal
        if let Some(plan) = self.preset_write_review.clone() {
            let mut close = false;
            let mut confirm = false;
            egui::Window::new("Review Range Presets Write")
                .collapsible(false)
                .resizable(true)
                .default_width(480.0)
                .show(ctx, |ui| {
                    if !plan.problems.is_empty() {
                        ui.colored_label(p.red, "Refused by validator:");
                        for prob in &plan.problems {
                            ui.label(format!("• Preset #{}: {}", prob.number, prob.error));
                        }
                    } else {
                        ui.label(format!("{} preset change(s) ready:", plan.changes.len()));
                        for c in &plan.changes {
                            ui.label(format!("• [{}] Preset #{} ({})", c.kind, c.number, c.name));
                        }
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                plan.problems.is_empty(),
                                theme::primary_button("Confirm Write Presets", p),
                            )
                            .clicked()
                        {
                            confirm = true;
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            if close {
                self.preset_write_review = None;
            }
            if confirm {
                self.worker.send(WorkerCmd::WritePresets(self.editor.presets.clone()));
            }
        }

        // Safe Settings Write Review Modal
        if let Some(plan) = self.settings_write_review.clone() {
            let mut close = false;
            let mut confirm = false;
            egui::Window::new("Review Radio Settings Write")
                .collapsible(false)
                .resizable(true)
                .default_width(500.0)
                .show(ctx, |ui| {
                    if !plan.problems.is_empty() {
                        ui.colored_label(p.red, "Refused by validator:");
                        for prob in &plan.problems {
                            ui.label(format!("• {}", prob.error));
                        }
                    } else {
                        ui.label(format!(
                            "{} setting change(s) ready (3-way merged on write):",
                            plan.changes.len()
                        ));
                        egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                            for c in &plan.changes {
                                ui.label(format!("• {} {}: {} → {}", c.path, c.name, c.from, c.to));
                            }
                        });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                plan.problems.is_empty(),
                                theme::primary_button("Confirm Write Settings", p),
                            )
                            .clicked()
                        {
                            confirm = true;
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            if close {
                self.settings_write_review = None;
            }
            if confirm {
                if let (Some((base_rec, base_ex)), Some((want_rec, want_ex))) =
                    (self.editor.base_settings.clone(), self.editor.settings.clone())
                {
                    self.worker.send(WorkerCmd::WriteSettings {
                        base_rec,
                        base_ex,
                        want_rec,
                        want_ex,
                    });
                }
            }
        }
    }

    fn render_about(&mut self, ctx: &egui::Context, p: Palette) {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(20)))
            .show(ctx, |ui| {
                theme::card_frame(p).show(ui, |ui| {
                    theme::wordmark(ui, p, 36.0);
                    ui.add_space(10.0);
                    ui.label(
                        "RustPlug is an independent, 100% pure-Rust Console, Firmware Builder/Packager, and \
                         Hardware Simulator for the Radtel RT-950 Pro running open-source Ferrite firmware.",
                    );
                    ui.add_space(12.0);
                    egui::Grid::new("about_dl").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
                        ui.label(RichText::new("Studio Version").color(p.sub));
                        ui.label("0.2.0 (100% Rust — Native Windows/Linux/macOS + WebAssembly)");
                        ui.end_row();

                        if let Some(conn) = &self.connected {
                            ui.label(RichText::new("Connected Radio").color(p.sub));
                            ui.label(format!("{} · Ferrite {} ({})", conn.label, conn.firmware, conn.build));
                            ui.end_row();

                            if let Some(uid) = &conn.uid_text {
                                ui.label(RichText::new("Radio ID (20-char Base32)").color(p.sub));
                                ui.monospace(uid);
                                ui.end_row();
                            }

                            if let Some(lay) = conn.layouts {
                                ui.label(RichText::new("SPI Storage Layout").color(p.sub));
                                ui.label(format!("Chip v{} / Firmware expects v{}", lay.chip, lay.firmware));
                                ui.end_row();
                            }
                        }

                        ui.label(RichText::new("Protocol").color(p.sub));
                        ui.label(
                            "Ferrite Link Protocol v1 (Channels, Zones, Presets, Settings, ACARS, DTMF, Live View, 12 kHz Audio, APRS, Pager, Satellites, SSTV, Event Log, Terminal & Bootloader)",
                        );
                        ui.end_row();

                        ui.label(RichText::new("Firmware Pipeline").color(p.sub));
                        ui.label(
                            "ARM Cortex-M4F (thumbv7em-none-eabihf) builder, pure-Rust ELF→.bin→.btf→.ffw packager, 5 SPI flash parts generator, Si4732 SSB bundler, and in-process SimCore",
                        );
                        ui.end_row();

                        ui.label(RichText::new("Safety Guarantees").color(p.sub));
                        ui.label(
                            "Never keys remote PTT; never touches Calibration (0x00F000) or Stock Update Area (0x300000+); backup-first + dry-run + readback-verified writes",
                        );
                        ui.end_row();

                        ui.label(RichText::new("Licence").color(p.sub));
                        ui.label("PolyForm Noncommercial 1.0.0 · Built on FerriteFW crates (copyright 2026 Alex Harvey)");
                        ui.end_row();
                    });
                });
            });
    }
}

fn way_card(
    ui: &mut egui::Ui,
    title: &str,
    desc: &str,
    primary: bool,
    enabled: bool,
    p: Palette,
) -> bool {
    let border = if primary && enabled { p.blue } else { p.line };
    let fill = if primary && enabled { p.focus } else { p.raised };
    let resp = ui.add_enabled_ui(enabled, |ui| {
        Frame::new()
            .fill(fill)
            .stroke(Stroke::new(if primary { 1.5_f32 } else { 1.0_f32 }, border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(title).strong().size(15.0).color(if primary { p.blue } else { p.text }));
                ui.add_space(2.0);
                ui.label(RichText::new(desc).small().color(p.sub));
            })
            .response
            .interact(egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
    });
    resp.inner.clicked()
}

impl eframe::App for RustPlugApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if let Ok(t) = serde_json::to_string(&self.theme_mode) {
            storage.set_string(THEME_STORAGE_KEY, t);
        }
        if let Ok(json) = serde_json::to_string(&self.editor.to_draft()) {
            storage.set_string(DRAFT_STORAGE_KEY, json);
        }
        storage.set_string(SIM_CALL_STORAGE_KEY, self.simulator_ui.callsign.clone());
        if let Ok(packs_json) = serde_json::to_string(&self.codeplug_ui.packs) {
            storage.set_string(PACKS_STORAGE_KEY, packs_json);
        }
        if self.aprs_ui.history.dirty {
            self.aprs_ui.history.prune(rustplug_link_io::time::unix_ms());
            if let Ok(json) = serde_json::to_string(&self.aprs_ui.history) {
                storage.set_string(HISTORY_STORAGE_KEY, json);
                self.aprs_ui.history.dirty = false;
            }
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let p = Palette::of(self.theme_mode);
        self.poll_events(ctx);
        self.handle_shortcuts(ctx);
        self.render_sidebar(ctx, p);
        self.render_connection_bar(ctx, p);

        // Toggle Live View polling automatically when entering/leaving `Section::LiveView`:
        if self.section != self.prev_section {
            let now_live = self.section == Section::LiveView;
            let was_live = self.prev_section == Section::LiveView;
            if now_live != was_live && self.connected.is_some() {
                self.worker.send(WorkerCmd::SetLivePolling {
                    active: now_live,
                    with_items: self.live_ui.with_items,
                });
            }
            let now_fall = self.section == Section::Waterfall;
            if now_fall != (self.prev_section == Section::Waterfall) && self.connected.is_some() {
                self.worker.send(WorkerCmd::SetScopePolling(now_fall));
            }
            if self.section == Section::Sstv && self.sstv_ui.slots.is_empty() && self.connected.is_some() {
                self.worker.send(WorkerCmd::ReadSstv);
            }
            self.prev_section = self.section;
        }

        let connected = self.connected.is_some();
        let busy = self.busy.is_some();

        match self.section {
            Section::ChannelsAndZones => match self.ch_sub {
                ChannelsSubTab::Channels => {
                    let act = self.channels_ui.render(ctx, &mut self.editor, &self.issues, p);
                    if act.dirty {
                        self.recompute_lint();
                    }
                    if act.open_library {
                        self.library_modal_open = true;
                    }
                    if let Some(s) = act.status {
                        self.notice_line = Some(s);
                    }
                    if let Some(e) = act.error {
                        self.error_line = Some(e);
                    }
                    if act.open_move_modal {
                        self.move_modal_input = Some("1".into());
                    }
                    if act.open_renumber_modal {
                        self.renumber_modal_input = Some("1".into());
                    }
                    if act.open_chirp_import {
                        file_io::pick_chirp_csv(self.file_tx.clone(), ctx.clone());
                    }
                    if act.export_chirp {
                        let exp = self.editor.export_chirp();
                        file_io::save_text_file(
                            "rustplug-channels.csv".into(),
                            "CHIRP CSV",
                            "csv",
                            exp.text,
                            self.file_tx.clone(),
                            ctx.clone(),
                        );
                    }
                }
                ChannelsSubTab::Zones => {
                    let act = self.zones_ui.render(ctx, &mut self.editor, p);
                    if act.dirty {
                        self.recompute_lint();
                    }
                    if let Some(zname) = act.open_library {
                        if !zname.is_empty() {
                            self.library_ui.zone_name = zname.clone();
                            self.library_ui.near_zone_override = zname;
                        }
                        self.library_modal_open = true;
                    }
                    if let Some(e) = act.error {
                        self.error_line = Some(e);
                    }
                    if let Some(ch) = act.inspect_channel {
                        self.channels_ui.select_channel(ch);
                        self.channels_ui.filter.zone = ZoneFilter::All;
                        self.ch_sub = ChannelsSubTab::Channels;
                    }
                    if let Some(z) = act.filter_zone_in_channels {
                        self.channels_ui.filter.zone = ZoneFilter::Index(z);
                        self.ch_sub = ChannelsSubTab::Channels;
                    }
                }
                ChannelsSubTab::Presets => {
                    let act = self.presets_ui.render(ctx, &mut self.editor, connected, busy, p);
                    if act.dirty {
                        self.recompute_lint();
                    }
                    if let Some(e) = act.error {
                        self.error_line = Some(e);
                    }
                    if act.request_write_presets {
                        self.preset_write_review =
                            Some(presets::plan(&self.editor.base_presets, &self.editor.presets));
                    }
                }
                ChannelsSubTab::Library => {
                    let act = self.library_ui.render_tab(ctx, &mut self.editor, connected, p);
                    self.handle_library_actions(ctx, act);
                }
            },

            Section::LiveView => {
                let act = self.live_ui.render(ctx, self.connected.as_ref(), busy, p);
                for (name, action) in act.press_keys {
                    self.worker.send(WorkerCmd::PressKey { name, action });
                }
                if act.knob_delta != 0 {
                    self.worker.send(WorkerCmd::TurnKnob(act.knob_delta));
                }
                if let Some(tune_req) = act.tune {
                    self.dispatch_tune(tune_req);
                }
                if act.open_library {
                    self.library_modal_open = true;
                }
                if act.refresh_once {
                    self.worker.send(WorkerCmd::RefreshLiveOnce {
                        with_items: self.live_ui.with_items,
                    });
                }
                if let Some(rate) = act.set_baud {
                    self.worker.send(WorkerCmd::SetCableBaud(rate));
                }
                if let Some(on) = act.set_audio {
                    self.worker.send(WorkerCmd::SetAudio(on));
                }
                if let Some((fname, wav)) = act.save_wav {
                    file_io::save_bytes_file(fname, "12 kHz PCM WAV Audio", "wav", wav, self.file_tx.clone(), ctx.clone());
                }
                if let Some((fname, png)) = act.save_png {
                    file_io::save_bytes_file(fname, "PNG Screenshot", "png", png, self.file_tx.clone(), ctx.clone());
                }
                if let Some(e) = act.error {
                    self.error_line = Some(e);
                }
                if let Some(n) = act.notice {
                    self.notice_line = Some(n);
                }
            }

            Section::RadioSettings => match self.set_sub {
                SettingsSubTab::RadioSettings => {
                    let act = self.settings_ui.render(ctx, &mut self.editor, connected, busy, p);
                    if let Some(e) = act.error {
                        self.error_line = Some(e);
                    }
                    if act.request_write_settings {
                        if let (Some((br, be)), Some((wr, we))) =
                            (&self.editor.base_settings, &self.editor.settings)
                        {
                            self.settings_write_review = Some(settings::plan(br, be, wr, we));
                        }
                    }
                }
                SettingsSubTab::DtmfMemories => {
                    let act = self.dtmf_ui.render(ctx, connected, busy, p);
                    if act.read {
                        self.worker.send(WorkerCmd::ReadDtmf);
                    }
                    if let Some(list) = act.write {
                        self.worker.send(WorkerCmd::WriteDtmf(list));
                    }
                    if let Some(e) = act.error {
                        self.error_line = Some(e);
                    }
                }
            },

            Section::Aprs => {
                let s_rec: Vec<u8> = self
                    .editor
                    .settings
                    .as_ref()
                    .map(|(r, _)| r.clone())
                    .unwrap_or_default();
                let act = self.aprs_ui.render(ctx, &s_rec, connected, busy, p);
                if act.refresh_aprs {
                    self.worker.send(WorkerCmd::ReadAprsAll);
                }
                if let Some((to, text)) = act.send_msg {
                    self.worker.send(WorkerCmd::SendAprsMsg { to, text });
                }
                if let Some((inbound, peer, text)) = act.delete_msg {
                    self.worker.send(WorkerCmd::DeleteAprsMsg { inbound, peer, text });
                }
                if act.read_quick {
                    self.worker.send(WorkerCmd::ReadQuick);
                }
                if let Some(q) = act.write_quick {
                    self.worker.send(WorkerCmd::WriteQuick(q));
                }
                if act.read_waypoints {
                    self.worker.send(WorkerCmd::ReadWaypoints);
                }
                if let Some((old, want)) = act.write_waypoints {
                    self.worker.send(WorkerCmd::WriteWaypoints { old, want });
                }
                if act.import_waypoints_csv {
                    file_io::pick_text_file(
                        TextPickKind::WaypointsCsv,
                        "Import Waypoints CSV",
                        "Waypoints (.csv, .gpx)",
                        &["csv", "gpx"],
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                if let Some(gpx) = act.export_waypoints_gpx {
                    file_io::save_text_file(
                        "rt950pro-waypoints.gpx".into(),
                        "GPX 1.1",
                        "gpx",
                        gpx,
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                if let Some(csv) = act.export_waypoints_csv {
                    file_io::save_text_file(
                        "rt950pro-waypoints.csv".into(),
                        "Waypoints CSV",
                        "csv",
                        csv,
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                if let Some((save, del)) = act.write_contacts {
                    self.worker.send(WorkerCmd::WriteContacts { save, del });
                }
                if act.import_contacts_csv {
                    file_io::pick_text_file(
                        TextPickKind::ContactsCsv,
                        "Import APRS Contacts CSV",
                        "CSV (.csv)",
                        &["csv"],
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                if let Some(csv) = act.export_contacts_csv {
                    file_io::save_text_file(
                        "rt950pro-contacts.csv".into(),
                        "Contacts CSV",
                        "csv",
                        csv,
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                if let Some((settings_rec, base_rec, base_ex, want_rec, want_ex)) = act.write_aprs_settings {
                    self.worker.send(WorkerCmd::WriteAprsSettings {
                        settings_rec,
                        base_rec,
                        base_ex,
                        want_rec,
                        want_ex,
                    });
                }
                if let Some(n) = act.notice {
                    self.notice_line = Some(n);
                }
                if let Some(e) = act.error {
                    self.error_line = Some(e);
                }
            }

            Section::Decoders => {
                let act = self.decoders_ui.render(
                    ctx,
                    &self.activity_ui.records,
                    &mut self.editor,
                    connected,
                    busy,
                    p,
                );
                if act.refresh_log {
                    self.worker.send(WorkerCmd::ReadEventLog);
                }
                if act.read_pager_names {
                    self.worker.send(WorkerCmd::ReadPagerNames);
                }
                if let Some(want) = act.write_pager_names {
                    self.worker.send(WorkerCmd::WritePagerNames(want));
                }
                if let Some((fname, csv)) = act.export_csv {
                    file_io::save_text_file(fname, "CSV", "csv", csv, self.file_tx.clone(), ctx.clone());
                }
                if let Some(n) = act.notice {
                    self.notice_line = Some(n);
                }
                if let Some(e) = act.error {
                    self.error_line = Some(e);
                }
            }

            Section::Satellites => {
                let act = self.satellites_ui.render(ctx, connected, busy, p);
                if act.read {
                    self.worker.send(WorkerCmd::ReadSatellites);
                }
                if let Some((records, decl_tenths, file_built, now_unix)) = act.write {
                    self.worker.send(WorkerCmd::WriteSatellites {
                        records,
                        decl_tenths,
                        file_built,
                        now_unix,
                    });
                }
                if let Some(ts) = act.sync_clock {
                    self.worker.send(WorkerCmd::SyncClock { now_unix: ts, quiet: false });
                }
                if act.import_catalog_json {
                    file_io::pick_text_file(
                        TextPickKind::SatelliteCatalogJson,
                        "Open satellites-1 sats.json Catalog",
                        "Satellites JSON (.json)",
                        &["json"],
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                if let Some(n) = act.notice {
                    self.notice_line = Some(n);
                }
                if let Some(e) = act.error {
                    self.error_line = Some(e);
                }
            }

            Section::Sstv => {
                let act = self.sstv_ui.render(ctx, self.connected.as_ref(), busy, p);
                if act.read_slots {
                    self.worker.send(WorkerCmd::ReadSstv);
                }
                if act.pick_send_image {
                    file_io::pick_binary_file(
                        BinaryPickKind::SstvPicture,
                        "Select PNG or JPEG Image for SSTV Slot 0",
                        "Images (.png, .jpg, .jpeg)",
                        &["png", "jpg", "jpeg"],
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                if let Some((rgb565, file_name, now_unix)) = act.write_slot0 {
                    self.worker.send(WorkerCmd::WriteSstv {
                        slot: 0,
                        rgb565,
                        file_name,
                        now_unix,
                    });
                }
                if let Some((fname, png)) = act.save_png {
                    file_io::save_bytes_file(fname, "SSTV PNG", "png", png, self.file_tx.clone(), ctx.clone());
                }
                if let Some(e) = act.error {
                    self.error_line = Some(e);
                }
            }

            Section::Firmware => {
                let act = self.firmware_ui.render(
                    ctx,
                    self.connected.as_ref(),
                    #[cfg(not(target_arch = "wasm32"))]
                    &self.ports,
                    busy,
                    p,
                );
                #[cfg(not(target_arch = "wasm32"))]
                if act.refresh_ports {
                    self.worker.send(WorkerCmd::RefreshPorts);
                }
                if act.pick_ffw {
                    file_io::pick_binary_file(
                        BinaryPickKind::FirmwareFfwOrBtf,
                        "Select Ferrite .ffw Archive or .btf Image",
                        "Firmware (.ffw, .btf)",
                        &["ffw", "btf"],
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                if act.pick_ssb_stock_btf {
                    file_io::pick_binary_file(
                        BinaryPickKind::StockSsbBtf,
                        "Select Stock .BTF Containing Si4732 SSB Patch",
                        "Stock Firmware (.btf, .BTF, .bin)",
                        &["btf", "BTF", "bin"],
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                if act.pick_reader_btf {
                    file_io::pick_binary_file(
                        BinaryPickKind::ReaderBtf,
                        "Select Read-Only Backup Image (ferrite-reader.btf)",
                        "Reader Firmware (.btf)",
                        &["btf"],
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                if act.pick_backup_bin {
                    file_io::pick_binary_file(
                        BinaryPickKind::WholeChipBackupBin,
                        "Select Saved Whole-Chip Factory Backup (.bin)",
                        "Whole-Chip Backup (.bin)",
                        &["bin"],
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                if act.pick_stock_btf {
                    file_io::pick_binary_file(
                        BinaryPickKind::StockBtf,
                        "Select Stock Firmware Image (.BTF)",
                        "Stock Firmware (.btf, .BTF)",
                        &["btf", "BTF"],
                        self.file_tx.clone(),
                        ctx.clone(),
                    );
                }
                #[cfg(not(target_arch = "wasm32"))]
                if let Some((port_name, ffw_bytes, dev_unsigned)) = act.flash_update {
                    self.worker.send(WorkerCmd::RunFirmwareUpdate {
                        port_name,
                        ffw_bytes,
                        dev_unsigned,
                        battery_go_on: self.firmware_ui.battery_go_on,
                    });
                }
                if act.run_migration {
                    self.worker.send(WorkerCmd::RunLayoutMigration);
                }
                if let Some(stock_btf) = act.send_ssb_live {
                    self.worker.send(WorkerCmd::WriteSsbLive(stock_btf));
                }
                #[cfg(not(target_arch = "wasm32"))]
                if let Some((port_name, reader_btf, stamp)) = act.run_stock_backup {
                    self.worker.send(WorkerCmd::RunStockBackup {
                        port_name,
                        reader_btf,
                        stamp,
                    });
                }
                if let Some((fname, bytes)) = act.save_mandatory_backup {
                    file_io::save_mandatory_backup_bin(fname, bytes, self.file_tx.clone(), ctx.clone());
                }
                if let Some((backup_bin, backup_name, confirmed_uid, stock_btf)) = act.run_stock_restore {
                    self.worker.send(WorkerCmd::RunStockRestore {
                        backup_bin,
                        backup_name,
                        confirmed_uid,
                        stock_btf,
                        battery_go_on: self.firmware_ui.battery_go_on,
                    });
                }
                #[cfg(not(target_arch = "wasm32"))]
                if let Some((flavour, ferrite_dir)) = act.build_arm {
                    self.worker.send(WorkerCmd::BuildArmFirmware { flavour, ferrite_dir });
                }
                if let Some((fname, filt, ext, bytes)) = act.save_bytes {
                    file_io::save_bytes_file(fname, filt, ext, bytes, self.file_tx.clone(), ctx.clone());
                }
                if let Some(n) = act.notice {
                    self.notice_line = Some(n);
                }
                if let Some(e) = act.error {
                    self.error_line = Some(e);
                }
            }

            Section::Simulator => {
                let connected_to_sim = self
                    .connected
                    .as_ref()
                    .is_some_and(|c| c.label.contains("SimCore"));
                let act = self.simulator_ui.render(ctx, connected_to_sim, p);
                if let Some(sim_arc) = act.connect_studio {
                    self.worker.send(WorkerCmd::ConnectSim(sim_arc));
                }
                if let Some((fname, png)) = act.save_png {
                    file_io::save_bytes_file(fname, "Simulator Screenshot", "png", png, self.file_tx.clone(), ctx.clone());
                }
                if let Some(e) = act.error {
                    self.error_line = Some(e);
                }
                if let Some((call, region)) = act.callsign_applied {
                    // The radio says its callsign and region in INFO at connect: show the new ones now.
                    if connected_to_sim {
                        if let Some(info) = self.connected.as_mut() {
                            info.callsign = call.clone();
                            info.region = region;
                        }
                        self.lint_ui.config.region = Region::from_radio_byte(region);
                        self.recompute_lint();
                    }
                    self.notice_line = Some(format!("The simulated radio's callsign is now {call}."));
                }
            }

            Section::ActivityLog => {
                let act = self.activity_ui.render(ctx, connected, busy, p);
                if act.refresh {
                    self.worker.send(WorkerCmd::ReadEventLog);
                }
                if let Some((fname, csv)) = act.export_csv {
                    file_io::save_text_file(fname, "Event Log CSV", "csv", csv, self.file_tx.clone(), ctx.clone());
                }
            }

            Section::Waterfall => {
                self.waterfall_ui.render(ctx, connected, p);
            }

            Section::Bridges => {
                #[cfg(not(target_arch = "wasm32"))]
                let ports: Vec<String> = self.ports.iter().map(|pi| pi.name.clone()).collect();
                #[cfg(target_arch = "wasm32")]
                let ports: Vec<String> = Vec::new();
                let b = crate::ui::bridges::BridgesCtx { connected: self.connected.as_ref(), ports, worker_tx: self.worker.sender() };
                self.bridges_ui.render(ctx, b, p);
            }

            Section::Terminal => {
                let act = self.terminal_ui.render(ctx, self.connected.as_ref(), busy, p);
                if let Some(line) = act.send_cmd {
                    self.worker.send(WorkerCmd::SendTerminalCmd(line));
                }
                if let Some((fname, txt)) = act.save_log {
                    file_io::save_text_file(fname, "Terminal Log", "txt", txt, self.file_tx.clone(), ctx.clone());
                }
            }

            Section::Linter => {
                let act = self.lint_ui.render(ctx, &mut self.editor, &self.issues, p);
                if act.dirty || act.region_changed {
                    self.recompute_lint();
                }
                if let Some(s) = act.status {
                    self.notice_line = Some(s);
                }
                if let Some(ch) = act.inspect_channel {
                    self.channels_ui.select_channel(ch);
                    self.channels_ui.filter.zone = ZoneFilter::All;
                    self.section = Section::ChannelsAndZones;
                    self.ch_sub = ChannelsSubTab::Channels;
                } else if act.open_zones {
                    self.section = Section::ChannelsAndZones;
                    self.ch_sub = ChannelsSubTab::Zones;
                } else if act.open_presets {
                    self.section = Section::ChannelsAndZones;
                    self.ch_sub = ChannelsSubTab::Presets;
                }
            }

            Section::Codeplugs => {
                let act = self.codeplug_ui.render(ctx, &mut self.editor, p);
                if act.dirty {
                    self.recompute_lint();
                }
                if let Some(s) = act.status {
                    self.notice_line = Some(s);
                }
                if let Some(e) = act.error {
                    self.error_line = Some(e);
                }
                if act.pick_incoming_codeplug {
                    file_io::pick_codeplug_file(true, self.file_tx.clone(), ctx.clone());
                }
                if act.pick_zone_pack {
                    file_io::pick_zone_pack(self.file_tx.clone(), ctx.clone());
                }
                if let Some(pack) = act.export_zone_pack {
                    match pack_to_json(&pack) {
                        Ok(json) => {
                            let safe_name: String = pack
                                .name
                                .chars()
                                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                                .collect();
                            file_io::save_text_file(
                                format!("{safe_name}.rustplug-pack.json"),
                                "RustPlug Zone Pack",
                                "json",
                                json,
                                self.file_tx.clone(),
                                ctx.clone(),
                            );
                        }
                        Err(e) => self.error_line = Some(e.to_string()),
                    }
                }
            }

            Section::About => self.render_about(ctx, p),
        }

        self.render_modals(ctx, p);
        self.render_welcome_modal(ctx, p);
    }
}

/// TX-52: Ferrite 0.9.10 and later turn the radio's PTT off while Console is on the cable. `firmware` is the HELLO
/// version ("0.9.10", "v0.9.10-dev+abc", ...); an unparsable version is treated as new (warn rather than not).
fn cable_blocks_ptt(firmware: &str) -> bool {
    let core = firmware.trim().trim_start_matches(['v', 'V']);
    let nums: Vec<u32> = core
        .split(|c: char| !c.is_ascii_digit())
        .take_while(|s| !s.is_empty())
        .take(3)
        .filter_map(|s| s.parse().ok())
        .collect();
    match nums.as_slice() {
        [a, b, c] => (*a, *b, *c) >= (0, 9, 10),
        [a, b] => (*a, *b) >= (0, 10),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::cable_blocks_ptt;

    #[test]
    fn cable_ptt_notice_from_0_9_10() {
        assert!(!cable_blocks_ptt("0.9.9"));
        assert!(cable_blocks_ptt("0.9.10"));
        assert!(cable_blocks_ptt("v0.9.10-dev+abc"));
        assert!(cable_blocks_ptt("1.0.0"));
        assert!(!cable_blocks_ptt("0.8.5"));
        assert!(cable_blocks_ptt("unknown"));
    }
}
