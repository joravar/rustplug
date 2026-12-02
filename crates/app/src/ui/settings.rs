//! Radio Settings editor driven directly by `ferrite_console_core::settings::view` & `settings::set`.

use std::collections::BTreeMap;

use egui::RichText;
use ferrite_console_core::settings::{self, Kind};

use crate::editor::EditorState;
use crate::theme::{self, Palette};

#[derive(Default)]
pub struct SettingsUiActions {
    pub request_write_settings: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct SettingsUiState {
    selected_group: usize,
    search: String,
    text_bufs: BTreeMap<String, String>,
}

impl SettingsUiState {
    pub fn render(
        &mut self,
        ctx: &egui::Context,
        editor: &mut EditorState,
        connected: bool,
        busy: bool,
        p: Palette,
    ) -> SettingsUiActions {
        let mut actions = SettingsUiActions::default();

        let Some((cur_rec, cur_ex)) = editor.settings.clone() else {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::same(18)))
                .show(ctx, |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.label("No settings loaded yet. Connect your RT-950 Pro (or Demo Radio) to inspect and edit Radio Settings.");
                    });
                });
            return actions;
        };

        let view = settings::view(&cur_rec, &cur_ex);
        if self.selected_group >= view.groups.len() {
            self.selected_group = 0;
        }
        let pending = editor.pending_settings_count();

        egui::SidePanel::left("settings_groups_panel")
            .resizable(true)
            .default_width(250.0)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0_f32, p.line))
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Settings");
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
                            actions.request_write_settings = true;
                        }
                    });
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .desired_width(f32::INFINITY)
                        .hint_text("Search all settings…"),
                );
                ui.separator();

                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (i, g) in view.groups.iter().enumerate() {
                        let is_sel = self.search.trim().is_empty() && self.selected_group == i;
                        let lbl = if g.path.is_empty() {
                            g.name.clone()
                        } else {
                            format!("{}  {}", g.path, g.name)
                        };
                        if ui.selectable_label(is_sel, lbl).clicked() {
                            self.search.clear();
                            self.selected_group = i;
                        }
                    }
                });
            });

        let mut apply_edit: Option<(String, String)> = None;
        let q = self.search.trim().to_ascii_lowercase();

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                for note in &view.notes {
                    ui.colored_label(p.amber, note);
                }

            let groups_to_show: Vec<&settings::GroupView> = if q.is_empty() {
                view.groups.get(self.selected_group).into_iter().collect()
            } else {
                view.groups.iter().collect()
            };

            egui::ScrollArea::vertical().show(ui, |ui| {
                for group in groups_to_show {
                    let matching: Vec<&settings::Item> = group
                        .items
                        .iter()
                        .filter(|it| {
                            q.is_empty()
                                || it.name.to_ascii_lowercase().contains(&q)
                                || it.path.to_ascii_lowercase().contains(&q)
                                || it.help.to_ascii_lowercase().contains(&q)
                                || it.value.to_ascii_lowercase().contains(&q)
                        })
                        .collect();
                    if matching.is_empty() {
                        continue;
                    }

                    ui.heading(if group.path.is_empty() {
                        group.name.clone()
                    } else {
                        format!("{} — {}", group.path, group.name)
                    });
                    if !group.note.is_empty() {
                        ui.label(RichText::new(&group.note).small().weak());
                    }
                    ui.separator();

                    egui::Grid::new(format!("settings_grid_{}", group.name))
                        .num_columns(3)
                        .spacing([12.0, 6.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for item in matching {
                                // Column 1: Menu path + Name
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        if !item.path.is_empty() {
                                            ui.monospace(RichText::new(&item.path).small().weak());
                                        }
                                        let name = if item.changed {
                                            RichText::new(format!("• {}", item.name)).strong()
                                        } else {
                                            RichText::new(&item.name)
                                        };
                                        ui.label(name);
                                    });
                                    if !item.help.is_empty() {
                                        ui.label(RichText::new(&item.help).small().weak());
                                    }
                                });

                                // Column 2: Control
                                match item.kind {
                                    Kind::Pick | Kind::Level => {
                                        let mut val = item.value.clone();
                                        egui::ComboBox::from_id_salt(format!("set_cb_{}", item.id))
                                            .selected_text(&val)
                                            .show_ui(ui, |ui| {
                                                for ch in &item.choices {
                                                    if ui.selectable_value(&mut val, ch.clone(), ch).changed() {
                                                        apply_edit = Some((item.id.clone(), ch.clone()));
                                                    }
                                                }
                                            });
                                    }
                                    Kind::Text => {
                                        let buf = self
                                            .text_bufs
                                            .entry(item.id.clone())
                                            .or_insert_with(|| item.value.clone());
                                        ui.horizontal(|ui| {
                                            let resp = ui.add(
                                                egui::TextEdit::singleline(buf)
                                                    .desired_width(140.0)
                                                    .hint_text(&item.hint),
                                            );
                                            if (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                                || ui.small_button("Apply").clicked()
                                            {
                                                apply_edit = Some((item.id.clone(), buf.clone()));
                                            }
                                        });
                                    }
                                    Kind::Readonly => {
                                        ui.label(RichText::new(&item.value).weak());
                                    }
                                }

                                // Column 3: Read-only reason or sub-group note
                                if item.kind == Kind::Readonly && !item.note.is_empty() {
                                    ui.label(RichText::new(&item.note).small().weak());
                                } else if !item.sub.is_empty() {
                                    ui.label(RichText::new(&item.sub).small().weak());
                                } else {
                                    ui.label("");
                                }
                                ui.end_row();
                            }
                        });
                    ui.add_space(12.0);
                }
            });
        });

        if let Some((id, val)) = apply_edit {
            match settings::set(&cur_rec, &cur_ex, &id, &val) {
                Ok((new_rec, new_ex)) => {
                    editor.settings = Some((new_rec, new_ex));
                    self.text_bufs.remove(&id);
                }
                Err(e) => actions.error = Some(format!("Setting {id}: {e}")),
            }
        }

        actions
    }
}
