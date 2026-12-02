//! Codeplugs tab: Side-by-side `.ferrite` Diff & Selective Merge + Modular Zone Packs library.

use egui::RichText;
use egui_extras::{Column, TableBuilder};
use rustplug_codeplug::{
    apply_selective_merge, compare_sets, extract_zone_pack, install_zone_pack, CodeplugArchive,
    CodeplugDiff, DiffKind, MatchMode, MergeDecision, ZonePack,
};

use crate::editor::EditorState;
use crate::theme::{self, Palette};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SubView {
    DiffMerge,
    ZonePacks,
}

#[derive(Default)]
pub struct CodeplugUiActions {
    pub dirty: bool,
    pub pick_incoming_codeplug: bool,
    pub pick_zone_pack: bool,
    pub export_zone_pack: Option<ZonePack>,
    pub packs_changed: bool,
    pub status: Option<String>,
    pub error: Option<String>,
}

pub struct CodeplugUiState {
    sub: SubView,
    incoming_label: String,
    incoming: Option<CodeplugArchive>,
    match_mode: MatchMode,
    hide_identical: bool,
    diff: Option<CodeplugDiff>,
    take_presets: bool,
    take_settings: bool,

    // Zone Packs
    pub packs: Vec<ZonePack>,
    pack_zone_idx: usize,
    pack_desc: String,
}

impl Default for CodeplugUiState {
    fn default() -> Self {
        Self {
            sub: SubView::DiffMerge,
            incoming_label: String::new(),
            incoming: None,
            match_mode: MatchMode::SemanticRf,
            hide_identical: true,
            diff: None,
            take_presets: false,
            take_settings: false,
            packs: Vec::new(),
            pack_zone_idx: 0,
            pack_desc: String::new(),
        }
    }
}

impl CodeplugUiState {
    pub fn set_incoming(&mut self, label: String, archive: CodeplugArchive, current: &EditorState) {
        self.incoming_label = label;
        self.take_presets = false;
        self.take_settings = false;
        self.diff = archive
            .channels
            .as_ref()
            .map(|inc_set| compare_sets(&current.table, inc_set, self.match_mode));
        self.incoming = Some(archive);
        self.sub = SubView::DiffMerge;
    }

    pub fn recompute_diff(&mut self, current: &EditorState) {
        self.diff = self
            .incoming
            .as_ref()
            .and_then(|a| a.channels.as_ref())
            .map(|inc_set| compare_sets(&current.table, inc_set, self.match_mode));
    }

    pub fn render(&mut self, ctx: &egui::Context, editor: &mut EditorState, p: Palette) -> CodeplugUiActions {
        let mut actions = CodeplugUiActions::default();

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if theme::sub_tab_button(ui, "Diff & Selective Merge", self.sub == SubView::DiffMerge, p) {
                        self.sub = SubView::DiffMerge;
                    }
                    let zp_lbl = format!("Modular Zone Packs ({})", self.packs.len());
                    if theme::sub_tab_button(ui, &zp_lbl, self.sub == SubView::ZonePacks, p) {
                        self.sub = SubView::ZonePacks;
                    }
                });
                ui.separator();
                ui.add_space(6.0);

                match self.sub {
                    SubView::DiffMerge => self.render_diff_merge(ui, editor, p, &mut actions),
                    SubView::ZonePacks => self.render_zone_packs(ui, editor, p, &mut actions),
                }
            });

        actions
    }

    fn render_diff_merge(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut EditorState,
        p: Palette,
        actions: &mut CodeplugUiActions,
    ) {
        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.add(theme::primary_button("Load Incoming .ferrite…", p)).clicked() {
                    actions.pick_incoming_codeplug = true;
                }
                if ui
                    .add_enabled(!editor.base.channels.is_empty(), egui::Button::new("Compare vs Radio Baseline"))
                    .clicked()
                {
                    let arc = CodeplugArchive::from_editor(
                        Some(editor.base.clone()),
                        Some(editor.base_presets.clone()),
                        editor.base_settings.clone(),
                        Default::default(),
                        String::new(),
                    );
                    self.set_incoming("Radio Baseline (last read)".into(), arc, editor);
                }

                ui.separator();

                let mut mode_changed = false;
                egui::ComboBox::from_id_salt("diff_mode_cb")
                    .selected_text(self.match_mode.label())
                    .show_ui(ui, |ui| {
                        for m in [MatchMode::SemanticRf, MatchMode::BySlot] {
                            if ui.selectable_value(&mut self.match_mode, m, m.label()).changed() {
                                mode_changed = true;
                            }
                        }
                    });
                if mode_changed {
                    self.recompute_diff(editor);
                }

                ui.checkbox(&mut self.hide_identical, "Hide identical");
            });
        });

        let Some(archive) = &self.incoming else {
            ui.add_space(20.0);
            ui.centered_and_justified(|ui| {
                ui.label(
                    "Load an incoming .ferrite codeplug file (or click Compare vs Radio Baseline) \
                     to inspect differences side-by-side and cherry-pick channels, zones, presets, or settings.",
                );
            });
            return;
        };

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("Incoming: {}", self.incoming_label));
            if let Some(call) = &archive.manifest.radio.callsign {
                ui.label(RichText::new(format!("({call})")).weak());
            }
            if let Some(d) = &self.diff {
                ui.separator();
                ui.colored_label(p.amber, format!("{} modified", d.modified));
                ui.colored_label(p.green, format!("{} incoming-only", d.only_incoming));
                ui.colored_label(p.blue, format!("{} current-only", d.only_current));
                if d.renumbered > 0 {
                    ui.colored_label(p.violet, format!("{} moved slot", d.renumbered));
                }
                ui.label(RichText::new(format!("{} same", d.identical)).color(p.sub));
            }
        });

        // Batch decision toolbar + non-channel parts toggles
        let mut apply_merge_clicked = false;
        let mut selected_merge_ops = 0usize;

        if let Some(diff) = &mut self.diff {
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("Append All New to Free Slots").clicked() {
                    for r in &mut diff.rows {
                        if r.kind == DiffKind::OnlyIncoming {
                            r.decision = MergeDecision::AppendFree;
                        }
                    }
                }
                if ui.small_button("Take All Modified").clicked() {
                    for r in &mut diff.rows {
                        if r.kind == DiffKind::Modified {
                            r.decision = MergeDecision::TakeIncoming;
                        }
                    }
                }
                if ui.small_button("Keep All Current").clicked() {
                    for r in &mut diff.rows {
                        r.decision = MergeDecision::KeepCurrent;
                    }
                }

                if archive.presets.is_some() {
                    ui.separator();
                    ui.checkbox(&mut self.take_presets, "Also import Range Presets");
                }
                if archive.settings.is_some() {
                    ui.checkbox(&mut self.take_settings, "Also import Radio Settings");
                }

                selected_merge_ops = diff
                    .rows
                    .iter()
                    .filter(|r| r.decision != MergeDecision::KeepCurrent)
                    .count();
                let total_actions =
                    selected_merge_ops + usize::from(self.take_presets) + usize::from(self.take_settings);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let lbl = if total_actions > 0 {
                        format!("Apply Merge ({total_actions}) — Undoable")
                    } else {
                        "Apply Merge".into()
                    };
                    if ui
                        .add_enabled(total_actions > 0, egui::Button::new(lbl))
                        .clicked()
                    {
                        apply_merge_clicked = true;
                    }
                });
            });

            ui.separator();

            let visible_indices: Vec<usize> = diff
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| !self.hide_identical || r.kind != DiffKind::Identical)
                .map(|(i, _)| i)
                .collect();

            if visible_indices.is_empty() {
                ui.label("No differences found between current table and incoming codeplug.");
            } else {
                TableBuilder::new(ui)
                    .striped(true)
                    .resizable(true)
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .column(Column::exact(94.0)) // Kind
                    .column(Column::initial(220.0).at_least(140.0)) // Current
                    .column(Column::initial(220.0).at_least(140.0)) // Incoming
                    .column(Column::initial(150.0).at_least(90.0)) // Changed fields
                    .column(Column::remainder().at_least(170.0)) // Decision
                    .header(24.0, |mut header| {
                        for title in ["Status", "Current Table", "Incoming File", "Diff", "Merge Action"] {
                            header.col(|ui| {
                                ui.strong(title);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(26.0, visible_indices.len(), |mut row| {
                            let r = &mut diff.rows[visible_indices[row.index()]];
                            let color = match r.kind {
                                DiffKind::Modified => p.amber,
                                DiffKind::OnlyIncoming => p.green,
                                DiffKind::OnlyCurrent => p.blue,
                                DiffKind::RenumberedOnly => p.violet,
                                DiffKind::Identical => p.dim,
                            };

                            row.col(|ui| {
                                ui.colored_label(color, r.kind.label());
                            });
                            row.col(|ui| {
                                if let Some(c) = &r.current {
                                    ui.label(format!("#{} {} · {}", c.number, c.name, c.rx));
                                } else {
                                    ui.label(RichText::new("—").weak());
                                }
                            });
                            row.col(|ui| {
                                if let Some(c) = &r.incoming {
                                    ui.label(format!("#{} {} · {}", c.number, c.name, c.rx));
                                } else {
                                    ui.label(RichText::new("—").weak());
                                }
                            });
                            row.col(|ui| {
                                if !r.changed_fields.is_empty() {
                                    ui.label(RichText::new(r.changed_fields.join(", ")).small().weak());
                                } else if r.kind == DiffKind::RenumberedOnly {
                                    ui.label(RichText::new("slot #").small().weak());
                                }
                            });
                            row.col(|ui| {
                                if r.incoming.is_some() {
                                    ui.selectable_value(&mut r.decision, MergeDecision::KeepCurrent, "Keep");
                                    ui.selectable_value(&mut r.decision, MergeDecision::TakeIncoming, "Take");
                                    ui.selectable_value(&mut r.decision, MergeDecision::AppendFree, "Append");
                                } else {
                                    ui.label(RichText::new("Keep").weak());
                                }
                            });
                        });
                    });
            }
        }

        if apply_merge_clicked {
            let mut summary_parts = Vec::new();
            let mut changed_any = false;

            if let (Some(archive), Some(diff)) = (&self.incoming, &self.diff) {
                if selected_merge_ops > 0 {
                    if let Some(inc_set) = &archive.channels {
                        match apply_selective_merge(&editor.table, inc_set, &diff.rows) {
                            Ok((merged, rep)) => {
                                editor.push_undo();
                                editor.table = merged;
                                changed_any = true;
                                summary_parts.push(format!(
                                    "{} taken, {} appended, {} new zone(s)",
                                    rep.taken, rep.appended, rep.zones_created
                                ));
                            }
                            Err(e) => {
                                actions.error = Some(e.to_string());
                                return;
                            }
                        }
                    }
                }
                if self.take_presets {
                    if let Some(p) = &archive.presets {
                        if !changed_any {
                            editor.push_undo();
                        }
                        editor.presets = p.clone();
                        changed_any = true;
                        summary_parts.push(format!("{} preset(s)", p.len()));
                    }
                }
                if self.take_settings {
                    if let Some(s) = &archive.settings {
                        editor.settings = Some(s.clone());
                        changed_any = true;
                        summary_parts.push("radio settings".into());
                    }
                }
            }

            if changed_any {
                self.recompute_diff(editor);
                actions.dirty = true;
                actions.status = Some(format!(
                    "Merged {} (Ctrl+Z to undo).",
                    summary_parts.join(" · ")
                ));
            }
        }
    }

    fn render_zone_packs(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut EditorState,
        p: Palette,
        actions: &mut CodeplugUiActions,
    ) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Import Pack File (.json)…").clicked() {
                actions.pick_zone_pack = true;
            }
        });
        ui.add_space(6.0);

        // Create a new pack from an existing zone in the editor
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong("Save a Zone from Current Table as a Reusable Pack");
            if editor.table.zones.is_empty() {
                ui.label("No zones available in the current table yet.");
            } else {
                if self.pack_zone_idx >= editor.table.zones.len() {
                    self.pack_zone_idx = 0;
                }
                ui.horizontal_wrapped(|ui| {
                    let cur_z = &editor.table.zones[self.pack_zone_idx];
                    egui::ComboBox::from_id_salt("pack_zone_pick")
                        .selected_text(format!("{}: {}", cur_z.number, cur_z.name))
                        .show_ui(ui, |ui| {
                            for (i, z) in editor.table.zones.iter().enumerate() {
                                ui.selectable_value(
                                    &mut self.pack_zone_idx,
                                    i,
                                    format!("{}: {}", z.number, z.name),
                                );
                            }
                        });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.pack_desc)
                            .desired_width(240.0)
                            .hint_text("Optional note (e.g. Home repeaters, Road trip)…"),
                    );
                    if ui.button("Save to Pack Library").clicked() {
                        match extract_zone_pack(&editor.table, self.pack_zone_idx, &self.pack_desc) {
                            Ok(pack) => {
                                let name = pack.name.clone();
                                let cnt = pack.channels.len();
                                self.packs.push(pack);
                                self.pack_desc.clear();
                                actions.packs_changed = true;
                                actions.status = Some(format!("Saved Zone Pack {name:?} ({cnt} channels)."));
                            }
                            Err(e) => actions.error = Some(e.to_string()),
                        }
                    }
                });
            }
        });

        ui.add_space(8.0);
        ui.separator();

        if self.packs.is_empty() {
            ui.label("No saved Zone Packs yet. Save a zone above or import a .json pack file.");
            return;
        }

        let mut install_idx: Option<usize> = None;
        let mut export_idx: Option<usize> = None;
        let mut delete_idx: Option<usize> = None;

        egui::ScrollArea::vertical().show(ui, |ui| {
            for (i, pack) in self.packs.iter().enumerate() {
                theme::toolbar_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&pack.name);
                        ui.label(RichText::new(format!("({} channels)", pack.channels.len())).color(p.sub));
                        if !pack.description.is_empty() {
                            ui.label("—");
                            ui.label(&pack.description);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button(RichText::new("Delete").color(p.red))
                                .clicked()
                            {
                                delete_idx = Some(i);
                            }
                            if ui.small_button("Export .json").clicked() {
                                export_idx = Some(i);
                            }
                            if ui.add(theme::primary_button("Install into Codeplug", p)).clicked() {
                                install_idx = Some(i);
                            }
                        });
                    });
                });
                ui.add_space(4.0);
            }
        });

        if let Some(i) = install_idx {
            let pack = &self.packs[i];
            match install_zone_pack(&editor.table, pack) {
                Ok((next, added)) => {
                    editor.push_undo();
                    editor.table = next;
                    actions.dirty = true;
                    actions.status = Some(format!(
                        "Installed Zone Pack {:?} ({added} channels placed in free slots — Ctrl+Z to undo).",
                        pack.name
                    ));
                }
                Err(e) => actions.error = Some(e.to_string()),
            }
        }
        if let Some(i) = export_idx {
            actions.export_zone_pack = Some(self.packs[i].clone());
        }
        if let Some(i) = delete_idx {
            self.packs.remove(i);
            actions.packs_changed = true;
        }
    }
}
