//! Activity / Event Log viewer (`LOG_READ`, `LINK-42`, `LINK-57`):
//! Unified chronological log across all 8 radio sources (`APRS`, `Pager`, `SAME`, `DSC`,
//! `AIS`, `DTMF`, `Selcall`, `GPS`) with source & unread filters, live push updates, and RFC-4180 CSV export.

use egui::{CornerRadius, Frame, Margin, RichText, Stroke};
use egui_extras::{Column, TableBuilder};
use ferrite_console_core::log::{self, Record as LogRecord, SOURCES};

use crate::theme::{self, Palette};

#[derive(Default)]
pub struct ActivityUiActions {
    pub refresh: bool,
    pub export_csv: Option<(String, String)>,
}

pub struct ActivityUiState {
    pub records: Vec<LogRecord>,
    pub source_filter: String,
    pub unread_only: bool,
    pub search: String,
}

impl Default for ActivityUiState {
    fn default() -> Self {
        Self {
            records: Vec::new(),
            source_filter: "ALL".into(),
            unread_only: false,
            search: String::new(),
        }
    }
}

impl ActivityUiState {
    pub fn set_records(&mut self, list: Vec<LogRecord>) {
        self.records = list;
    }

    pub fn push_live_record(&mut self, rec: LogRecord) {
        self.records.retain(|r| r.seq != rec.seq);
        self.records.insert(0, rec);
    }

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        connected: bool,
        busy: bool,
        p: Palette,
    ) -> ActivityUiActions {
        let mut actions = ActivityUiActions::default();
        let q = self.search.trim().to_ascii_lowercase();

        let filtered: Vec<LogRecord> = self
            .records
            .iter()
            .filter(|r| self.source_filter == "ALL" || r.source == self.source_filter)
            .filter(|r| !self.unread_only || r.unread)
            .filter(|r| {
                q.is_empty()
                    || r.name.to_ascii_lowercase().contains(&q)
                    || r.text.to_ascii_lowercase().contains(&q)
                    || r.detail.to_ascii_lowercase().contains(&q)
                    || r.mhz.contains(&q)
            })
            .cloned()
            .collect();

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                theme::toolbar_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(&mut self.source_filter, "ALL".into(), format!("All ({})", self.records.len()));
                        for src in SOURCES {
                            ui.selectable_value(&mut self.source_filter, src.into(), src);
                        }

                        ui.separator();
                        ui.checkbox(&mut self.unread_only, "Unread only");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.search)
                                .desired_width(180.0)
                                .hint_text("Search call, text, MHz…"),
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(!filtered.is_empty(), egui::Button::new("Export CSV…"))
                                .clicked()
                            {
                                let times: Vec<String> = filtered
                                    .iter()
                                    .map(|r| {
                                        if r.ago_s == log::AGO_UNKNOWN {
                                            String::new()
                                        } else {
                                            format!("-{}s", r.ago_s)
                                        }
                                    })
                                    .collect();
                                actions.export_csv =
                                    Some(("rt950pro-event-log.csv".into(), log::csv(&filtered, &times)));
                            }
                            if ui
                                .add_enabled(connected && !busy, theme::primary_button("↻ Read Log", p))
                                .clicked()
                            {
                                actions.refresh = true;
                            }
                        });
                    });
                });

                ui.add_space(10.0);

                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0_f32, p.line))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        if filtered.is_empty() {
                            ui.label(
                                RichText::new(
                                    "No matching event log records. Connect your radio (or trigger APRS / SAME events in the Simulator) and click Read Log.",
                                )
                                .color(p.sub),
                            );
                            return;
                        }

                        TableBuilder::new(ui)
                            .id_salt("activity_log_table")
                            .striped(true)
                            .resizable(true)
                            .column(Column::exact(56.0))
                            .column(Column::exact(76.0))
                            .column(Column::exact(74.0))
                            .column(Column::exact(44.0))
                            .column(Column::exact(96.0))
                            .column(Column::exact(140.0))
                            .column(Column::remainder().at_least(240.0))
                            .header(24.0, |mut h| {
                                for col in ["Seq", "Age", "Source", "Slot", "Freq MHz", "Station / Name", "Event Text & Position"] {
                                    h.col(|ui| {
                                        ui.strong(col);
                                    });
                                }
                            })
                            .body(|body| {
                                body.rows(25.0, filtered.len(), |mut row| {
                                    let r = &filtered[row.index()];
                                    row.col(|ui| {
                                        ui.monospace(format!("{}", r.seq));
                                    });
                                    row.col(|ui| {
                                        let age = if r.ago_s == log::AGO_UNKNOWN {
                                            "Before restart".into()
                                        } else if r.ago_s < 60 {
                                            format!("{}s ago", r.ago_s)
                                        } else if r.ago_s < 3_600 {
                                            format!("{}m ago", r.ago_s / 60)
                                        } else {
                                            format!("{}h ago", r.ago_s / 3_600)
                                        };
                                        ui.label(age);
                                    });
                                    row.col(|ui| {
                                        ui.colored_label(
                                            if r.unread { p.amber } else { p.accent },
                                            &r.source,
                                        );
                                    });
                                    row.col(|ui| {
                                        ui.label(&r.slot_name);
                                    });
                                    row.col(|ui| {
                                        ui.monospace(&r.mhz);
                                    });
                                    row.col(|ui| {
                                        ui.label(&r.name);
                                    });
                                    row.col(|ui| {
                                        let mut line = r.text.clone();
                                        if !r.detail.is_empty() {
                                            line.push_str(&format!("  ({})", r.detail));
                                        }
                                        if let (Some(lat), Some(lon)) = (r.lat, r.lon) {
                                            line.push_str(&format!("  @{lat:.4},{lon:.4}"));
                                        }
                                        ui.label(line);
                                    });
                                });
                            });
                    });
            });

        actions
    }
}
