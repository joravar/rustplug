//! Decoders Studio (`LINK-42`, `LINK-75`, `DEC-4`, `DEC-24`, `ACARS-6`):
//! - POCSAG Pager (`Pager` sub-tab): capcode count sidebar, message table, search, CSV export,
//!   and inline Pager Settings (`MENU 0 4 2`)
//! - Pager Names (`Pager names` sub-tab): 16 capcode-to-name slots (`what::PAGER_NAME`)
//! - All Decoders (`SAME / DSC / AIS / DTMF / Selcall / ACARS` live feed).

use std::collections::BTreeMap;

use egui::{CornerRadius, Frame, Margin, Stroke};
use egui_extras::{Column, TableBuilder};
use ferrite_console_core::lists::{self, PagerName, PAGER_COUNT};
use ferrite_console_core::log::{self, Record as LogRecord};
use ferrite_console_core::settings;

use crate::editor::EditorState;
use crate::theme::{self, Palette};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DecodersSubTab {
    Pager,
    PagerNames,
    AllDecoders,
}

#[derive(Default)]
pub struct DecodersUiActions {
    pub refresh_log: bool,
    pub read_pager_names: bool,
    pub write_pager_names: Option<Vec<Option<PagerName>>>,
    pub export_csv: Option<(String, String)>,
    pub notice: Option<String>,
    pub error: Option<String>,
}

pub struct DecodersUiState {
    pub sub: DecodersSubTab,
    pub search: String,
    pub selected_capcode: Option<u32>,
    pub source_filter: String,

    // 16 Pager Capcode Names (`what::PAGER_NAME`)
    pub base_names: Vec<Option<PagerName>>,
    pub cap_bufs: Vec<String>,
    pub name_bufs: Vec<String>,
}

impl Default for DecodersUiState {
    fn default() -> Self {
        let n = PAGER_COUNT as usize;
        Self {
            sub: DecodersSubTab::Pager,
            search: String::new(),
            selected_capcode: None,
            source_filter: "ALL".into(),
            base_names: vec![None; n],
            cap_bufs: vec![String::new(); n],
            name_bufs: vec![String::new(); n],
        }
    }
}

impl DecodersUiState {
    pub fn set_pager_names(&mut self, list: Vec<Option<PagerName>>) {
        let mut padded = list;
        padded.resize(PAGER_COUNT as usize, None);
        self.cap_bufs = padded
            .iter()
            .map(|p| p.as_ref().map(|x| x.capcode.to_string()).unwrap_or_default())
            .collect();
        self.name_bufs = padded
            .iter()
            .map(|p| p.as_ref().map(|x| x.name.clone()).unwrap_or_default())
            .collect();
        self.base_names = padded;
    }

    fn build_wanted_names(&self) -> Result<Vec<Option<PagerName>>, String> {
        let mut out = Vec::with_capacity(PAGER_COUNT as usize);
        let mut seen = BTreeMap::new();
        for i in 0..PAGER_COUNT as usize {
            let cap_s = self.cap_bufs[i].trim();
            let nm_s = self.name_bufs[i].trim();
            if cap_s.is_empty() && nm_s.is_empty() {
                out.push(None);
                continue;
            }
            let capcode: u32 = cap_s
                .parse()
                .map_err(|_| format!("Slot #{}: capcode {cap_s:?} must be a positive integer", i + 1))?;
            if let Some(prev) = seen.insert(capcode, i + 1) {
                return Err(format!(
                    "Capcode {capcode} appears in both slot #{prev} and slot #{}",
                    i + 1
                ));
            }
            let pn = PagerName {
                capcode,
                name: nm_s.to_string(),
            };
            if let Some(why) = lists::check_pager(&pn) {
                return Err(format!("Slot #{}: {why}", i + 1));
            }
            out.push(Some(pn));
        }
        Ok(out)
    }

    pub fn render_sub_tabs(&mut self, ctx: &egui::Context, records: &[LogRecord], p: Palette) {
        let pager_n = records.iter().filter(|r| r.source == "Pager").count();
        let other_n = records
            .iter()
            .filter(|r| !matches!(r.source.as_str(), "Pager" | "APRS" | "GPS"))
            .count();

        let tab_frame = Frame::new()
            .fill(p.bg)
            .stroke(Stroke::new(1.0_f32, p.line))
            .inner_margin(Margin::symmetric(20, 0));
        egui::TopBottomPanel::top("decoders_sub_tabs")
            .frame(tab_frame)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let p_lbl = format!("POCSAG Pager ({pager_n})");
                    if theme::sub_tab_button(ui, &p_lbl, self.sub == DecodersSubTab::Pager, p) {
                        self.sub = DecodersSubTab::Pager;
                    }
                    let nm_count = self.cap_bufs.iter().filter(|s| !s.trim().is_empty()).count();
                    let nm_lbl = format!("Pager Names ({nm_count}/{PAGER_COUNT})");
                    if theme::sub_tab_button(ui, &nm_lbl, self.sub == DecodersSubTab::PagerNames, p) {
                        self.sub = DecodersSubTab::PagerNames;
                    }
                    let all_lbl = format!("SAME · DSC · AIS · DTMF · Selcall ({other_n})");
                    if theme::sub_tab_button(ui, &all_lbl, self.sub == DecodersSubTab::AllDecoders, p) {
                        self.sub = DecodersSubTab::AllDecoders;
                    }
                });
            });
    }

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        records: &[LogRecord],
        editor: &mut EditorState,
        connected: bool,
        busy: bool,
        p: Palette,
    ) -> DecodersUiActions {
        let mut actions = DecodersUiActions::default();

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ctx, |ui| match self.sub {
                DecodersSubTab::Pager => {
                    self.render_pager(ui, records, editor, connected, busy, p, &mut actions);
                }
                DecodersSubTab::PagerNames => {
                    self.render_pager_names(ui, connected, busy, p, &mut actions);
                }
                DecodersSubTab::AllDecoders => {
                    self.render_other_decoders(ui, records, connected, busy, p, &mut actions);
                }
            });

        actions
    }

    #[allow(clippy::too_many_arguments)]
    fn render_pager(
        &mut self,
        ui: &mut egui::Ui,
        records: &[LogRecord],
        editor: &mut EditorState,
        connected: bool,
        busy: bool,
        p: Palette,
        actions: &mut DecodersUiActions,
    ) {
        let name_map: BTreeMap<u32, &str> = self
            .base_names
            .iter()
            .flatten()
            .map(|n| (n.capcode, n.name.as_str()))
            .collect();

        let all_pager: Vec<&LogRecord> = records.iter().filter(|r| r.source == "Pager").collect();
        let mut cap_counts: BTreeMap<u32, usize> = BTreeMap::new();
        for r in &all_pager {
            *cap_counts.entry(r.id).or_default() += 1;
        }

        let q = self.search.trim().to_ascii_lowercase();
        let filtered: Vec<LogRecord> = all_pager
            .iter()
            .filter(|r| self.selected_capcode.is_none_or(|c| r.id == c))
            .filter(|r| {
                q.is_empty()
                    || r.text.to_ascii_lowercase().contains(&q)
                    || r.name.to_ascii_lowercase().contains(&q)
                    || r.id.to_string().contains(&q)
            })
            .cloned()
            .cloned()
            .collect();

        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("POCSAG Pager Feed (512 / 1200 / 2400 baud · MENU 0 4 2)");
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .desired_width(200.0)
                        .hint_text("Search capcode, name, message…"),
                );

                // Inline Pager Settings (`0 4 2 *`) if Radio Settings are loaded
                if let Some((cur_rec, cur_ex)) = editor.settings.clone() {
                    let s_view = settings::view(&cur_rec, &cur_ex);
                    let pager_items: Vec<_> = s_view
                        .groups
                        .iter()
                        .flat_map(|g| &g.items)
                        .filter(|it| it.path.starts_with("0 4 2"))
                        .cloned()
                        .collect();
                    if !pager_items.is_empty() {
                        ui.menu_button("⚙ Pager Settings (0 4 2) ▾", |ui| {
                            let mut set_edit: Option<(String, String)> = None;
                            for it in &pager_items {
                                ui.horizontal(|ui| {
                                    ui.label(&it.name);
                                    if !it.choices.is_empty() {
                                        let mut v = it.value.clone();
                                        egui::ComboBox::from_id_salt(format!("pg_set_{}", it.id))
                                            .selected_text(&v)
                                            .show_ui(ui, |ui| {
                                                for ch in &it.choices {
                                                    if ui.selectable_value(&mut v, ch.clone(), ch).changed() {
                                                        set_edit = Some((it.id.clone(), ch.clone()));
                                                    }
                                                }
                                            });
                                    } else {
                                        ui.monospace(&it.value);
                                    }
                                });
                            }
                            if let Some((id, val)) = set_edit {
                                if let Ok(next) = settings::set(&cur_rec, &cur_ex, &id, &val) {
                                    editor.settings = Some(next);
                                }
                            }
                        });
                    }
                }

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
                        actions.export_csv = Some(("pocsag-pages.csv".into(), log::csv(&filtered, &times)));
                    }
                    if ui.add_enabled(connected && !busy, egui::Button::new("↻ Refresh")).clicked() {
                        actions.refresh_log = true;
                    }
                });
            });
        });

        ui.add_space(10.0);

        ui.columns(2, |cols| {
            cols[0].set_max_width(220.0);
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0_f32, p.line))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(&mut cols[0], |ui| {
                    ui.strong("Capcodes");
                    ui.separator();
                    if ui
                        .selectable_label(self.selected_capcode.is_none(), format!("All ({})", all_pager.len()))
                        .clicked()
                    {
                        self.selected_capcode = None;
                    }
                    for (&cap, &cnt) in &cap_counts {
                        let lbl = match name_map.get(&cap) {
                            Some(nm) if !nm.is_empty() => format!("{cap} · {nm} ({cnt})"),
                            _ => format!("{cap} ({cnt})"),
                        };
                        if ui
                            .selectable_label(self.selected_capcode == Some(cap), lbl)
                            .clicked()
                        {
                            self.selected_capcode = Some(cap);
                        }
                    }
                });

            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0_f32, p.line))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(&mut cols[1], |ui| {
                    TableBuilder::new(ui)
                        .id_salt("pager_msgs_table")
                        .striped(true)
                        .resizable(true)
                        .column(Column::exact(76.0))
                        .column(Column::exact(96.0))
                        .column(Column::exact(115.0))
                        .column(Column::exact(96.0))
                        .column(Column::remainder().at_least(220.0))
                        .header(24.0, |mut h| {
                            for col in ["Age", "Capcode", "Name", "Freq MHz", "Page Message & Baud"] {
                                h.col(|ui| {
                                    ui.strong(col);
                                });
                            }
                        })
                        .body(|body| {
                            body.rows(26.0, filtered.len(), |mut row| {
                                let r = &filtered[row.index()];
                                row.col(|ui| {
                                    ui.label(if r.ago_s == log::AGO_UNKNOWN {
                                        "saved".into()
                                    } else {
                                        format!("{}s", r.ago_s)
                                    });
                                });
                                row.col(|ui| {
                                    ui.monospace(format!("{}", r.id));
                                });
                                row.col(|ui| {
                                    let nm = if !r.name.is_empty() {
                                        r.name.as_str()
                                    } else {
                                        name_map.get(&r.id).copied().unwrap_or("—")
                                    };
                                    ui.label(nm);
                                });
                                row.col(|ui| {
                                    ui.monospace(&r.mhz);
                                });
                                row.col(|ui| {
                                    ui.label(format!("{}  ({})", r.text, r.detail));
                                });
                            });
                        });
                });
        });
    }

    fn render_pager_names(
        &mut self,
        ui: &mut egui::Ui,
        connected: bool,
        busy: bool,
        p: Palette,
        actions: &mut DecodersUiActions,
    ) {
        let want_res = self.build_wanted_names();
        let dirty = want_res
            .as_ref()
            .map(|w| w != &self.base_names)
            .unwrap_or(true);

        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Pager Capcode Names (16 slots · DEC-24 / LINK-75)");
                if let Err(err) = &want_res {
                    ui.colored_label(p.red, format!("⚠ {err}"));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            connected && !busy && dirty && want_res.is_ok(),
                            theme::primary_button("Write Pager Names…", p),
                        )
                        .clicked()
                    {
                        if let Ok(want) = want_res {
                            actions.write_pager_names = Some(want);
                        }
                    }
                    if ui.add_enabled(connected && !busy, egui::Button::new("Read")).clicked() {
                        actions.read_pager_names = true;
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
                let mut clear_i = None;
                TableBuilder::new(ui)
                    .id_salt("pager_names_table")
                    .striped(true)
                    .column(Column::exact(48.0))
                    .column(Column::exact(150.0))
                    .column(Column::exact(200.0))
                    .column(Column::remainder().at_least(100.0))
                    .header(24.0, |mut h| {
                        for col in ["#", "Capcode (1..2097151)", "Label (1..12 chars)", "Actions"] {
                            h.col(|ui| {
                                ui.strong(col);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(27.0, PAGER_COUNT as usize, |mut row| {
                            let i = row.index();
                            row.col(|ui| {
                                ui.label(format!("{}", i + 1));
                            });
                            row.col(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.cap_bufs[i])
                                        .desired_width(135.0)
                                        .hint_text("1234567"),
                                );
                            });
                            row.col(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.name_bufs[i])
                                        .desired_width(185.0)
                                        .hint_text("DISPATCH"),
                                );
                            });
                            row.col(|ui| {
                                if (!self.cap_bufs[i].is_empty() || !self.name_bufs[i].is_empty())
                                    && ui.small_button("Clear").clicked()
                                {
                                    clear_i = Some(i);
                                }
                            });
                        });
                    });
                if let Some(i) = clear_i {
                    self.cap_bufs[i].clear();
                    self.name_bufs[i].clear();
                }
            });
    }

    fn render_other_decoders(
        &mut self,
        ui: &mut egui::Ui,
        records: &[LogRecord],
        connected: bool,
        busy: bool,
        p: Palette,
        actions: &mut DecodersUiActions,
    ) {
        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (id, lbl) in [
                    ("ALL", "All Decoders"),
                    ("SAME", "Weather SAME"),
                    ("DSC", "Marine DSC"),
                    ("AIS", "Marine AIS"),
                    ("DTMF", "DTMF"),
                    ("Selcall", "Selcall"),
                ] {
                    ui.selectable_value(&mut self.source_filter, id.into(), lbl);
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .desired_width(180.0)
                        .hint_text("Search MMSI, alert, DTMF…"),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(connected && !busy, egui::Button::new("↻ Refresh")).clicked() {
                        actions.refresh_log = true;
                    }
                });
            });
        });

        ui.add_space(10.0);

        let q = self.search.trim().to_ascii_lowercase();
        let rows: Vec<&LogRecord> = records
            .iter()
            .filter(|r| !matches!(r.source.as_str(), "Pager" | "APRS" | "GPS"))
            .filter(|r| self.source_filter == "ALL" || r.source == self.source_filter)
            .filter(|r| {
                q.is_empty()
                    || r.name.to_ascii_lowercase().contains(&q)
                    || r.text.to_ascii_lowercase().contains(&q)
                    || r.detail.to_ascii_lowercase().contains(&q)
            })
            .collect();

        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                TableBuilder::new(ui)
                    .id_salt("other_decoders_table")
                    .striped(true)
                    .resizable(true)
                    .column(Column::exact(76.0))
                    .column(Column::exact(68.0))
                    .column(Column::exact(52.0))
                    .column(Column::exact(96.0))
                    .column(Column::exact(140.0))
                    .column(Column::remainder().at_least(220.0))
                    .header(24.0, |mut h| {
                        for col in ["Source", "Age", "Slot", "Freq MHz", "Station / Event", "Decoded Payload & Detail"] {
                            h.col(|ui| {
                                ui.strong(col);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(26.0, rows.len(), |mut row| {
                            let r = rows[row.index()];
                            row.col(|ui| {
                                ui.colored_label(p.accent, &r.source);
                            });
                            row.col(|ui| {
                                ui.label(if r.ago_s == log::AGO_UNKNOWN {
                                    "saved".into()
                                } else {
                                    format!("{}s", r.ago_s)
                                });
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
                                let txt = if r.detail.is_empty() {
                                    r.text.clone()
                                } else {
                                    format!("{}  [{}]", r.text, r.detail)
                                };
                                ui.label(txt);
                            });
                        });
                    });
            });
    }
}
