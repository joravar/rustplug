use std::sync::mpsc;

use egui::{Color32, CornerRadius, Frame, Margin, RichText, Stroke};
use ferrite_console_core::chirp;
use ferrite_console_core::plan::{Plan, Set};
use ferrite_console_core::presets;
use ferrite_console_core::settings;
use rustplug_codeplug::{
    pack_from_json, pack_to_json, read_codeplug_bytes, write_ferrite_zip, CodeplugArchive,
    RadioMeta, ZonePack,
};
use rustplug_link_io::AsyncLink;
#[cfg(not(target_arch = "wasm32"))]
use rustplug_link_io::PortInfo;
use rustplug_lint::{lint_all, LintIssue, Region, Severity};

use crate::editor::{EditorState, PersistedDraft, ZoneFilter};
use crate::file_io::{self, FileDialogResult};
use crate::theme::{self, Palette, ThemeMode};
use crate::ui::channels::ChannelsUiState;
use crate::ui::codeplug::CodeplugUiState;
use crate::ui::lint::LintUiState;
use crate::ui::presets::PresetsUiState;
use crate::ui::settings::SettingsUiState;
use crate::ui::zones::ZonesUiState;
use crate::worker::{ConnectedInfo, RadioWorker, WorkerCmd, WorkerEvent};

const DRAFT_STORAGE_KEY: &str = "rustplug.draft.v1";
const PACKS_STORAGE_KEY: &str = "rustplug.zone_packs.v1";
const THEME_STORAGE_KEY: &str = "rustplug.theme.v1";

/// Top-level sidebar sections mirroring Ferrite Console's navigation shell.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    ChannelsAndZones,
    RadioSettings,
    Linter,
    Codeplugs,
    About,
}

/// Sub-tabs inside `Section::ChannelsAndZones` (matching Ferrite Console's 3-tab editor).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChannelsSubTab {
    Channels,
    Zones,
    Presets,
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
    ch_sub: ChannelsSubTab,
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

    // Per-tab UI state
    channels_ui: ChannelsUiState,
    zones_ui: ZonesUiState,
    presets_ui: PresetsUiState,
    settings_ui: SettingsUiState,
    lint_ui: LintUiState,
    codeplug_ui: CodeplugUiState,

    // Modals
    #[cfg(not(target_arch = "wasm32"))]
    port_picker_open: bool,
    #[cfg(not(target_arch = "wasm32"))]
    ports: Vec<PortInfo>,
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
        let mut notice_line = None;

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
        }

        theme::apply_theme(&cc.egui_ctx, theme_mode);

        let worker = RadioWorker::start(cc.egui_ctx.clone());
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
            ch_sub: ChannelsSubTab::Channels,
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
            settings_ui: SettingsUiState::default(),
            lint_ui,
            codeplug_ui,
            #[cfg(not(target_arch = "wasm32"))]
            port_picker_open: false,
            #[cfg(not(target_arch = "wasm32"))]
            ports: Vec::new(),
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

    fn poll_events(&mut self) {
        while let Some(ev) = self.worker.try_recv() {
            match ev {
                #[cfg(not(target_arch = "wasm32"))]
                WorkerEvent::Ports(ports) => self.ports = ports,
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
                    self.connected = Some(info);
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
                WorkerEvent::WriteComplete(outcome) => {
                    self.busy = None;
                    self.last_backup = Some(outcome.backup);
                    self.editor.base = outcome.readback.clone();
                    self.editor.table = outcome.readback;
                    self.recompute_lint();
                    self.notice_line = Some(if outcome.verified {
                        format!("Wrote {} channel/zone op(s) and verified readback cleanly.", outcome.ops_written)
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
                        format!("Wrote {} preset op(s) and verified readback cleanly.", outcome.ops_written)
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
                WorkerEvent::Disconnected(why) => {
                    self.busy = None;
                    self.connected = None;
                    self.pin_modal = None;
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
        let arc = CodeplugArchive::from_editor(
            Some(self.editor.table.clone()),
            (!self.editor.presets.is_empty()).then(|| self.editor.presets.clone()),
            self.editor.settings.clone(),
            radio_meta,
            "2026-12-02T00:00:00Z".into(),
        );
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
                    "Ferrite Codeplug",
                    "ferrite",
                    bytes,
                    self.file_tx.clone(),
                    ctx.clone(),
                );
            }
            Err(e) => self.error_line = Some(format!("Couldn't build .ferrite archive: {e}")),
        }
    }

    /// 232px Left Navigation Sidebar modeled on Ferrite Console's `App.svelte`.
    fn render_sidebar(&mut self, ctx: &egui::Context, p: Palette) {
        let pending_ch = self.editor.pending_channel_count() + self.editor.pending_preset_count();
        let pending_set = self.editor.pending_settings_count();
        let err_count = self.issues.iter().filter(|i| i.severity == Severity::Error).count();
        let total_issues = self.issues.len();

        let side_frame = Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .inner_margin(Margin::symmetric(14, 18));

        egui::SidePanel::left("ferrite_sidebar")
            .resizable(false)
            .exact_width(232.0)
            .frame(side_frame)
            .show(ctx, |ui| {
                theme::wordmark(ui, p, 30.0);
                ui.add_space(18.0);

                ui.spacing_mut().item_spacing.y = 3.0;

                let ch_badge_str = format!("{pending_ch} unwritten");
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

                let set_badge_str = format!("{pending_set} unwritten");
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
                    "Diff & Zone Packs",
                    self.section == Section::Codeplugs,
                    None,
                    p,
                )
                .clicked()
                {
                    self.section = Section::Codeplugs;
                }

                ui.add_space(16.0);
                ui.label(RichText::new("  MORE").small().color(p.sub));
                ui.add_space(4.0);

                if theme::sidebar_item(ui, "About", self.section == Section::About, None, p).clicked() {
                    self.section = Section::About;
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(RichText::new("RT-950 Pro · Link v1").small().color(p.dim));
                    ui.label(RichText::new("RustPlug 0.1.0 · Pure Rust").small().color(p.sub));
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
                ui.horizontal_wrapped(|ui| {
                    // Left: status dot + connection status + radio metadata strip
                    let dot_color = if self.busy.is_some() {
                        p.amber
                    } else if self.connected.is_some() {
                        p.green
                    } else {
                        p.dim
                    };
                    theme::status_dot(ui, dot_color);
                    ui.label(RichText::new(&self.status_line).strong());

                    if let Some(info) = &self.connected {
                        let who = if info.callsign.is_empty() {
                            "no callsign"
                        } else {
                            &info.callsign
                        };
                        ui.label(
                            RichText::new(format!(
                                "·  {who} · {} · {} · {} ch · {} zones",
                                info.firmware, info.build, info.channels, info.zones
                            ))
                            .color(p.sub),
                        );
                    }

                    // Right: connect / radio actions + File menu + Theme toggle
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Theme toggle button
                        if ui
                            .button(self.theme_mode.icon_label())
                            .on_hover_text("Switch between Ferrite Dark and Daylight Light themes")
                            .clicked()
                        {
                            self.theme_mode = self.theme_mode.toggle();
                            theme::apply_theme(ctx, self.theme_mode);
                        }

                        // File menu (.ferrite archive)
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
                                .add_enabled(can_save, egui::Button::new("Save .ferrite codeplug…"))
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
                            if ui.add_enabled(!is_busy, egui::Button::new("Demo radio")).clicked() {
                                self.worker.send(WorkerCmd::ConnectDemo);
                            }

                            #[cfg(target_arch = "wasm32")]
                            {
                                let ble_ok = rustplug_link_io::web_ble::is_supported();
                                if ui
                                    .add_enabled(!is_busy && ble_ok, egui::Button::new("Connect with Bluetooth"))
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
                    });
                });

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

                // Error banner (`.pg-banner`)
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

        // Sub-tabs bar for Channels & Zones (matching App.svelte's `.tabs`)
        if self.section == Section::ChannelsAndZones {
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
                    });
                });
        }
    }

    /// Start-up Welcome Connect Modal matching Ferrite Console's `ConnectModal.svelte`.
    fn render_welcome_modal(&mut self, ctx: &egui::Context, p: Palette) {
        if !self.welcome_open || self.connected.is_some() {
            return;
        }
        let is_busy = self.busy.is_some();

        // Full-screen dimmed scrim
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
            .min_width(440.0)
            .max_width(440.0)
            .order(egui::Order::Foreground)
            .frame(theme::card_frame(p).inner_margin(Margin::same(28)))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    theme::wordmark(ui, p, 36.0);
                    ui.add_space(4.0);
                    ui.label(RichText::new("Pure-Rust Codeplug Studio for Ferrite RT-950 Pro radios").color(p.sub));
                    ui.add_space(16.0);
                    ui.heading("Connect your radio");
                });
                ui.add_space(12.0);

                // Cable option card (primary)
                let cable_ok = {
                    #[cfg(target_arch = "wasm32")]
                    {
                        rustplug_link_io::web_serial::is_supported()
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        true
                    }
                };
                if way_card(
                    ui,
                    "Cable",
                    if cable_ok {
                        "The programming cable. Fast reads and writes for up to 4,000 channels."
                    } else {
                        "Requires Chrome or Edge on desktop (Web Serial)."
                    },
                    true,
                    cable_ok && !is_busy,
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

                // Bluetooth option card
                #[cfg(target_arch = "wasm32")]
                {
                    let ble_ok = rustplug_link_io::web_ble::is_supported();
                    if way_card(
                        ui,
                        "Bluetooth",
                        if ble_ok {
                            "Wireless over the radio's BT513 module (channels, zones, presets & settings)."
                        } else {
                            "Requires Chrome or Edge over HTTPS or localhost (Web Bluetooth)."
                        },
                        false,
                        ble_ok && !is_busy,
                        p,
                    ) {
                        self.welcome_open = false;
                        self.trigger_web_ble(ctx);
                    }
                    ui.add_space(8.0);
                }

                // Demo Radio option card
                if way_card(
                    ui,
                    "Demo radio",
                    "Try the full studio immediately on an in-memory simulated RT-950 Pro.",
                    false,
                    !is_busy,
                    p,
                ) {
                    self.welcome_open = false;
                    self.worker.send(WorkerCmd::ConnectDemo);
                }

                ui.add_space(14.0);
                ui.vertical_centered(|ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Look around without a radio").color(p.sub))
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
        // Native serial port picker
        #[cfg(not(target_arch = "wasm32"))]
        if self.port_picker_open {
            let mut open = true;
            let mut chosen: Option<String> = None;
            egui::Window::new("Select Programming Cable Port")
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_width(420.0)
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
                self.worker.send(WorkerCmd::ConnectNativeSerial(port_name));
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
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(8.0);
            theme::card_frame(p).show(ui, |ui| {
                theme::wordmark(ui, p, 36.0);
                ui.add_space(10.0);
                ui.label(
                    "RustPlug is an independent, 100% pure-Rust codeplug studio for the Radtel RT-950 Pro \
                     running open-source Ferrite firmware.",
                );
                ui.add_space(10.0);
                egui::Grid::new("about_dl").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
                    ui.label(RichText::new("Version").color(p.sub));
                    ui.label("0.1.0 (egui / eframe — WebAssembly & Native Rust)");
                    ui.end_row();

                    ui.label(RichText::new("Protocol").color(p.sub));
                    ui.label("Ferrite link protocol 1, reusing ferrite-core and ferrite-app directly in Rust");
                    ui.end_row();

                    ui.label(RichText::new("Connections").color(p.sub));
                    ui.label("Programming cable (Web Serial / serialport, 115200 8N1) and Bluetooth (Web Bluetooth / btleplug, FFE0/FFE1)");
                    ui.end_row();

                    ui.label(RichText::new("Never").color(p.sub));
                    ui.label("Keys PTT, writes calibration, or touches MCU option bytes");
                    ui.end_row();

                    ui.label(RichText::new("Licence").color(p.sub));
                    ui.label("PolyForm Noncommercial 1.0.0 · Built on FerriteFW crates (copyright 2026 Alex Harvey)");
                    ui.end_row();
                });
            });
        });
    }
}

/// Large clickable transport option card for the welcome modal (`.way`).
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
            .inner_margin(Margin::symmetric(14, 12))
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
        if let Ok(packs_json) = serde_json::to_string(&self.codeplug_ui.packs) {
            storage.set_string(PACKS_STORAGE_KEY, packs_json);
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let p = Palette::of(self.theme_mode);
        self.poll_events();
        self.handle_shortcuts(ctx);
        self.render_sidebar(ctx, p);
        self.render_connection_bar(ctx, p);

        let connected = self.connected.is_some();
        let busy = self.busy.is_some();

        match self.section {
            Section::ChannelsAndZones => match self.ch_sub {
                ChannelsSubTab::Channels => {
                    let act = self.channels_ui.render(ctx, &mut self.editor, &self.issues, p);
                    if act.dirty {
                        self.recompute_lint();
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
            },
            Section::RadioSettings => {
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
