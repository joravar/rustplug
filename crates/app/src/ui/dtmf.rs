//! 16-slot DTMF Memories editor (`what::DTMF`, `LINK-56`, `DTMF-12`), shown as a sub-tab of Radio Settings.

use egui::{CornerRadius, Frame, Margin, RichText, Stroke};
use egui_extras::{Column, TableBuilder};
use ferrite_console_core::lists::{self, DtmfMemory, DTMF_COUNT};

use crate::theme::{self, Palette};

#[derive(Default)]
pub struct DtmfUiActions {
    pub read: bool,
    pub write: Option<Vec<DtmfMemory>>,
    pub error: Option<String>,
}

pub struct DtmfUiState {
    pub base: Vec<DtmfMemory>,
    pub list: Vec<DtmfMemory>,
}

impl Default for DtmfUiState {
    fn default() -> Self {
        let blank = vec![
            DtmfMemory {
                symbols: String::new(),
                name: String::new(),
            };
            DTMF_COUNT as usize
        ];
        Self {
            base: blank.clone(),
            list: blank,
        }
    }
}

impl DtmfUiState {
    pub fn set_from_radio(&mut self, list: Vec<DtmfMemory>) {
        let mut padded = list;
        padded.resize(
            DTMF_COUNT as usize,
            DtmfMemory {
                symbols: String::new(),
                name: String::new(),
            },
        );
        self.base = padded.clone();
        self.list = padded;
    }

    pub fn pending_count(&self) -> usize {
        self.base
            .iter()
            .zip(self.list.iter())
            .filter(|(a, b)| a != b)
            .count()
    }

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        connected: bool,
        busy: bool,
        p: Palette,
    ) -> DtmfUiActions {
        let mut actions = DtmfUiActions::default();
        let pending = self.pending_count();

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                theme::toolbar_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("DTMF Memories (16 slots · MENU 0 8 3)");
                        ui.label(
                            RichText::new("Symbols: 0–9, A–D, *, # · Name: up to 10 characters")
                                .small()
                                .color(p.sub),
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let write_lbl = if pending > 0 {
                                format!("Write DTMF ({pending})…")
                            } else {
                                "Write DTMF".into()
                            };
                            if ui
                                .add_enabled(
                                    connected && !busy && pending > 0,
                                    theme::primary_button(write_lbl, p),
                                )
                                .clicked()
                            {
                                actions.write = Some(self.list.clone());
                            }
                            if ui
                                .add_enabled(pending > 0, egui::Button::new("Revert"))
                                .clicked()
                            {
                                self.list = self.base.clone();
                            }
                            if ui
                                .add_enabled(connected && !busy, egui::Button::new("Read DTMF"))
                                .clicked()
                            {
                                actions.read = true;
                            }
                        });
                    });
                });

                ui.add_space(10.0);

                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0_f32, p.line))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        let mut clear_idx: Option<usize> = None;

                        TableBuilder::new(ui)
                            .id_salt("dtmf_memories_table")
                            .striped(true)
                            .resizable(true)
                            .column(Column::exact(46.0))
                            .column(Column::exact(220.0))
                            .column(Column::exact(180.0))
                            .column(Column::remainder().at_least(180.0))
                            .header(26.0, |mut h| {
                                for col in ["#", "DTMF Sequence", "Label (max 10)", "Validation / Actions"] {
                                    h.col(|ui| {
                                        ui.strong(col);
                                    });
                                }
                            })
                            .body(|body| {
                                body.rows(28.0, self.list.len(), |mut row| {
                                    let i = row.index();
                                    let changed = self.base.get(i) != self.list.get(i);
                                    let entry = &mut self.list[i];

                                    row.col(|ui| {
                                        let lbl = if changed {
                                            RichText::new(format!("{}•", i + 1)).color(p.amber).strong()
                                        } else {
                                            RichText::new(format!("{}", i + 1))
                                        };
                                        ui.label(lbl);
                                    });
                                    row.col(|ui| {
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(&mut entry.symbols)
                                                    .desired_width(205.0)
                                                    .hint_text("e.g. *73# or 1234A"),
                                            )
                                            .changed()
                                        {
                                            entry.symbols = entry.symbols.to_ascii_uppercase();
                                        }
                                    });
                                    row.col(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut entry.name)
                                                .desired_width(165.0)
                                                .hint_text("e.g. ECHOLINK"),
                                        );
                                    });
                                    row.col(|ui| {
                                        ui.horizontal(|ui| {
                                            if entry.symbols.is_empty() && entry.name.is_empty() {
                                                ui.label(RichText::new("Empty").weak().small());
                                            } else {
                                                match lists::check_dtmf(entry) {
                                                    None => {
                                                        ui.colored_label(p.green, "✓ Valid");
                                                    }
                                                    Some(why) => {
                                                        ui.colored_label(p.red, format!("⚠ {why}"));
                                                    }
                                                }
                                                if ui.small_button("Clear").clicked() {
                                                    clear_idx = Some(i);
                                                }
                                            }
                                        });
                                    });
                                });
                            });

                        if let Some(i) = clear_idx {
                            self.list[i] = DtmfMemory {
                                symbols: String::new(),
                                name: String::new(),
                            };
                        }
                    });
            });

        actions
    }
}
