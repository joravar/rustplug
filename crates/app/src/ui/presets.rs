//! Range Presets editor (MENU 0 1 4): up to 16 scan ranges + per-preset skipped frequency lists.

use egui::RichText;
use ferrite_console_core::channels::{mhz_text, RESUMES};
use ferrite_console_core::presets::{self, MAX_PRESETS};

use crate::editor::EditorState;
use crate::theme::{self, Palette};

const PRESET_MODES: [&str; 4] = ["FM", "NFM", "AM", "NAM"];
const PRESET_STEPS: [&str; 12] = [
    "2.5 kHz", "5 kHz", "6.25 kHz", "8.33 kHz", "10 kHz", "12.5 kHz", "15 kHz", "20 kHz",
    "25 kHz", "30 kHz", "50 kHz", "100 kHz",
];

#[derive(Default)]
pub struct PresetsUiActions {
    pub dirty: bool,
    pub request_write_presets: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct PresetsUiState {
    selected: Option<usize>,
    new_name: String,
    new_skip: String,
}

impl PresetsUiState {
    pub fn render(
        &mut self,
        ctx: &egui::Context,
        editor: &mut EditorState,
        connected: bool,
        busy: bool,
        p: Palette,
    ) -> PresetsUiActions {
        let mut actions = PresetsUiActions::default();

        if let Some(sel) = self.selected {
            if sel >= editor.presets.len() {
                self.selected = editor.presets.first().map(|_| 0);
            }
        } else if !editor.presets.is_empty() {
            self.selected = Some(0);
        }

        let pending = editor.pending_preset_count();

        egui::SidePanel::left("presets_list_panel")
            .resizable(true)
            .default_width(290.0)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0_f32, p.line))
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(format!("Presets ({}/{MAX_PRESETS})", editor.presets.len()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let lbl = if pending > 0 {
                            format!("Write ({pending})…")
                        } else {
                            "Write…".into()
                        };
                        if ui
                            .add_enabled(connected && !busy && pending > 0, theme::primary_button(lbl, p))
                            .clicked()
                        {
                            actions.request_write_presets = true;
                        }
                    });
                });

                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_name)
                            .desired_width(155.0)
                            .hint_text("Preset name…"),
                    );
                    if ui
                        .add_enabled(editor.presets.len() < MAX_PRESETS, theme::primary_button("+ Add", p))
                        .clicked()
                    {
                        match editor.add_preset(&self.new_name) {
                            Ok(idx) => {
                                self.new_name.clear();
                                self.selected = Some(idx);
                                actions.dirty = true;
                            }
                            Err(e) => actions.error = Some(e),
                        }
                    }
                });
                ui.separator();

                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (i, p) in editor.presets.iter().enumerate() {
                        let is_sel = self.selected == Some(i);
                        let label = format!("{:>2}. {} ({}–{} MHz)", p.number, p.name, p.low, p.high);
                        if ui.selectable_label(is_sel, label).clicked() {
                            self.selected = Some(i);
                        }
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                let Some(sel) = self.selected else {
                    ui.centered_and_justified(|ui| {
                        ui.label("No range presets loaded. Connect a radio or add a preset on the left.");
                    });
                    return;
                };
                let Some(mut pr) = editor.presets.get(sel).cloned() else {
                    return;
                };
                let mut changed = false;
                let mut req_delete = false;

                ui.horizontal(|ui| {
                    ui.heading(format!("Preset {}: {}", pr.number, pr.name));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::danger_button("Delete", p)).clicked() {
                            req_delete = true;
                        }
                    });
                });

                match presets::check(&pr) {
                    None => ui.colored_label(p.green, "✓ Valid range preset"),
                    Some(err) => ui.colored_label(p.red, format!("⚠ {err}")),
                };
                ui.separator();

                let resume_choices: Vec<String> =
                    (0..RESUMES.len() as u8).map(presets::resume_word).collect();

                egui::Grid::new("preset_grid")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Name (max 12)");
                        changed |= ui.text_edit_singleline(&mut pr.name).changed();
                        ui.end_row();

                        ui.label("Start (MHz)");
                        changed |= ui.text_edit_singleline(&mut pr.low).changed();
                        ui.end_row();

                        ui.label("End (MHz)");
                        changed |= ui.text_edit_singleline(&mut pr.high).changed();
                        ui.end_row();

                        ui.label("Step");
                        egui::ComboBox::from_id_salt("preset_step_cb")
                            .selected_text(&pr.step)
                            .show_ui(ui, |ui| {
                                for s in PRESET_STEPS {
                                    changed |= ui.selectable_value(&mut pr.step, s.into(), s).changed();
                                }
                            });
                        ui.end_row();

                        ui.label("Mode");
                        egui::ComboBox::from_id_salt("preset_mode_cb")
                            .selected_text(&pr.mode)
                            .show_ui(ui, |ui| {
                                for m in PRESET_MODES {
                                    changed |= ui.selectable_value(&mut pr.mode, m.into(), m).changed();
                                }
                            });
                        ui.end_row();

                        ui.label("Resume");
                        egui::ComboBox::from_id_salt("preset_resume_cb")
                            .selected_text(&pr.resume)
                            .show_ui(ui, |ui| {
                                for r in &resume_choices {
                                    changed |= ui.selectable_value(&mut pr.resume, r.clone(), r).changed();
                                }
                            });
                        ui.end_row();
                    });

                ui.add_space(10.0);
                ui.separator();
                ui.label(RichText::new(format!("Skipped Frequencies ({}/48)", pr.skips.len())).strong());
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_skip)
                            .desired_width(140.0)
                            .hint_text("e.g. 146.520"),
                    );
                    if ui.button("+ Add skip").clicked() {
                        match presets::parse_skip(&self.new_skip) {
                            Some(freq) => {
                                if !pr.skips.contains(&freq) && pr.skips.len() < 48 {
                                    pr.skips.push(freq);
                                    self.new_skip.clear();
                                    changed = true;
                                }
                            }
                            None => actions.error = Some("Enter a valid frequency in MHz (e.g. 146.520).".into()),
                        }
                    }
                });

                let mut remove_skip: Option<usize> = None;
                egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                    for (i, &f) in pr.skips.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.monospace(format!("{} MHz", mhz_text(f)));
                            if ui.small_button("✕").clicked() {
                                remove_skip = Some(i);
                            }
                        });
                    }
                });
                if let Some(i) = remove_skip {
                    pr.skips.remove(i);
                    changed = true;
                }

                if req_delete {
                    editor.delete_preset(sel);
                    self.selected = editor.presets.first().map(|_| 0);
                    actions.dirty = true;
                } else if changed {
                    editor.push_undo();
                    editor.presets[sel] = pr;
                    actions.dirty = true;
                }
            });

        actions
    }
}
