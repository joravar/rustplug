//! Virtualized 4,000-channel table, multi-row bulk edit bar, and full right-hand channel inspector.

use std::collections::{BTreeMap, BTreeSet};

use egui::RichText;
use egui_extras::{Column, TableBuilder};
use ferrite_console_core::channels::{ChanView, Position, POWERS};
use rustplug_lint::{apply_fix, FixAction, LintIssue, Severity};

use crate::editor::{BandFilter, ChannelFilter, EditorState, TableRow, TxFilter, ZoneFilter};
use crate::theme::{self, Palette};
use crate::ui::lint::severity_color;

const MODES: [&str; 8] = ["FM", "NFM", "AM", "NAM", "WFM", "USB", "LSB", "CW"];
const STEPS: [&str; 12] = [
    "2.5 kHz", "5 kHz", "6.25 kHz", "8.33 kHz", "10 kHz", "12.5 kHz", "15 kHz", "20 kHz",
    "25 kHz", "30 kHz", "50 kHz", "100 kHz",
];
const SQUELCHES: [&str; 11] = ["Global", "0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
const END_TONES: [&str; 4] = ["Global", "Off", "Beep", "MDC"];
const TAILS: [&str; 3] = ["Global", "Off", "On"];
const COMMON_TONES: [&str; 15] = [
    "off", "67.0", "77.0", "88.5", "91.5", "100.0", "103.5", "107.2", "110.9", "114.8", "123.0",
    "127.3", "131.8", "141.3", "D023N",
];

/// Actions raised by the Channels view for the parent app to process.
#[derive(Default)]
pub struct ChannelUiActions {
    pub dirty: bool,
    pub open_library: bool,
    pub open_chirp_import: bool,
    pub export_chirp: bool,
    pub open_move_modal: bool,
    pub open_renumber_modal: bool,
    pub status: Option<String>,
    pub error: Option<String>,
}

/// Persistent per-session UI state for the Channels tab.
#[derive(Default)]
pub struct ChannelsUiState {
    pub filter: ChannelFilter,
    pub issues_only: bool,
    pub selected: Option<u16>,
    pub checked: BTreeSet<u16>,
    pub last_checked: Option<u16>,
    // The text fields are keyed by channel number *and* the record's value they were filled from, so they refresh when
    // the record changes underneath them (Read, Demo radio, opening a file, undo, bulk edits) and not only when another
    // channel is picked; typing doesn't change the record until Set, so an edit in progress is kept.
    pos_buf_for: Option<(u16, String)>,
    pos_buf: String,
    pos_err: Option<String>,
    tx_buf_for: Option<(u16, String)>,
    tx_buf: String,
    tx_err: Option<String>,
}

impl ChannelsUiState {
    pub fn select_channel(&mut self, num: u16) {
        self.selected = Some(num);
        self.pos_buf_for = None;
        self.pos_err = None;
        self.tx_buf_for = None;
        self.tx_err = None;
    }

    /// Refills the TX and position fields from channel `num` when it is a different channel, or the same channel
    /// whose stored value has changed since the field was filled.
    fn sync_buffers(&mut self, num: u16, ch: &ChanView) {
        let pos = ch.pos.map(|p| p.text()).unwrap_or_default();
        if self.pos_buf_for.as_ref() != Some(&(num, pos.clone())) {
            self.pos_buf = pos.clone();
            self.pos_buf_for = Some((num, pos));
            self.pos_err = None;
        }
        let tx = ch.tx_text();
        if self.tx_buf_for.as_ref() != Some(&(num, tx.clone())) {
            self.tx_buf = tx.clone();
            self.tx_buf_for = Some((num, tx));
            self.tx_err = None;
        }
    }

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        editor: &mut EditorState,
        issues: &[LintIssue],
        p: Palette,
    ) -> ChannelUiActions {
        let mut actions = ChannelUiActions::default();

        // Group channel-level lint issues by channel number for O(1) row lookup.
        let mut by_channel: BTreeMap<u16, Vec<&LintIssue>> = BTreeMap::new();
        for iss in issues {
            if let Some(ch) = iss.channel {
                by_channel.entry(ch).or_default().push(iss);
            }
        }

        // Keep checked set valid against existing channel numbers.
        self.checked
            .retain(|n| editor.table.channels.iter().any(|c| c.number == *n));

        // Right-hand inspector panel
        if let Some(sel_num) = self.selected {
            let sel_issues = by_channel.get(&sel_num).map(|v| v.as_slice()).unwrap_or(&[]);
            self.render_inspector(ctx, editor, sel_num, sel_issues, p, &mut actions);
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                theme::toolbar_frame(p).show(ui, |ui| {
                    self.render_toolbar(ui, editor, by_channel.len(), p, &mut actions);
                });
                if !self.checked.is_empty() {
                    ui.add_space(8.0);
                    self.render_bulk_bar(ui, editor, p, &mut actions);
                }
                ui.add_space(10.0);
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0_f32, p.line))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        self.render_table(ui, editor, &by_channel, p, &mut actions);
                    });
            });

        actions
    }

    fn render_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut EditorState,
        issue_ch_count: usize,
        p: Palette,
        actions: &mut ChannelUiActions,
    ) {
        ui.horizontal_wrapped(|ui| {
            if ui.add(theme::primary_button("+ Add", p)).on_hover_text("Insert a new channel").clicked() {
                let target_zone = match self.filter.zone {
                    ZoneFilter::Index(z) => Some(z),
                    _ => None,
                };
                match editor.add_channel(None, target_zone) {
                    Ok(n) => {
                        self.select_channel(n);
                        actions.dirty = true;
                        actions.status = Some(format!("Added channel #{n}."));
                    }
                    Err(e) => actions.error = Some(e),
                }
            }

            if ui
                .button("📚 Add from Library…")
                .on_hover_text("Add FRS/GMRS/MURS/Marine/NOAA/PMR446 sets, Nearby Airports/Repeaters, or Crossband pairs")
                .clicked()
            {
                actions.open_library = true;
            }

            if ui
                .add_enabled(editor.can_undo(), egui::Button::new("Undo"))
                .on_hover_text("Ctrl+Z")
                .clicked()
                && editor.undo()
            {
                actions.dirty = true;
            }
            if ui
                .add_enabled(editor.can_redo(), egui::Button::new("Redo"))
                .on_hover_text("Ctrl+Shift+Z / Ctrl+Y")
                .clicked()
                && editor.redo()
            {
                actions.dirty = true;
            }

            ui.separator();

            if ui
                .add_enabled(!editor.table.channels.is_empty(), egui::Button::new("Renumber…"))
                .clicked()
            {
                actions.open_renumber_modal = true;
            }
            if ui.button("Import CHIRP…").clicked() {
                actions.open_chirp_import = true;
            }
            if ui
                .add_enabled(!editor.table.channels.is_empty(), egui::Button::new("Export CHIRP…"))
                .clicked()
            {
                actions.export_chirp = true;
            }

            ui.separator();

            ui.add(
                egui::TextEdit::singleline(&mut self.filter.search)
                    .desired_width(160.0)
                    .hint_text("Search name, MHz, #…"),
            );

            egui::ComboBox::from_id_salt("zone_filter_cb")
                .selected_text(match self.filter.zone {
                    ZoneFilter::All => "All zones".to_string(),
                    ZoneFilter::Unzoned => "No zone".to_string(),
                    ZoneFilter::Index(i) => editor
                        .table
                        .zones
                        .get(i as usize)
                        .map(|z| format!("{}: {}", z.number, z.name))
                        .unwrap_or_else(|| format!("Zone {}", i + 1)),
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filter.zone, ZoneFilter::All, "All zones");
                    ui.selectable_value(&mut self.filter.zone, ZoneFilter::Unzoned, "No zone");
                    for (i, z) in editor.table.zones.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.filter.zone,
                            ZoneFilter::Index(i as u16),
                            format!("{}: {}", z.number, z.name),
                        );
                    }
                });

            egui::ComboBox::from_id_salt("band_filter_cb")
                .selected_text(self.filter.band.label())
                .show_ui(ui, |ui| {
                    for b in BandFilter::ALL {
                        ui.selectable_value(&mut self.filter.band, b, b.label());
                    }
                });

            egui::ComboBox::from_id_salt("tx_filter_cb")
                .selected_text(self.filter.tx.label())
                .show_ui(ui, |ui| {
                    for t in [TxFilter::All, TxFilter::TxEnabled, TxFilter::RxOnly] {
                        ui.selectable_value(&mut self.filter.tx, t, t.label());
                    }
                });

            ui.checkbox(&mut self.filter.show_empty, "Show empty slots");
            let iss_lbl = if issue_ch_count > 0 {
                RichText::new(format!("Issues only ({issue_ch_count})")).color(p.amber)
            } else {
                RichText::new("Issues only")
            };
            ui.checkbox(&mut self.issues_only, iss_lbl);
        });
    }

    fn render_bulk_bar(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut EditorState,
        p: Palette,
        actions: &mut ChannelUiActions,
    ) {
        let count = self.checked.len();
        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("{count} selected:"));

                if ui.button("Move to…").clicked() {
                    actions.open_move_modal = true;
                }

                // Bulk Zone menu
                let zone_choices: Vec<(u16, String)> = editor
                    .table
                    .zones
                    .iter()
                    .enumerate()
                    .map(|(i, z)| (i as u16, format!("{}: {}", z.number, z.name)))
                    .collect();
                let mut set_zone_to: Option<Option<u16>> = None;
                ui.menu_button("Set Zone ▾", |ui| {
                    if ui.button("No zone").clicked() {
                        set_zone_to = Some(None);
                        ui.close_menu();
                    }
                    for (zi, lbl) in &zone_choices {
                        if ui.button(lbl).clicked() {
                            set_zone_to = Some(Some(*zi));
                            ui.close_menu();
                        }
                    }
                });
                if let Some(target_zone) = set_zone_to {
                    editor.bulk_edit(&self.checked, |c| c.zone = target_zone);
                    actions.dirty = true;
                }

                // Bulk Power menu
                ui.menu_button("Power ▾", |ui| {
                    for p in POWERS {
                        if ui.button(p).clicked() {
                            editor.bulk_edit(&self.checked, |c| c.power = p.into());
                            actions.dirty = true;
                            ui.close_menu();
                        }
                    }
                });

                // Bulk Mode menu
                ui.menu_button("Mode ▾", |ui| {
                    for m in MODES {
                        if ui.button(m).clicked() {
                            editor.bulk_edit(&self.checked, |c| c.mode = m.into());
                            actions.dirty = true;
                            ui.close_menu();
                        }
                    }
                });

                // Bulk Flags
                ui.menu_button("Flags ▾", |ui| {
                    if ui.button("Set RX Only").clicked() {
                        editor.bulk_edit(&self.checked, |c| c.rx_only = true);
                        actions.dirty = true;
                        ui.close_menu();
                    }
                    if ui.button("Allow TX (clear RX Only)").clicked() {
                        editor.bulk_edit(&self.checked, |c| c.rx_only = false);
                        actions.dirty = true;
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Set Scan Skip").clicked() {
                        editor.bulk_edit(&self.checked, |c| c.skip = true);
                        actions.dirty = true;
                        ui.close_menu();
                    }
                    if ui.button("Clear Scan Skip").clicked() {
                        editor.bulk_edit(&self.checked, |c| c.skip = false);
                        actions.dirty = true;
                        ui.close_menu();
                    }
                });

                if ui.add(theme::danger_button("Delete", p)).clicked() {
                    let removed = editor.delete_channels(&self.checked);
                    self.checked.clear();
                    if let Some(sel) = self.selected {
                        if !editor.table.channels.iter().any(|c| c.number == sel) {
                            self.selected = editor.table.channels.first().map(|c| c.number);
                        }
                    }
                    actions.dirty = true;
                    actions.status = Some(format!("Deleted {removed} channel(s) (Undo with Ctrl+Z)."));
                }

                if ui.button("Clear selection").clicked() {
                    self.checked.clear();
                }
            });
        });
    }

    fn render_table(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut EditorState,
        by_channel: &BTreeMap<u16, Vec<&LintIssue>>,
        p: Palette,
        actions: &mut ChannelUiActions,
    ) {
        if editor.table.channels.is_empty() && !self.filter.show_empty {
            ui.centered_and_justified(|ui| {
                ui.label("No channels loaded. Connect your RT-950 Pro, click \"Demo Radio\", \"+ Add\", or \"Import CHIRP…\".");
            });
            return;
        }

        let mut rows = editor.build_rows(&self.filter);
        if self.issues_only {
            rows.retain(|r| match *r {
                TableRow::Channel(i) => by_channel.contains_key(&editor.table.channels[i].number),
                TableRow::Gap(_, _) => false,
            });
        }
        let visible_nums: Vec<u16> = rows
            .iter()
            .filter_map(|r| match *r {
                TableRow::Channel(i) => Some(editor.table.channels[i].number),
                TableRow::Gap(_, _) => None,
            })
            .collect();

        let all_visible_checked = !visible_nums.is_empty()
            && visible_nums.iter().all(|n| self.checked.contains(n));

        let mut pending_insert: Option<u16> = None;
        let mut pending_nudge: Option<(u16, i32)> = None;
        let shift_held = ui.input(|i| i.modifiers.shift);
        let row_height = 24.0;

        TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(28.0)) // checkbox
            .column(Column::exact(52.0)) // #
            .column(Column::exact(46.0)) // order nudge
            .column(Column::initial(170.0).at_least(100.0)) // Name
            .column(Column::exact(96.0)) // RX
            .column(Column::exact(100.0)) // TX / Shift
            .column(Column::exact(52.0)) // Mode
            .column(Column::exact(74.0)) // TX Tone
            .column(Column::exact(54.0)) // Power
            .column(Column::remainder().at_least(90.0)) // Zone
            .header(26.0, |mut header| {
                header.col(|ui| {
                    let mut all = all_visible_checked;
                    if ui.checkbox(&mut all, "").on_hover_text("Select / deselect all visible").changed() {
                        if all {
                            for &n in &visible_nums {
                                self.checked.insert(n);
                            }
                        } else {
                            for &n in &visible_nums {
                                self.checked.remove(&n);
                            }
                        }
                    }
                });
                for title in ["#", "Move", "Name", "RX MHz", "Shift / TX", "Mode", "TX Tone", "Power", "Zone"] {
                    header.col(|ui| {
                        ui.strong(title);
                    });
                }
            })
            .body(|body| {
                // O(1) virtualized rows: only visible rows are executed even at 4,000+ rows.
                body.rows(row_height, rows.len(), |mut row| {
                    match rows[row.index()] {
                        TableRow::Gap(a, b) => {
                            row.col(|_| {});
                            row.col(|ui| {
                                let txt = if a == b { format!("{a}") } else { format!("{a}–{b}") };
                                ui.label(RichText::new(txt).weak().small());
                            });
                            row.col(|_| {});
                            row.col(|ui| {
                                let label = if a == b {
                                    format!("Empty slot #{a}")
                                } else {
                                    format!("Empty #{a}–#{b} ({} free)", b - a + 1)
                                };
                                if ui.small_button(format!("+ {label}")).clicked() {
                                    pending_insert = Some(a);
                                }
                            });
                            for _ in 0..6 {
                                row.col(|_| {});
                            }
                        }
                        TableRow::Channel(idx) => {
                            let ch = &editor.table.channels[idx];
                            let num = ch.number;
                            let is_selected = self.selected == Some(num);
                            let mut is_checked = self.checked.contains(&num);
                            row.set_selected(is_selected);

                            row.col(|ui| {
                                if ui.checkbox(&mut is_checked, "").changed() {
                                    if shift_held {
                                        if let Some(prev) = self.last_checked {
                                            let (lo, hi) = (prev.min(num), prev.max(num));
                                            for &vn in &visible_nums {
                                                if (lo..=hi).contains(&vn) {
                                                    if is_checked {
                                                        self.checked.insert(vn);
                                                    } else {
                                                        self.checked.remove(&vn);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if is_checked {
                                        self.checked.insert(num);
                                    } else {
                                        self.checked.remove(&num);
                                    }
                                    self.last_checked = Some(num);
                                }
                            });

                            let mut clicked = false;
                            row.col(|ui| {
                                let num_lbl = if editor.home == Some(num) {
                                    format!("{num}★")
                                } else {
                                    num.to_string()
                                };
                                clicked |= ui.selectable_label(is_selected, num_lbl).clicked();
                            });
                            row.col(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                if ui.small_button("▲").on_hover_text("Move up").clicked() {
                                    pending_nudge = Some((num, -1));
                                }
                                if ui.small_button("▼").on_hover_text("Move down").clicked() {
                                    pending_nudge = Some((num, 1));
                                }
                            });
                            row.col(|ui| {
                                if let Some(ch_issues) = by_channel.get(&num) {
                                    let worst = ch_issues.iter().map(|i| i.severity).min().unwrap_or(Severity::Info);
                                    let marker = match worst {
                                        Severity::Error => "[E]",
                                        Severity::Warning => "[W]",
                                        Severity::Info => "[i]",
                                    };
                                    let tip = ch_issues
                                        .iter()
                                        .map(|i| format!("[{}] {}", i.code, i.message))
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    ui.colored_label(severity_color(worst, p), marker).on_hover_text(tip);
                                }
                                let mut name = ch.name.clone();
                                if ch.rx_only {
                                    name.push_str(" [RX]");
                                }
                                if ch.priority {
                                    name.push_str(" [P]");
                                }
                                if ch.skip {
                                    name.push_str(" [S]");
                                }
                                if ch.pos.is_some() {
                                    name.push_str(" @");
                                }
                                clicked |= ui.selectable_label(is_selected, name).clicked();
                            });
                            row.col(|ui| {
                                ui.monospace(&ch.rx);
                            });
                            row.col(|ui| {
                                let shift = ch.shift_text();
                                let display = if !shift.is_empty() {
                                    shift
                                } else if ch.duplex.eq_ignore_ascii_case("split") {
                                    ch.offset.clone()
                                } else {
                                    "—".into()
                                };
                                ui.monospace(display);
                            });
                            row.col(|ui| {
                                ui.label(&ch.mode);
                            });
                            row.col(|ui| {
                                ui.label(&ch.tx_tone);
                            });
                            row.col(|ui| {
                                ui.label(&ch.power);
                            });
                            row.col(|ui| {
                                let zname = ch
                                    .zone
                                    .and_then(|zi| editor.table.zones.get(zi as usize))
                                    .map(|z| z.name.as_str())
                                    .unwrap_or("—");
                                ui.label(zname);
                            });

                            if clicked {
                                self.select_channel(num);
                            }
                        }
                    }
                });
            });

        if let Some(at) = pending_insert {
            match editor.add_channel(Some(at), None) {
                Ok(n) => {
                    self.select_channel(n);
                    actions.dirty = true;
                    actions.status = Some(format!("Inserted channel #{n}."));
                }
                Err(e) => actions.error = Some(e),
            }
        }
        if let Some((num, delta)) = pending_nudge {
            match editor.nudge_channel(num, delta) {
                Ok(new_num) => {
                    if self.selected == Some(num) {
                        self.select_channel(new_num);
                    }
                    actions.dirty = true;
                }
                Err(e) => actions.error = Some(e),
            }
        }
    }

    fn render_inspector(
        &mut self,
        ctx: &egui::Context,
        editor: &mut EditorState,
        sel_num: u16,
        sel_issues: &[&LintIssue],
        p: Palette,
        actions: &mut ChannelUiActions,
    ) {
        let Some(pos_idx) = editor.table.channels.iter().position(|c| c.number == sel_num) else {
            return;
        };

        let mut edited = editor.table.channels[pos_idx].clone();
        let mut changed = false;
        let mut req_dup = false;
        let mut req_del = false;
        let mut req_fix: Option<FixAction> = None;

        self.sync_buffers(sel_num, &edited);

        let zones: Vec<(u16, String)> = editor
            .table
            .zones
            .iter()
            .enumerate()
            .map(|(i, z)| (i as u16, format!("{}: {}", z.number, z.name)))
            .collect();

        egui::SidePanel::right("channel_inspector")
            .resizable(true)
            .default_width(340.0)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0_f32, p.line))
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(format!("Channel #{sel_num}"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button(RichText::new("Delete").color(p.red)).clicked() {
                            req_del = true;
                        }
                        if ui.small_button("Duplicate").clicked() {
                            req_dup = true;
                        }
                    });
                });

                // Live Ferrite validation check
                match edited.channel() {
                    Ok(_) => ui.colored_label(p.green, "✓ Valid radio record"),
                    Err(e) => ui.colored_label(p.red, format!("⚠ {e}")),
                };

                // Inline lint issues for this channel with 1-click fix buttons
                if !sel_issues.is_empty() {
                    ui.add_space(4.0);
                    for iss in sel_issues {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(severity_color(iss.severity, p), format!("[{}]", iss.code));
                            ui.label(RichText::new(&iss.message).small());
                            if let Some(fix) = &iss.fix {
                                if ui.small_button(fix.label()).clicked() {
                                    req_fix = Some(fix.clone());
                                }
                            }
                        });
                    }
                }

                ui.separator();

                egui::ScrollArea::vertical().show(ui, |ui| {
                    egui::Grid::new("chan_inspector_grid")
                        .num_columns(2)
                        .spacing([8.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Name (max 16)");
                            if ui.text_edit_singleline(&mut edited.name).changed() {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("RX (MHz)");
                            if ui.text_edit_singleline(&mut edited.rx).changed() {
                                self.tx_buf = edited.tx_text();
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("TX (MHz)");
                            ui.horizontal(|ui| {
                                let resp = ui.add(egui::TextEdit::singleline(&mut self.tx_buf).desired_width(110.0));
                                if (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                    || ui.small_button("Set").clicked()
                                {
                                    match edited.with_tx(&self.tx_buf) {
                                        Ok(next) => {
                                            edited = next;
                                            self.tx_buf = edited.tx_text();
                                            self.tx_err = None;
                                            changed = true;
                                        }
                                        Err(e) => self.tx_err = Some(e),
                                    }
                                }
                            });
                            ui.end_row();

                            if let Some(err) = &self.tx_err {
                                ui.label("");
                                ui.colored_label(p.red, err);
                                ui.end_row();
                            }

                            ui.label("Quick Shift");
                            // Two explicit rows (a wrapped row inside the grid overlapped the Mode row below it).
                            ui.vertical(|ui| {
                                for row in [
                                    &[("Simplex", ""), ("-600k", "-600k"), ("+600k", "+600k")][..],
                                    &[("-5M", "-5M"), ("+5M", "+5M")][..],
                                ] {
                                    ui.horizontal(|ui| {
                                        for &(lbl, shift) in row {
                                            if ui.small_button(lbl).clicked() {
                                                if let Ok(next) = edited.with_shift(shift) {
                                                    edited = next;
                                                    self.tx_buf = edited.tx_text();
                                                    self.tx_err = None;
                                                    changed = true;
                                                }
                                            }
                                        }
                                    });
                                }
                            });
                            ui.end_row();

                            ui.label("Mode");
                            egui::ComboBox::from_id_salt("insp_mode")
                                .selected_text(&edited.mode)
                                .show_ui(ui, |ui| {
                                    for m in MODES {
                                        if ui.selectable_value(&mut edited.mode, m.into(), m).changed() {
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label("TX Tone");
                            ui.horizontal(|ui| {
                                if ui.add(egui::TextEdit::singleline(&mut edited.tx_tone).desired_width(82.0)).changed() {
                                    changed = true;
                                }
                                ui.menu_button("▾", |ui| {
                                    for t in COMMON_TONES {
                                        if ui.button(t).clicked() {
                                            edited.tx_tone = t.into();
                                            changed = true;
                                            ui.close_menu();
                                        }
                                    }
                                });
                            });
                            ui.end_row();

                            ui.label("RX Tone");
                            ui.horizontal(|ui| {
                                if ui.add(egui::TextEdit::singleline(&mut edited.rx_tone).desired_width(82.0)).changed() {
                                    changed = true;
                                }
                                ui.menu_button("▾", |ui| {
                                    for t in COMMON_TONES {
                                        if ui.button(t).clicked() {
                                            edited.rx_tone = t.into();
                                            changed = true;
                                            ui.close_menu();
                                        }
                                    }
                                });
                            });
                            ui.end_row();

                            ui.label("Power");
                            egui::ComboBox::from_id_salt("insp_power")
                                .selected_text(&edited.power)
                                .show_ui(ui, |ui| {
                                    for p in POWERS {
                                        if ui.selectable_value(&mut edited.power, p.into(), p).changed() {
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label("Step");
                            egui::ComboBox::from_id_salt("insp_step")
                                .selected_text(&edited.step)
                                .show_ui(ui, |ui| {
                                    for s in STEPS {
                                        if ui.selectable_value(&mut edited.step, s.into(), s).changed() {
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label("Squelch");
                            egui::ComboBox::from_id_salt("insp_sq")
                                .selected_text(&edited.squelch)
                                .show_ui(ui, |ui| {
                                    for s in SQUELCHES {
                                        if ui.selectable_value(&mut edited.squelch, s.into(), s).changed() {
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label("Zone");
                            let cur_zone_text = edited
                                .zone
                                .and_then(|zi| zones.iter().find(|(i, _)| *i == zi).map(|(_, l)| l.clone()))
                                .unwrap_or_else(|| "No zone".into());
                            egui::ComboBox::from_id_salt("insp_zone")
                                .selected_text(cur_zone_text)
                                .show_ui(ui, |ui| {
                                    if ui.selectable_value(&mut edited.zone, None, "No zone").changed() {
                                        changed = true;
                                    }
                                    for (zi, lbl) in &zones {
                                        if ui.selectable_value(&mut edited.zone, Some(*zi), lbl).changed() {
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label("End Tone");
                            egui::ComboBox::from_id_salt("insp_end_tone")
                                .selected_text(&edited.end_tone)
                                .show_ui(ui, |ui| {
                                    for e in END_TONES {
                                        if ui.selectable_value(&mut edited.end_tone, e.into(), e).changed() {
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label("Tail");
                            egui::ComboBox::from_id_salt("insp_tail")
                                .selected_text(&edited.tail)
                                .show_ui(ui, |ui| {
                                    for t in TAILS {
                                        if ui.selectable_value(&mut edited.tail, t.into(), t).changed() {
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label("Position");
                            ui.horizontal(|ui| {
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.pos_buf)
                                        .desired_width(130.0)
                                        .hint_text("lat, lon or FN25dk"),
                                );
                                if (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                    || ui.small_button("Set").clicked()
                                {
                                    match Position::parse(&self.pos_buf) {
                                        Ok(pos) => {
                                            edited.pos = pos;
                                            self.pos_buf = pos.map(|p| p.text()).unwrap_or_default();
                                            self.pos_err = None;
                                            changed = true;
                                        }
                                        Err(e) => self.pos_err = Some(e),
                                    }
                                }
                            });
                            ui.end_row();

                            if let Some(pos) = edited.pos {
                                ui.label("Grid");
                                ui.label(RichText::new(pos.grid()).monospace().color(p.sub));
                                ui.end_row();
                            }
                            if let Some(err) = &self.pos_err {
                                ui.label("");
                                ui.colored_label(p.red, err);
                                ui.end_row();
                            }
                        });

                    ui.separator();
                    ui.label(RichText::new("Flags").strong());
                    changed |= ui.checkbox(&mut edited.rx_only, "RX Only (disable TX)").changed();
                    changed |= ui.checkbox(&mut edited.skip, "Skip during scan").changed();
                    changed |= ui.checkbox(&mut edited.priority, "Priority channel").changed();
                    changed |= ui.checkbox(&mut edited.busy, "Busy channel lockout").changed();
                    changed |= ui.checkbox(&mut edited.reverse, "Reverse TX/RX").changed();
                    changed |= ui.checkbox(&mut edited.aprs, "APRS channel").changed();
                    changed |= ui.checkbox(&mut edited.hidden, "Hidden").changed();
                });
            });

        if let Some(fix) = req_fix {
            let lbl = fix.label();
            editor.push_undo();
            if apply_fix(&mut editor.table, &mut editor.home, &fix) {
                actions.dirty = true;
                actions.status = Some(format!("Applied fix: {lbl} (Ctrl+Z to undo)."));
            }
        } else if changed {
            editor.push_undo();
            editor.table.channels[pos_idx] = edited;
            actions.dirty = true;
        }
        if req_dup {
            match editor.duplicate_channel(sel_num) {
                Ok(n) => {
                    self.select_channel(n);
                    actions.dirty = true;
                    actions.status = Some(format!("Duplicated #{sel_num} → #{n}."));
                }
                Err(e) => actions.error = Some(e),
            }
        }
        if req_del {
            let mut set = BTreeSet::new();
            set.insert(sel_num);
            editor.delete_channels(&set);
            self.selected = editor.table.channels.first().map(|c| c.number);
            actions.dirty = true;
            actions.status = Some(format!("Deleted channel #{sel_num} (Ctrl+Z to undo)."));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_fields_follow_a_new_table_with_the_same_channel_selected() {
        let mut ui = ChannelsUiState::default();
        let old = ChanView::new(1, 29_600_000);
        ui.select_channel(1);
        ui.sync_buffers(1, &old);
        assert_eq!(ui.tx_buf, old.tx_text());

        // Typing is kept while the record is unchanged...
        ui.tx_buf = "29.7".into();
        ui.sync_buffers(1, &old);
        assert_eq!(ui.tx_buf, "29.7");

        // ...but a new table (Read, Demo radio, a file) with channel 1 still selected refills it.
        let new = ChanView::new(1, 146_520_000);
        ui.sync_buffers(1, &new);
        assert_eq!(ui.tx_buf, new.tx_text());
        assert_ne!(ui.tx_buf, old.tx_text());
    }
}
