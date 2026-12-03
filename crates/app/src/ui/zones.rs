//! Split-pane Zones editor: add/delete/reorder zones, edit zone settings, and manage member channels.

use egui::RichText;
use ferrite_console_core::channels::{RESUMES, ZONE_CAP};

use crate::editor::EditorState;
use crate::theme::{self, Palette};

#[derive(Default)]
pub struct ZoneUiActions {
    pub dirty: bool,
    pub open_library: Option<String>,
    pub inspect_channel: Option<u16>,
    pub filter_zone_in_channels: Option<u16>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct ZonesUiState {
    selected: Option<usize>,
    new_zone_name: String,
    pri1_buf_for: Option<usize>,
    pri1_buf: String,
    pri2_buf_for: Option<usize>,
    pri2_buf: String,
}

impl ZonesUiState {
    pub fn render(&mut self, ctx: &egui::Context, editor: &mut EditorState, p: Palette) -> ZoneUiActions {
        let mut actions = ZoneUiActions::default();

        if let Some(sel) = self.selected {
            if sel >= editor.table.zones.len() {
                self.selected = editor.table.zones.first().map(|_| 0);
            }
        } else if !editor.table.zones.is_empty() {
            self.selected = Some(0);
        }

        let mut req_reorder: Option<(usize, isize)> = None;
        let mut req_delete: Option<usize> = None;

        egui::SidePanel::left("zones_list_panel")
            .resizable(true)
            .default_width(290.0)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0_f32, p.line))
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ctx, |ui| {
                ui.heading("Zones");
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.new_zone_name)
                            .desired_width(165.0)
                            .hint_text("New zone name…"),
                    );
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.add(theme::primary_button("+ Add", p)).clicked() || enter)
                        && !self.new_zone_name.trim().is_empty()
                    {
                        match editor.add_zone(&self.new_zone_name) {
                            Ok(_) => {
                                self.new_zone_name.clear();
                                self.selected = Some(editor.table.zones.len() - 1);
                                actions.dirty = true;
                            }
                            Err(e) => actions.error = Some(e),
                        }
                    }
                });
                ui.add_space(4.0);
                if ui
                    .button("📚 Add Zone / Channels from Library…")
                    .on_hover_text("Populate a zone from FRS/GMRS/MURS/Marine/NOAA sets or Near-Me Airports/Repeaters")
                    .clicked()
                {
                    let zname = self
                        .selected
                        .and_then(|s| editor.table.zones.get(s))
                        .map(|z| z.name.clone())
                        .unwrap_or_default();
                    actions.open_library = Some(zname);
                }
                ui.separator();

                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (i, z) in editor.table.zones.iter().enumerate() {
                        let count = editor
                            .table
                            .channels
                            .iter()
                            .filter(|c| c.zone == Some(i as u16))
                            .count();
                        let is_sel = self.selected == Some(i);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if ui.small_button("▲").on_hover_text("Move zone up").clicked() {
                                req_reorder = Some((i, -1));
                            }
                            if ui.small_button("▼").on_hover_text("Move zone down").clicked() {
                                req_reorder = Some((i, 1));
                            }
                            if ui
                                .selectable_label(is_sel, format!("{:>2}. {} ({count})", z.number, z.name))
                                .clicked()
                            {
                                self.selected = Some(i);
                                self.pri1_buf_for = None;
                                self.pri2_buf_for = None;
                            }
                        });
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
            let Some(sel) = self.selected else {
                ui.centered_and_justified(|ui| {
                    ui.label("No zones yet. Add a zone on the left or read from your radio.");
                });
                return;
            };
            let Some(orig_zone) = editor.table.zones.get(sel).cloned() else {
                return;
            };
            let mut z = orig_zone;
            let mut changed = false;

            if self.pri1_buf_for != Some(sel) {
                self.pri1_buf_for = Some(sel);
                self.pri1_buf = z.pri1.map(|n| n.to_string()).unwrap_or_default();
            }
            if self.pri2_buf_for != Some(sel) {
                self.pri2_buf_for = Some(sel);
                self.pri2_buf = z.pri2.map(|n| n.to_string()).unwrap_or_default();
            }

            let members: Vec<(u16, String, String)> = editor
                .table
                .channels
                .iter()
                .filter(|c| c.zone == Some(sel as u16))
                .map(|c| (c.number, c.name.clone(), c.rx.clone()))
                .collect();

            ui.horizontal(|ui| {
                ui.heading(format!("Zone {}: {}", z.number, z.name));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(theme::danger_button("Delete Zone", p)).clicked() {
                        req_delete = Some(sel);
                    }
                    if ui.button("Filter in Channels ↗").clicked() {
                        actions.filter_zone_in_channels = Some(sel as u16);
                    }
                });
            });

            let cap_frac = (members.len() as f32 / ZONE_CAP as f32).clamp(0.0, 1.0);
            ui.horizontal(|ui| {
                ui.label(format!("Capacity: {} / {ZONE_CAP} channels", members.len()));
                ui.add(egui::ProgressBar::new(cap_frac).desired_width(180.0));
                if members.len() > ZONE_CAP {
                    ui.colored_label(p.red, "Over zone capacity!");
                }
            });
            ui.separator();

            egui::Grid::new("zone_props_grid")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Name (max 16)");
                    changed |= ui.text_edit_singleline(&mut z.name).changed();
                    ui.end_row();

                    ui.label("Resume");
                    egui::ComboBox::from_id_salt("zone_resume_cb")
                        .selected_text(&z.resume)
                        .show_ui(ui, |ui| {
                            for r in RESUMES {
                                changed |= ui.selectable_value(&mut z.resume, r.into(), r).changed();
                            }
                        });
                    ui.end_row();

                    ui.label("Dwell (Radio or 1–254 s)");
                    changed |= ui.text_edit_singleline(&mut z.dwell).changed();
                    ui.end_row();

                    ui.label("Priority 1 (channel #)");
                    if ui.text_edit_singleline(&mut self.pri1_buf).changed() {
                        let t = self.pri1_buf.trim();
                        if t.is_empty() {
                            z.pri1 = None;
                            changed = true;
                        } else if let Ok(n) = t.parse::<u16>() {
                            z.pri1 = Some(n);
                            changed = true;
                        }
                    }
                    ui.end_row();

                    ui.label("Priority 2 (channel #)");
                    if ui.text_edit_singleline(&mut self.pri2_buf).changed() {
                        let t = self.pri2_buf.trim();
                        if t.is_empty() {
                            z.pri2 = None;
                            changed = true;
                        } else if let Ok(n) = t.parse::<u16>() {
                            z.pri2 = Some(n);
                            changed = true;
                        }
                    }
                    ui.end_row();

                    ui.label("Options");
                    ui.horizontal(|ui| {
                        changed |= ui.checkbox(&mut z.shown, "Shown in ◀▶").changed();
                        changed |= ui.checkbox(&mut z.scan_all, "Include in Scan All").changed();
                        changed |= ui.checkbox(&mut z.by_distance, "Sort by distance").changed();
                    });
                    ui.end_row();
                });

            if changed {
                editor.push_undo();
                editor.table.zones[sel] = z;
                actions.dirty = true;
            }

            ui.add_space(8.0);
            ui.separator();
            ui.label(RichText::new(format!("Member Channels ({})", members.len())).strong());

            let mut remove_ch: Option<u16> = None;
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (num, name, rx) in &members {
                    ui.horizontal(|ui| {
                        ui.monospace(format!("#{num:<4}"));
                        ui.label(name);
                        ui.monospace(RichText::new(rx).weak());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Remove").clicked() {
                                remove_ch = Some(*num);
                            }
                            if ui.small_button("Inspect").clicked() {
                                actions.inspect_channel = Some(*num);
                            }
                        });
                    });
                }
            });

            if let Some(ch_num) = remove_ch {
                editor.push_undo();
                if let Some(ch) = editor.table.channels.iter_mut().find(|c| c.number == ch_num) {
                    ch.zone = None;
                    actions.dirty = true;
                }
            }
        });

        if let Some((idx, delta)) = req_reorder {
            match editor.reorder_zone(idx, delta) {
                Ok(new_idx) => {
                    self.selected = Some(new_idx);
                    actions.dirty = true;
                }
                Err(e) => actions.error = Some(e),
            }
        }
        if let Some(idx) = req_delete {
            match editor.delete_zone(idx) {
                Ok(()) => {
                    self.selected = editor.table.zones.first().map(|_| 0);
                    actions.dirty = true;
                }
                Err(e) => actions.error = Some(e),
            }
        }

        actions
    }
}
