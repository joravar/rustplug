//! 4-Tab Firmware Studio (`UPD-16`, `INST-10`, `BACKUP-8`..`BACKUP-12`, `LINK-59`..`LINK-62`, `LINK-73`):
//! 1. Update: `.ffw` / `.btf` inspector, Minisign signature check, Developer unsigned toggle,
//!    Si4732 SSB patch bundler & live `SSB_WRITE`, USB bootloader flasher, and Layout 2->3 migration
//! 2. First-Time Install: 3-step wizard (`ferrite-reader.btf` -> whole-chip `fdumpz` backup ->
//!    mandatory `.bin` save gate -> `.ffw` install with auto-extracted SSB patch)
//! 3. Back to Stock: whole-chip `.bin` backup region CRC verification, `never_written` calibration
//!    guard, UID confirmation if renamed, `STOCK_RESTORE` + marker-padded stock `.BTF` flash
//! 4. Build & Package Firmware: ARM Cortex-M4F (`thumbv7em-none-eabihf`) builder for all 6 firmware
//!    flavours (`tx`, `rx`, `tx-bench`, `bringup`, `reader`, `restorer`) + pure-Rust SPI parts & `.ffw` packager!

use std::path::PathBuf;

use egui::{CornerRadius, Frame, Margin, RichText, Stroke};
use ferrite_console_core::ffw::Ffw;
use ferrite_console_core::install::{self, BackupCheck, ImageCheck};
use rustplug_fw_studio::packager::{
    bundle_ssb_into_ffw, generate_spi_parts, inspect_btf, inspect_ffw, make_synthetic_dev_ffw,
    pack_ffw, sha256_hex, BuildArtifact, FirmwareFlavour, GeneratedPart,
};
#[cfg(not(target_arch = "wasm32"))]
use rustplug_link_io::PortInfo;
use rustplug_link_io::StockBackupOutcome;

use crate::theme::{self, Palette};
use crate::worker::ConnectedInfo;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FirmwareSubTab {
    Update,
    Install,
    BackToStock,
    Build,
}

#[derive(Default)]
pub struct FirmwareUiActions {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub refresh_ports: bool,
    pub pick_ffw: bool,
    pub pick_ssb_stock_btf: bool,
    pub pick_reader_btf: bool,
    pub pick_backup_bin: bool,
    pub pick_stock_btf: bool,
    pub flash_update: Option<(Option<String>, Vec<u8>, bool)>,
    pub run_migration: bool,
    pub send_ssb_live: Option<Vec<u8>>,
    pub run_stock_backup: Option<(String, Vec<u8>, String)>,
    pub save_mandatory_backup: Option<(String, Vec<u8>)>,
    pub run_stock_restore: Option<(Vec<u8>, String, Option<String>, Vec<u8>)>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub build_arm: Option<(FirmwareFlavour, PathBuf)>,
    pub save_bytes: Option<(String, &'static str, &'static str, Vec<u8>)>,
    pub notice: Option<String>,
    pub error: Option<String>,
}

pub struct FirmwareUiState {
    pub sub: FirmwareSubTab,
    pub selected_port: String,

    // 1. Update tab
    pub dev_unsigned: bool,
    /// Decision 477: the owner said to go on with the radio's battery under 50% (under 30% is always refused).
    pub battery_go_on: bool,
    pub ffw_name: String,
    pub ffw_bytes: Option<Vec<u8>>,
    pub ffw_parsed: Option<Result<Ffw, Vec<String>>>,
    pub ssb_stock_name: String,
    pub ssb_stock_bytes: Option<Vec<u8>>,

    // 2. First-Time Install tab
    pub reader_name: String,
    pub reader_bytes: Option<Vec<u8>>,
    pub reader_check: Option<ImageCheck>,
    pub backup_outcome: Option<StockBackupOutcome>,
    pub backup_saved_to_disk: bool,

    // 3. Back to Stock tab
    pub restore_backup_name: String,
    pub restore_backup_bytes: Option<Vec<u8>>,
    pub restore_backup_check: Option<BackupCheck>,
    pub restore_stock_name: String,
    pub restore_stock_bytes: Option<Vec<u8>>,
    pub restore_stock_check: Option<ImageCheck>,
    pub confirm_uid_input: String,

    // 4. Build & Package Firmware tab
    pub build_flavour: FirmwareFlavour,
    pub ferrite_dir_input: String,
    pub pack_build_id: String,
    pub pack_version: String,
    pub generated_parts: Vec<GeneratedPart>,
    pub last_artifact: Option<BuildArtifact>,
}

impl Default for FirmwareUiState {
    fn default() -> Self {
        let default_dir = detect_default_ferrite_dir();
        Self {
            sub: FirmwareSubTab::Update,
            selected_port: String::new(),
            dev_unsigned: false,
            battery_go_on: false,
            ffw_name: String::new(),
            ffw_bytes: None,
            ffw_parsed: None,
            ssb_stock_name: String::new(),
            ssb_stock_bytes: None,
            reader_name: String::new(),
            reader_bytes: None,
            reader_check: None,
            backup_outcome: None,
            backup_saved_to_disk: false,
            restore_backup_name: String::new(),
            restore_backup_bytes: None,
            restore_backup_check: None,
            restore_stock_name: String::new(),
            restore_stock_bytes: None,
            restore_stock_check: None,
            confirm_uid_input: String::new(),
            build_flavour: FirmwareFlavour::Tx,
            ferrite_dir_input: default_dir,
            pack_build_id: ferrite_core::BUILD.chars().take(12).collect::<String>(),
            pack_version: ferrite_core::VERSION.trim_start_matches('v').to_string(),
            generated_parts: Vec::new(),
            last_artifact: None,
        }
    }
}

fn detect_default_ferrite_dir() -> String {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(cwd) = std::env::current_dir() {
            let cand = cwd.join("upstream").join("ferrite");
            if cand.exists() {
                return cand.display().to_string();
            }
        }
    }
    "upstream/ferrite".into()
}

impl FirmwareUiState {
    pub fn load_ffw_or_btf(&mut self, file_name: String, bytes: Vec<u8>) -> Result<String, String> {
        let lower = file_name.to_ascii_lowercase();
        if lower.ends_with(".btf") {
            let chk = inspect_btf(&bytes);
            if !chk.problems.is_empty() {
                return Err(format!("Invalid .btf: {}", chk.problems.join("; ")));
            }
            let ver = chk
                .version
                .clone()
                .map(|v| v.trim_start_matches('v').to_string())
                .unwrap_or_else(|| "0.9.9".into());
            let bid = if self.pack_build_id.trim().is_empty() {
                "localbtf"
            } else {
                self.pack_build_id.trim()
            };
            let wrapped_ffw = pack_ffw(&bytes, bid, &ver, "tx", None)?;
            self.dev_unsigned = true;
            self.ffw_name = format!("{file_name} (wrapped as dev .ffw)");
            self.ffw_parsed = Some(inspect_ffw(&wrapped_ffw, true));
            self.ffw_bytes = Some(wrapped_ffw);
            Ok(format!(
                "Loaded {file_name} ({} KB) and generated matching SPI parts (developer unsigned mode enabled).",
                bytes.len() / 1024
            ))
        } else {
            let parsed = inspect_ffw(&bytes, self.dev_unsigned);
            let outcome = match &parsed {
                Ok(f) => Ok(format!(
                    "Verified {file_name}: Ferrite {} ({}, build {}, {} SPI parts).",
                    f.manifest.version,
                    f.manifest.kind,
                    f.manifest.build,
                    f.parts.len()
                )),
                Err(errs) => Err(format!(
                    "{file_name}: {} (enable \"Allow unsigned local builds\" if this is your own build).",
                    errs.join("; ")
                )),
            };
            self.ffw_name = file_name;
            self.ffw_parsed = Some(parsed);
            self.ffw_bytes = Some(bytes);
            outcome
        }
    }

    /// "Use built-in Ferrite": the update file that comes with this RustPlug (a release build), loaded as a picked
    /// one. It is RustPlug's own build of Ferrite's source, so unsigned: taken as a local build is.
    fn bundled_ferrite_button(&mut self, ui: &mut egui::Ui, p: Palette, actions: &mut FirmwareUiActions) {
        let Some(b) = crate::bundled::FERRITE else { return };
        if ui
            .add(theme::primary_button(format!("Use built-in {}", crate::bundled::label()), p))
            .on_hover_text(format!(
                "{} comes with this RustPlug ({} KB): no download needed. It is built from Ferrite's source, not signed by FerriteFW.",
                b.name,
                b.bytes.len() / 1024
            ))
            .clicked()
        {
            self.dev_unsigned = true;
            match self.load_ffw_or_btf(b.name.into(), b.bytes.to_vec()) {
                Ok(m) => actions.notice = Some(m),
                Err(e) => actions.error = Some(e),
            }
        }
    }

    pub fn load_ssb_stock_btf(&mut self, file_name: String, bytes: Vec<u8>) -> Result<String, String> {
        let patch = install::ssb_extract(&bytes, true)
            .or_else(|| install::ssb_extract(&bytes, false))
            .ok_or_else(|| "No Si4732 SSB patch records found in that file.".to_string())?;
        let desc = install::ssb_describe(&patch);
        self.ssb_stock_name = file_name.clone();
        self.ssb_stock_bytes = Some(bytes.clone());

        // If an `.ffw` is already staged in Update, bundle the SSB patch into it automatically!
        if let Some(cur_ffw) = &self.ffw_bytes {
            let (bundled, note) = bundle_ssb_into_ffw(cur_ffw, &bytes)?;
            self.dev_unsigned = true;
            self.ffw_parsed = Some(inspect_ffw(&bundled, true));
            self.ffw_bytes = Some(bundled);
            return Ok(note);
        }

        Ok(format!(
            "Extracted {} Si4732 SSB patch from {file_name} ({} records, {} B, SHA-256 {}…).",
            if desc.known { "verified stock" } else { "custom" },
            desc.records,
            desc.len,
            &desc.sha256[..12.min(desc.sha256.len())]
        ))
    }

    pub fn load_reader_btf(&mut self, file_name: String, bytes: Vec<u8>) {
        let chk = install::check_reader(&bytes);
        self.reader_name = file_name;
        self.reader_check = Some(chk);
        self.reader_bytes = Some(bytes);
    }

    pub fn on_stock_backed_up(&mut self, outcome: StockBackupOutcome) {
        if let (Some(patch), Some(cur_ffw)) = (&outcome.ssb_patch, &self.ffw_bytes) {
            if let Ok((img, _)) = ferrite_console_core::firmware::unpack(&inspect_ffw(cur_ffw, true).map(|f| f.btf).unwrap_or_default()) {
                let (bundled_img, _) = install::ssb_bundle(&img, patch);
                let new_btf = rustplug_fw_studio::pack_btf(&bundled_img);
                if let Ok(parsed) = inspect_ffw(cur_ffw, true) {
                    if let Ok(new_ffw) = pack_ffw(
                        &new_btf,
                        &parsed.manifest.build,
                        &parsed.manifest.version,
                        &parsed.manifest.kind,
                        None,
                    ) {
                        self.dev_unsigned = true;
                        self.ffw_parsed = Some(inspect_ffw(&new_ffw, true));
                        self.ffw_bytes = Some(new_ffw);
                    }
                }
            }
        }
        self.backup_saved_to_disk = false;
        self.backup_outcome = Some(outcome);
    }

    pub fn load_restore_backup(&mut self, file_name: String, bytes: Vec<u8>) {
        self.restore_backup_check = Some(install::check_backup(&bytes));
        self.restore_backup_name = file_name;
        self.restore_backup_bytes = Some(bytes);
    }

    pub fn load_restore_stock_btf(&mut self, file_name: String, bytes: Vec<u8>) {
        self.restore_stock_check = Some(install::check_stock(&bytes));
        self.restore_stock_name = file_name;
        self.restore_stock_bytes = Some(bytes);
    }

    pub fn render_sub_tabs(&mut self, ctx: &egui::Context, p: Palette) {
        let tab_frame = Frame::new()
            .fill(p.bg)
            .stroke(Stroke::new(1.0_f32, p.line))
            .inner_margin(Margin::symmetric(20, 0));
        egui::TopBottomPanel::top("firmware_sub_tabs")
            .frame(tab_frame)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if theme::sub_tab_button(ui, "Update Firmware", self.sub == FirmwareSubTab::Update, p) {
                        self.sub = FirmwareSubTab::Update;
                    }
                    if theme::sub_tab_button(ui, "First-Time Install", self.sub == FirmwareSubTab::Install, p) {
                        self.sub = FirmwareSubTab::Install;
                    }
                    if theme::sub_tab_button(ui, "Back to Stock", self.sub == FirmwareSubTab::BackToStock, p) {
                        self.sub = FirmwareSubTab::BackToStock;
                    }
                    if theme::sub_tab_button(
                        ui,
                        "Build & Package Firmware",
                        self.sub == FirmwareSubTab::Build,
                        p,
                    ) {
                        self.sub = FirmwareSubTab::Build;
                    }
                });
            });
    }

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        connected: Option<&ConnectedInfo>,
        #[cfg(not(target_arch = "wasm32"))] ports: &[PortInfo],
        busy: bool,
        p: Palette,
    ) -> FirmwareUiActions {
        let mut actions = FirmwareUiActions::default();

        #[cfg(not(target_arch = "wasm32"))]
        if self.selected_port.is_empty() {
            if let Some(first) = ports.iter().find(|pt| pt.is_cable_chip).or_else(|| ports.first()) {
                self.selected_port = first.name.clone();
            }
        }

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                // Cable COM port bar (native)
                #[cfg(not(target_arch = "wasm32"))]
                theme::toolbar_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("USB Programming Cable:");
                        egui::ComboBox::from_id_salt("fw_port_cb")
                            .selected_text(if self.selected_port.is_empty() {
                                "Select COM port…"
                            } else {
                                &self.selected_port
                            })
                            .show_ui(ui, |ui| {
                                for pt in ports {
                                    ui.selectable_value(
                                        &mut self.selected_port,
                                        pt.name.clone(),
                                        format!("{} — {}", pt.name, pt.detail),
                                    );
                                }
                            });
                        if ui.button("↻ Refresh Ports").clicked() {
                            actions.refresh_ports = true;
                        }
                        if let Some(conn) = connected {
                            ui.separator();
                            ui.colored_label(
                                p.green,
                                format!("Connected: {} · {} ({})", conn.label, conn.firmware, conn.build),
                            );
                        }
                    });
                });

                ui.add_space(12.0);

                egui::ScrollArea::vertical().show(ui, |ui| match self.sub {
                    FirmwareSubTab::Update => self.render_update(ui, connected, busy, p, &mut actions),
                    FirmwareSubTab::Install => self.render_install(ui, busy, p, &mut actions),
                    FirmwareSubTab::BackToStock => self.render_back_to_stock(ui, connected, busy, p, &mut actions),
                    FirmwareSubTab::Build => self.render_build(ui, busy, p, &mut actions),
                });
            });

        actions
    }

    fn render_update(
        &mut self,
        ui: &mut egui::Ui,
        connected: Option<&ConnectedInfo>,
        busy: bool,
        p: Palette,
        actions: &mut FirmwareUiActions,
    ) {
        // Pending Layout 2 -> Layout 3 migration banner
        if connected
            .and_then(|c| c.layouts)
            .is_some_and(|l| l.pending())
        {
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.5_f32, p.amber))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(
                            p.amber,
                            "⚠ Layout Migration Pending: Radio SPI flash holds Layout 2 data and firmware expects Layout 3.",
                        );
                        if ui
                            .add_enabled(!busy, theme::primary_button("Finish the update (Migrate Layout 2 → 3)", p))
                            .clicked()
                        {
                            actions.run_migration = true;
                        }
                    });
                });
            ui.add_space(10.0);
        }

        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.heading("Firmware Update (.ffw / .btf)");
                ui.label(
                    RichText::new(
                        "Updates MCU flash (above 0x08003000), migrates storage layout if needed, and writes verified SPI flash parts (fonts, logo, VT100, dictionary, airlines). Calibration (0x00F000) is never touched.",
                    )
                    .color(p.sub),
                );
                ui.add_space(10.0);

                ui.horizontal_wrapped(|ui| {
                    self.bundled_ferrite_button(ui, p, actions);
                    if ui.button("📂 Choose .ffw or .btf…").clicked() {
                        actions.pick_ffw = true;
                    }
                    if ui
                        .checkbox(&mut self.dev_unsigned, "Developer: Allow unsigned local builds")
                        .changed()
                    {
                        if let Some(b) = &self.ffw_bytes {
                            self.ffw_parsed = Some(inspect_ffw(b, self.dev_unsigned));
                        }
                    }
                });

                if let Some(res) = &self.ffw_parsed {
                    ui.add_space(8.0);
                    match res {
                        Ok(f) => {
                            ui.colored_label(
                                p.green,
                                format!(
                                    "✓ {} — Version {} · Flavour {} · Build {} · Layout v{} · {} SPI parts",
                                    self.ffw_name,
                                    f.manifest.version,
                                    f.manifest.kind,
                                    f.manifest.build,
                                    f.manifest.layout,
                                    f.parts.len()
                                ),
                            );
                            for entry in &f.manifest.files {
                                ui.monospace(
                                    RichText::new(format!(
                                        "  {:18} {:>7} B  target={:3}  sha256={}…",
                                        entry.file,
                                        entry.size,
                                        entry.target,
                                        &entry.sha256[..16.min(entry.sha256.len())]
                                    ))
                                    .small(),
                                );
                            }

                            ui.add_space(10.0);
                            battery_go_on_box(ui, &mut self.battery_go_on, p);
                            if let Some(bytes) = &self.ffw_bytes {
                                let port_opt = (!self.selected_port.is_empty()).then(|| self.selected_port.clone());
                                if ui
                                    .add_enabled(
                                        !busy && (connected.is_some() || port_opt.is_some()),
                                        theme::primary_button("⚡ Flash Firmware Update Now", p),
                                    )
                                    .clicked()
                                {
                                    actions.flash_update = Some((port_opt, bytes.clone(), self.dev_unsigned));
                                }
                            }
                        }
                        Err(errs) => {
                            for e in errs {
                                ui.colored_label(p.red, format!("⚠ {e}"));
                            }
                        }
                    }
                }
            });

        ui.add_space(14.0);

        // Si4732 HF SSB Patch Card (`SSB_WRITE` live OR bundle into `.ffw`)
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.heading("Si4732 HF SSB / CW Patch (INST-10 / LINK-73)");
                ui.label(
                    RichText::new(
                        "Extract the Silicon Labs Si4732 SSB patch from your stock RT-950 Pro .BTF image: either bundle it into the staged .ffw above or send it live to a connected Ferrite radio via SSB_WRITE.",
                    )
                    .color(p.sub),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("📂 Pick Stock .BTF for SSB Patch…").clicked() {
                        actions.pick_ssb_stock_btf = true;
                    }
                    if let Some(stock_bytes) = &self.ssb_stock_bytes {
                        ui.colored_label(p.green, format!("Loaded: {}", self.ssb_stock_name));
                        if ui
                            .add_enabled(
                                connected.is_some() && !busy,
                                theme::primary_button("⬆ Send SSB Patch Live to Connected Radio", p),
                            )
                            .clicked()
                        {
                            actions.send_ssb_live = Some(stock_bytes.clone());
                        }
                    }
                });
            });
    }

    fn render_install(
        &mut self,
        ui: &mut egui::Ui,
        busy: bool,
        p: Palette,
        actions: &mut FirmwareUiActions,
    ) {
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.heading("First-Time Install (Stock Firmware → Ferrite)");
                ui.label(
                    RichText::new(
                        "Mandatory backup-first 3-step install: (1) Boot read-only ferrite-reader.btf to dump & CRC-verify your radio's entire 2/4/8 MB SPI flash + calibration + stock marker + SSB patch; (2) Save your .bin backup to disk; (3) Flash Ferrite .ffw.",
                    )
                    .color(p.sub),
                );
                ui.add_space(10.0);

                // Step 1: Reader BTF + Dump
                ui.strong("Step 1 — Read-Only Whole-Chip Backup");
                ui.horizontal_wrapped(|ui| {
                    if let Some(b) = crate::bundled::READER {
                        if ui
                            .add(theme::primary_button(format!("Use built-in reader ({})", crate::bundled::label()), p))
                            .on_hover_text("The read-only backup reader that comes with this RustPlug: no download needed")
                            .clicked()
                        {
                            self.load_reader_btf(b.name.into(), b.bytes.to_vec());
                        }
                    }
                    if ui.button("📂 Choose ferrite-reader.btf…").clicked() {
                        actions.pick_reader_btf = true;
                    }
                    if let Some(chk) = &self.reader_check {
                        if chk.problems.is_empty() {
                            ui.colored_label(
                                p.green,
                                format!("✓ {} ({} blocks, CRC {})", self.reader_name, chk.blocks, chk.crc32),
                            );
                        } else {
                            ui.colored_label(p.red, format!("⚠ {}", chk.problems.join("; ")));
                        }
                    }
                });

                if let (Some(rbytes), Some(rchk)) = (&self.reader_bytes, &self.reader_check) {
                    if rchk.problems.is_empty() {
                        ui.add_space(6.0);
                        if ui
                            .add_enabled(
                                !busy && !self.selected_port.is_empty(),
                                theme::primary_button("1. Back Up Radio SPI Flash Now", p),
                            )
                            .clicked()
                        {
                            actions.run_stock_backup = Some((
                                self.selected_port.clone(),
                                rbytes.clone(),
                                "20261202".into(),
                            ));
                        }
                    }
                }

                ui.separator();

                // Step 2: Mandatory Save Gate
                ui.strong("Step 2 — Verify & Save Factory Backup (.bin)");
                if let Some(out) = &self.backup_outcome {
                    ui.colored_label(
                        p.green,
                        format!(
                            "✓ Read {} ({} KB) · Radio ID: {} · Calibration CRC-32: {}",
                            out.flash_chip,
                            out.flash_bytes.len() / 1024,
                            out.uid_grouped,
                            out.check.cal_crc32
                        ),
                    );
                    if out.ssb_patch.is_some() {
                        ui.colored_label(p.green, "✓ Verified stock Si4732 SSB patch extracted directly from MCU flash!");
                    }
                    for prob in &out.check.problems {
                        ui.colored_label(p.red, format!("⚠ {prob}"));
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add(theme::primary_button(
                                format!("2. Save {}…", out.suggested_file_name),
                                p,
                            ))
                            .clicked()
                        {
                            actions.save_mandatory_backup =
                                Some((out.suggested_file_name.clone(), out.flash_bytes.clone()));
                        }
                        if self.backup_saved_to_disk {
                            ui.colored_label(p.green, "✓ Backup saved to disk — Step 3 unlocked!");
                        } else {
                            ui.colored_label(p.amber, "Save the backup file first to unlock Step 3.");
                        }
                    });
                } else {
                    ui.label(RichText::new("Complete Step 1 to inspect and save your factory backup.").color(p.sub));
                }

                ui.separator();

                // Step 3: Flash Ferrite .ffw
                ui.strong("Step 3 — Install Ferrite (.ffw)");
                ui.horizontal_wrapped(|ui| {
                    self.bundled_ferrite_button(ui, p, actions);
                    if ui.button("📂 Choose .ffw…").clicked() {
                        actions.pick_ffw = true;
                    }
                    if !self.ffw_name.is_empty() {
                        ui.label(&self.ffw_name);
                    }
                    let backup_ok = self
                        .backup_outcome
                        .as_ref()
                        .is_some_and(|b| b.check.problems.is_empty())
                        && self.backup_saved_to_disk;
                    let ffw_ok = self.ffw_parsed.as_ref().is_some_and(|r| r.is_ok());
                    if ui
                        .add_enabled(
                            !busy && backup_ok && ffw_ok && !self.selected_port.is_empty(),
                            theme::primary_button("3. Install Ferrite onto Radio", p),
                        )
                        .clicked()
                    {
                        if let Some(ffw_b) = &self.ffw_bytes {
                            actions.flash_update = Some((
                                Some(self.selected_port.clone()),
                                ffw_b.clone(),
                                self.dev_unsigned,
                            ));
                        }
                    }
                });
            });
    }

    fn render_back_to_stock(
        &mut self,
        ui: &mut egui::Ui,
        connected: Option<&ConnectedInfo>,
        busy: bool,
        p: Palette,
        actions: &mut FirmwareUiActions,
    ) {
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.heading("Back to Stock Firmware (STOCK_RESTORE)");
                ui.label(
                    RichText::new(
                        "Restores your saved factory SPI flash regions (never touching Calibration 0x00F000 or Update Area 0x300000+), verifies every restored range by CRC-32, and flashes your stock .BTF padded with your original model marker.",
                    )
                    .color(p.sub),
                );
                ui.add_space(10.0);

                if let Some(b) = crate::bundled::RESTORER {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("Ferrite not running on the radio? Flash the restorer with the bootloader first:")
                                .color(p.sub),
                        );
                        if ui
                            .button(format!("💾 Save built-in {}…", b.name))
                            .on_hover_text("The Back-to-Stock restorer image that comes with this RustPlug")
                            .clicked()
                        {
                            actions.save_bytes = Some((b.name.into(), "Ferrite restorer image", "btf", b.bytes.to_vec()));
                        }
                    });
                    ui.add_space(6.0);
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button("📂 1. Choose Saved Whole-Chip Backup (.bin)…").clicked() {
                        actions.pick_backup_bin = true;
                    }
                    if !self.restore_backup_name.is_empty() {
                        ui.monospace(&self.restore_backup_name);
                    }
                });

                if let Some(chk) = &self.restore_backup_check {
                    ui.label(format!(
                        "Size: {} KB · Whole-Chip CRC-32: {} · Calibration CRC-32: {}",
                        chk.size / 1024,
                        chk.crc32,
                        chk.cal_crc32
                    ));
                    for reg in &chk.regions {
                        ui.monospace(
                            RichText::new(format!(
                                "  {:16} {:#08X}..{:#08X}  CRC={}",
                                reg.name, reg.start, reg.end, reg.crc32
                            ))
                            .small(),
                        );
                    }
                    for prob in &chk.problems {
                        ui.colored_label(p.red, format!("⚠ {prob}"));
                    }
                    if install::name_uid(&self.restore_backup_name).is_none() {
                        ui.horizontal(|ui| {
                            ui.colored_label(p.amber, "Renamed backup file — type Radio ID from About to confirm:");
                            ui.add(egui::TextEdit::singleline(&mut self.confirm_uid_input).desired_width(220.0));
                        });
                    }
                }

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("📂 2. Choose Stock Firmware (.BTF)…").clicked() {
                        actions.pick_stock_btf = true;
                    }
                    if let Some(schk) = &self.restore_stock_check {
                        if schk.problems.is_empty() {
                            ui.colored_label(
                                p.green,
                                format!("✓ {} ({} blocks, CRC {})", self.restore_stock_name, schk.blocks, schk.crc32),
                            );
                        } else {
                            ui.colored_label(p.red, format!("⚠ {}", schk.problems.join("; ")));
                        }
                    }
                });

                ui.add_space(10.0);
                let b_ok = self
                    .restore_backup_check
                    .as_ref()
                    .is_some_and(|c| c.problems.is_empty());
                let s_ok = self
                    .restore_stock_check
                    .as_ref()
                    .is_some_and(|c| c.problems.is_empty());
                battery_go_on_box(ui, &mut self.battery_go_on, p);
                if ui
                    .add_enabled(
                        connected.is_some() && !busy && b_ok && s_ok,
                        theme::danger_button("Restore Radio to Stock Firmware", p),
                    )
                    .clicked()
                {
                    if let (Some(bb), Some(sb)) = (&self.restore_backup_bytes, &self.restore_stock_bytes) {
                        let confirmed = (!self.confirm_uid_input.trim().is_empty())
                            .then(|| self.confirm_uid_input.trim().to_string());
                        actions.run_stock_restore = Some((
                            bb.clone(),
                            self.restore_backup_name.clone(),
                            confirmed,
                            sb.clone(),
                        ));
                    }
                }
            });
    }

    fn render_build(
        &mut self,
        ui: &mut egui::Ui,
        #[cfg_attr(target_arch = "wasm32", allow(unused_variables))] busy: bool,
        p: Palette,
        actions: &mut FirmwareUiActions,
    ) {
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.heading("ARM Cortex-M4F Firmware Builder & Pure-Rust .ffw Packager");
                ui.label(
                    RichText::new(
                        "Build any of the 6 RT-950 Pro firmware targets (thumbv7em-none-eabihf) directly from upstream/ferrite, convert ELF → flat .bin → bootloader .btf, and generate all 5 SPI flash parts (FTXT, FLGO, FVTP, FDIC, FAIR airlines.bin) in pure Rust — zero Python required!",
                    )
                    .color(p.sub),
                );
                ui.add_space(10.0);

                egui::Grid::new("fw_build_grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Firmware Target Flavour:");
                        egui::ComboBox::from_id_salt("fw_flavour_cb")
                            .selected_text(self.build_flavour.label())
                            .show_ui(ui, |ui| {
                                for fl in FirmwareFlavour::ALL {
                                    ui.selectable_value(&mut self.build_flavour, fl, fl.label());
                                }
                            });
                        ui.end_row();

                        ui.label("Firmware Workspace:");
                        ui.add(egui::TextEdit::singleline(&mut self.ferrite_dir_input).desired_width(360.0));
                        ui.end_row();

                        ui.label("Pack Build ID / Version:");
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut self.pack_build_id).desired_width(130.0));
                            ui.add(egui::TextEdit::singleline(&mut self.pack_version).desired_width(90.0));
                        });
                        ui.end_row();
                    });

                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    #[cfg(not(target_arch = "wasm32"))]
                    if ui
                        .add_enabled(
                            !busy,
                            theme::primary_button(
                                format!("🔨 Build ARM Cortex-M4F ({})", self.build_flavour.file_stem()),
                                p,
                            ),
                        )
                        .clicked()
                    {
                        actions.build_arm = Some((
                            self.build_flavour,
                            PathBuf::from(self.ferrite_dir_input.trim()),
                        ));
                    }

                    if ui.button("⚙ Generate 5 SPI Flash Parts").clicked() {
                        match generate_spi_parts(self.pack_build_id.trim()) {
                            Ok(parts) => {
                                actions.notice =
                                    Some(format!("Generated {} SPI parts in pure Rust.", parts.len()));
                                self.generated_parts = parts;
                            }
                            Err(e) => actions.error = Some(e),
                        }
                    }

                    if ui
                        .button("🧪 Generate Self-Verified Dev .ffw")
                        .on_hover_text("Create a self-verified dev .ffw archive with real SPI parts to inspect/test")
                        .clicked()
                    {
                        match make_synthetic_dev_ffw(
                            self.pack_build_id.trim(),
                            self.pack_version.trim(),
                            self.build_flavour.kind_slug(),
                        ) {
                            Ok(bytes) => {
                                let sha = sha256_hex(&bytes);
                                self.dev_unsigned = true;
                                self.ffw_name = format!(
                                    "{}-{}-dev.ffw",
                                    self.build_flavour.file_stem(),
                                    self.pack_version.trim()
                                );
                                self.ffw_parsed = Some(inspect_ffw(&bytes, true));
                                self.ffw_bytes = Some(bytes);
                                actions.notice = Some(format!(
                                    "Generated & staged {} (SHA-256 {}…) in Update tab.",
                                    self.ffw_name,
                                    &sha[..12]
                                ));
                            }
                            Err(e) => actions.error = Some(e),
                        }
                    }
                });

                // Display built ARM artifact if present
                let art_opt = self.last_artifact.clone();
                if let Some(art) = art_opt {
                    ui.add_space(12.0);
                    ui.separator();
                    ui.colored_label(
                        p.green,
                        format!(
                            "✓ Built {} — v{} ({}) · Raw {} B · BTF {} B ({} blocks, SHA-256 {}…)",
                            art.flavour.label(),
                            art.version,
                            art.build_id,
                            art.raw_bin.len(),
                            art.btf.len(),
                            art.btf_check.blocks,
                            &art.btf_sha256[..12]
                        ),
                    );
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("💾 Save .btf…").clicked() {
                            actions.save_bytes = Some((
                                format!("{}.btf", art.flavour.file_stem()),
                                "Bootloader Firmware (.btf)",
                                "btf",
                                art.btf.clone(),
                            ));
                        }
                        if let Some(ffw_b) = &art.ffw {
                            if ui.button("💾 Save .ffw…").clicked() {
                                actions.save_bytes = Some((
                                    format!("{}.ffw", art.flavour.file_stem()),
                                    "Ferrite Update Archive (.ffw)",
                                    "ffw",
                                    ffw_b.clone(),
                                ));
                            }
                            if ui.add(theme::primary_button("Load into Update Tab →", p)).clicked() {
                                self.dev_unsigned = true;
                                self.ffw_name = format!("{}.ffw", art.flavour.file_stem());
                                self.ffw_parsed = Some(inspect_ffw(ffw_b, true));
                                self.ffw_bytes = Some(ffw_b.clone());
                                self.sub = FirmwareSubTab::Update;
                            }
                        } else if art.flavour == FirmwareFlavour::Reader
                            && ui.add(theme::primary_button("Load into First-Time Install →", p)).clicked()
                        {
                            self.load_reader_btf("ferrite-reader.btf".into(), art.btf.clone());
                            self.sub = FirmwareSubTab::Install;
                        }
                    });
                }

                // Display generated SPI parts table
                if !self.generated_parts.is_empty() {
                    ui.add_space(10.0);
                    ui.separator();
                    ui.strong("Generated SPI Flash Parts");
                    for pt in &self.generated_parts {
                        ui.horizontal(|ui| {
                            ui.monospace(format!(
                                "{:14} [{}] @ {:#08X}  {:>7} / {:>7} B  sha256={}…",
                                pt.file,
                                pt.magic,
                                pt.addr,
                                pt.data.len(),
                                pt.max_len,
                                &pt.sha256[..14]
                            ));
                            if ui.small_button("Save .bin").clicked() {
                                actions.save_bytes = Some((
                                    pt.file.clone(),
                                    "SPI Flash Part (.bin)",
                                    "bin",
                                    pt.data.clone(),
                                ));
                            }
                        });
                    }
                }
            });
    }
}

/// Decision 477 (UPD-29, BACKUP-7.5): RustPlug reads the radio's battery before writing firmware or stock data.
/// Under 50% it stops unless this is ticked; under 30% it always refuses.
fn battery_go_on_box(ui: &mut egui::Ui, go_on: &mut bool, p: Palette) {
    ui.checkbox(go_on, "Go on with the battery under 50%").on_hover_text(
        "Before writing, RustPlug reads the radio's battery. Under 50% it stops unless this is ticked; under 30% it \
         always refuses: a radio that goes flat part way can be left without working firmware.",
    );
    if *go_on {
        ui.colored_label(p.amber, "Charge the radio to over 50% first if you can.");
    }
}
