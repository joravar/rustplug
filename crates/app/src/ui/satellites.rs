//! Amateur Satellites Studio (`SAT-2`, `SAT-18`, `SAT-21`, `SAT-23`, `SAT-26`, `LINK-63`..`LINK-65`):
//! - Bundled + custom `sats.json` catalog & Custom 3-line TLE Satellite Builder (`sats::custom`)
//! - Up to 32 picked satellites for the radio (`what::SAT`)
//! - WMM2025 Magnetic Declination (`wmm::declination_tenths`) + UTC Clock Sync (`msg::CLOCK`) + Auto-sync on connect
//! - Interactive 2-Orbit SGP4 Ground-Track, Horizon Footprint & Next-Passes World Map (`satmap::sat_map`).

use std::collections::BTreeSet;

use egui::{Color32, CornerRadius, FontId, Frame, Margin, Pos2, RichText, Sense, Stroke, Vec2};
use egui_extras::{Column, TableBuilder};
use ferrite_console_core::library::{grid_of, parse_place};
use ferrite_console_core::satmap::{self, Pass};
use ferrite_console_core::sats::{self, CustomIn, CustomTp, Parsed as ParsedSats, Row as SatRow};
use ferrite_console_core::wmm;
use rustplug_codeplug::catalog::bundled_satellites;
use rustplug_link_io::SatelliteRadioState;

use crate::theme::{self, Palette};
use crate::ui::aprs::draw_world_outlines;

#[derive(Default)]
pub struct SatellitesUiActions {
    pub read: bool,
    pub write: Option<(Vec<Vec<u8>>, Option<i16>, u32, u32)>,
    pub sync_clock: Option<u32>,
    pub import_catalog_json: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
}

pub struct SatellitesUiState {
    pub catalog: ParsedSats,
    pub custom_sats: Vec<SatRow>,
    pub picked_ids: BTreeSet<u32>,
    pub radio_state: Option<SatelliteRadioState>,

    pub search: String,
    pub qth_input: String,
    pub auto_sync_on_connect: bool,
    pub set_clock_on_connect: bool,
    pub selected_map_id: Option<u32>,

    // Custom TLE modal
    pub custom_modal_open: bool,
    pub custom_tle: String,
    pub custom_short: String,
    pub custom_mode: String,
    pub custom_down: String,
    pub custom_up: String,
    pub custom_tone: String,
    pub custom_err: Option<String>,
}

impl Default for SatellitesUiState {
    fn default() -> Self {
        let catalog = bundled_satellites().unwrap_or(ParsedSats {
            built: 0,
            built_text: String::new(),
            licence: String::new(),
            attribution: String::new(),
            sats: Vec::new(),
            skipped: Vec::new(),
        });
        // Pick active FM/APRS favourites by default (ISS, SO-50, AO-91, PO-101, LilacSat-2, etc. up to 16).
        let mut picked_ids = BTreeSet::new();
        for s in catalog.sats.iter().filter(|s| s.status == "active").take(16) {
            picked_ids.insert(s.id);
        }
        if picked_ids.is_empty() {
            for s in catalog.sats.iter().take(12) {
                picked_ids.insert(s.id);
            }
        }
        let selected_map_id = Some(sats::ISS).filter(|id| catalog.sats.iter().any(|s| s.id == *id)).or_else(|| catalog.sats.first().map(|s| s.id));

        Self {
            catalog,
            custom_sats: Vec::new(),
            picked_ids,
            radio_state: None,
            search: String::new(),
            qth_input: "49.2500, -123.1000".into(),
            auto_sync_on_connect: false,
            set_clock_on_connect: true,
            selected_map_id,
            custom_modal_open: false,
            custom_tle: "SAUDISAT 1C (SO-50)\n1 27607U 02058C   26304.82911449  .00000904  00000+0  12403-3 0  9995\n2 27607  64.5527  66.1378 0068979 237.1936 122.2515 14.83296838284727".into(),
            custom_short: "SO-50".into(),
            custom_mode: "FM".into(),
            custom_down: "436.795".into(),
            custom_up: "145.850".into(),
            custom_tone: "67.0".into(),
            custom_err: None,
        }
    }
}

impl SatellitesUiState {
    pub fn now_unix() -> u32 {
        (rustplug_link_io::time::now_ms() / 1000.0).max(1_794_600_000.0) as u32
    }

    pub fn load_catalog_json(&mut self, json: &str) -> Result<usize, String> {
        let parsed = sats::parse(json)?;
        let n = parsed.sats.len();
        self.catalog = parsed;
        Ok(n)
    }

    pub fn all_rows(&self) -> Vec<SatRow> {
        let mut out = self.custom_sats.clone();
        for s in &self.catalog.sats {
            if !out.iter().any(|c| c.id == s.id) {
                out.push(s.clone());
            }
        }
        out
    }

    pub fn build_write_payload(&self, now: u32) -> (Vec<Vec<u8>>, Option<i16>, u32, u32) {
        let all = self.all_rows();
        let records: Vec<Vec<u8>> = all
            .into_iter()
            .filter(|r| self.picked_ids.contains(&r.id))
            .take(sats::MAX)
            .map(|r| r.record)
            .collect();
        let decl = parse_place(&self.qth_input).map(|pl| {
            let yr = wmm::decimal_year(now as f64);
            wmm::declination_tenths(pl.lat, pl.lon, yr)
        });
        (records, decl, self.catalog.built, now)
    }

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        connected: bool,
        busy: bool,
        p: Palette,
    ) -> SatellitesUiActions {
        let mut actions = SatellitesUiActions::default();
        let now = Self::now_unix();
        let qth = parse_place(&self.qth_input);
        let decl_tenths = qth.map(|pl| wmm::declination_tenths(pl.lat, pl.lon, wmm::decimal_year(now as f64)));

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                // Toolbar
                theme::toolbar_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(format!(
                            "Satellites ({}/{} picked)",
                            self.picked_ids.len(),
                            sats::MAX
                        ));

                        ui.label("QTH:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.qth_input)
                                .desired_width(155.0)
                                .hint_text("Lat,Lon or Grid"),
                        );
                        if let (Some(pl), Some(d10)) = (qth, decl_tenths) {
                            let ew = if d10 >= 0 { 'E' } else { 'W' };
                            ui.colored_label(
                                p.green,
                                format!("{} · WMM2025 {:.1}°{ew}", grid_of(pl), (d10.abs() as f32) / 10.0),
                            );
                        }

                        ui.checkbox(&mut self.set_clock_on_connect, "Sync UTC on connect");
                        ui.checkbox(&mut self.auto_sync_on_connect, "Auto-refresh TLEs daily");

                        if ui.button("+ Custom TLE…").clicked() {
                            self.custom_err = None;
                            self.custom_modal_open = true;
                        }
                        if ui.button("Load sats.json…").clicked() {
                            actions.import_catalog_json = true;
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    connected && !busy && !self.picked_ids.is_empty(),
                                    theme::primary_button(
                                        format!("Write {} Satellites + Clock", self.picked_ids.len().min(sats::MAX)),
                                        p,
                                    ),
                                )
                                .clicked()
                            {
                                actions.write = Some(self.build_write_payload(now));
                            }
                            if ui
                                .add_enabled(connected && !busy, egui::Button::new("⏱ Sync UTC Clock"))
                                .clicked()
                            {
                                actions.sync_clock = Some(now);
                            }
                            if ui.add_enabled(connected && !busy, egui::Button::new("Read Radio")).clicked() {
                                actions.read = true;
                            }
                        });
                    });
                });

                // Radio clock / held status strip
                if let Some(st) = &self.radio_state {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let clk_str = match st.clock {
                            Some(c) if c.now > 0 => format!("Radio UTC: {} ({})", fmt_utc_short(c.now), c.source),
                            _ => "Radio UTC: unset".into(),
                        };
                        let decl_str = st
                            .info
                            .and_then(|i| i.decl)
                            .map(|d| format!("Declination on radio: {:.1}°", d as f32 / 10.0))
                            .unwrap_or_else(|| "Declination: none".into());
                        ui.label(
                            RichText::new(format!(
                                "On radio: {} satellite(s) · {clk_str} · {decl_str} · Catalog built {}",
                                st.held.len(),
                                self.catalog.built_text
                            ))
                            .small()
                            .color(p.sub),
                        );
                    });
                }

                ui.add_space(8.0);

                let all = self.all_rows();
                let q = self.search.trim().to_ascii_lowercase();
                let filtered: Vec<&SatRow> = all
                    .iter()
                    .filter(|r| {
                        q.is_empty()
                            || r.name.to_ascii_lowercase().contains(&q)
                            || r.short.to_ascii_lowercase().contains(&q)
                            || r.id.to_string().contains(&q)
                    })
                    .collect();

                let passes: Vec<Option<Pass>> = if let Some(pl) = qth {
                    let recs: Vec<Vec<u8>> = filtered.iter().map(|r| r.record.clone()).collect();
                    satmap::next_passes(&recs, now, (pl.lat, pl.lon))
                } else {
                    vec![None; filtered.len()]
                };

                ui.columns(2, |cols| {
                    // Left column: Catalog & Radio Picks Table
                    Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0_f32, p.line))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(10))
                        .show(&mut cols[0], |ui| {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.search)
                                        .desired_width(180.0)
                                        .hint_text("Search ISS, SO-50, NORAD…"),
                                );
                                if ui.small_button("Pick Active (≤32)").clicked() {
                                    self.picked_ids.clear();
                                    for r in all.iter().filter(|s| s.status == "active").take(sats::MAX) {
                                        self.picked_ids.insert(r.id);
                                    }
                                }
                                if ui.small_button("Clear Picks").clicked() {
                                    self.picked_ids.clear();
                                }
                            });
                            ui.separator();

                            TableBuilder::new(ui)
                                .id_salt("sat_catalog_table")
                                .striped(true)
                                .resizable(true)
                                .max_scroll_height(460.0)
                                .column(Column::exact(28.0))
                                .column(Column::exact(58.0))
                                .column(Column::initial(120.0).at_least(85.0))
                                .column(Column::exact(145.0))
                                .column(Column::remainder().at_least(95.0))
                                .header(24.0, |mut h| {
                                    for col in ["✓", "NORAD", "Satellite", "FM / APRS Transponders", "Next Pass"] {
                                        h.col(|ui| {
                                            ui.strong(col);
                                        });
                                    }
                                })
                                .body(|body| {
                                    body.rows(26.0, filtered.len(), |mut row| {
                                        let i = row.index();
                                        let s = filtered[i];
                                        let is_map = self.selected_map_id == Some(s.id);
                                        row.set_selected(is_map);

                                        let mut picked = self.picked_ids.contains(&s.id);
                                        row.col(|ui| {
                                            let can_add = picked || self.picked_ids.len() < sats::MAX;
                                            if ui.add_enabled(can_add, egui::Checkbox::new(&mut picked, "")).changed() {
                                                if picked {
                                                    self.picked_ids.insert(s.id);
                                                } else {
                                                    self.picked_ids.remove(&s.id);
                                                }
                                            }
                                        });
                                        row.col(|ui| {
                                            if ui.selectable_label(is_map, format!("{}", s.id)).clicked() {
                                                self.selected_map_id = Some(s.id);
                                            }
                                        });
                                        row.col(|ui| {
                                            if ui.selectable_label(is_map, &s.short).on_hover_text(&s.name).clicked() {
                                                self.selected_map_id = Some(s.id);
                                            }
                                        });
                                        row.col(|ui| {
                                            if let Some(tp) = s.tps.first() {
                                                let down_m = tp.down as f64 / 1e6;
                                                let txt = if tp.up > 0 {
                                                    format!("{:.3}↓ {:.3}↑ {}", down_m, tp.up as f64 / 1e6, tp.kind)
                                                } else {
                                                    format!("{down_m:.3}↓ {}", tp.kind)
                                                };
                                                ui.monospace(RichText::new(txt).small());
                                            }
                                        });
                                        row.col(|ui| {
                                            if let Some(Some(ps)) = passes.get(i) {
                                                let in_min = (ps.aos.saturating_sub(now)) / 60;
                                                let txt = if ps.aos <= now && ps.los >= now {
                                                    format!("NOW ({:.0}°)", ps.max_el)
                                                } else if in_min < 60 {
                                                    format!("in {in_min}m ({:.0}°)", ps.max_el)
                                                } else {
                                                    format!("in {:.1}h ({:.0}°)", in_min as f32 / 60.0, ps.max_el)
                                                };
                                                ui.colored_label(
                                                    if ps.aos <= now { p.green } else { p.sub },
                                                    RichText::new(txt).small(),
                                                );
                                            } else {
                                                ui.label(RichText::new("—").weak());
                                            }
                                        });
                                    });
                                });
                        });

                    // Right column: Interactive 2-Orbit Ground Track + Horizon Footprint World Map & Pass Table
                    Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0_f32, p.line))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(12))
                        .show(&mut cols[1], |ui| {
                            let target_sat = self
                                .selected_map_id
                                .and_then(|id| all.iter().find(|s| s.id == id))
                                .or_else(|| all.first());

                            let Some(sat) = target_sat else {
                                ui.label("Select a satellite on the left to plot its 2-orbit SGP4 track.");
                                return;
                            };

                            ui.horizontal(|ui| {
                                ui.heading(format!("{} (NORAD {})", sat.name, sat.id));
                                ui.label(RichText::new(format!("[{}]", sat.status)).color(p.accent));
                            });

                            let place_tuple = qth.map(|pl| (pl.lat, pl.lon));
                            match satmap::sat_map(&sat.record, now, place_tuple) {
                                Ok(smap) => {
                                    ui.label(
                                        RichText::new(format!(
                                            "Sub-satellite: {:.2}°, {:.2}° · Altitude: {:.0} km · Horizon Footprint: {:.0} km radius",
                                            smap.now.lat, smap.now.lon, smap.alt_km, smap.footprint_km
                                        ))
                                        .small()
                                        .color(p.sub),
                                    );
                                    ui.add_space(6.0);

                                    let map_w = ui.available_width().max(320.0);
                                    let map_h = (map_w * 0.50).clamp(180.0, 290.0);
                                    let (rect, _) = ui.allocate_exact_size(Vec2::new(map_w, map_h), Sense::hover());
                                    let painter = ui.painter_at(rect);
                                    painter.rect_filled(rect, 6.0, Color32::from_rgb(11, 19, 30));
                                    painter.rect_stroke(rect, 6.0, Stroke::new(1.0_f32, p.line), egui::StrokeKind::Inside);

                                    let proj = |lat: f64, lon: f64| -> Pos2 {
                                        let x = rect.left() + ((lon as f32 + 180.0) / 360.0) * rect.width();
                                        let y = rect.top() + ((90.0 - lat as f32) / 180.0) * rect.height();
                                        Pos2::new(x, y)
                                    };

                                    // Equator & Prime Meridian
                                    let grid_c = Color32::from_rgba_unmultiplied(95, 125, 160, 45);
                                    for glon in [-120.0, -60.0, 0.0, 60.0, 120.0] {
                                        let p0 = proj(90.0, glon);
                                        let p1 = proj(-90.0, glon);
                                        painter.line_segment([p0, p1], Stroke::new(1.0_f32, grid_c));
                                    }
                                    for glat in [-60.0, -30.0, 0.0, 30.0, 60.0] {
                                        let p0 = proj(glat, -180.0);
                                        let p1 = proj(glat, 180.0);
                                        painter.line_segment([p0, p1], Stroke::new(1.0_f32, grid_c));
                                    }

                                    draw_world_outlines(&painter, rect, &proj);

                                    // 2-orbit SGP4 ground track (date-line split polylines)
                                    for piece in &smap.track {
                                        for pair in piece.windows(2) {
                                            let a = proj(pair[0].lat as f64, pair[0].lon as f64);
                                            let b = proj(pair[1].lat as f64, pair[1].lon as f64);
                                            painter.line_segment(
                                                [a, b],
                                                Stroke::new(1.6_f32, Color32::from_rgb(235, 170, 65)),
                                            );
                                        }
                                    }

                                    // Horizon visibility footprint ring
                                    let deg_rad = smap.footprint_km / 111.32;
                                    let mut ring = Vec::with_capacity(49);
                                    for step in 0..=48 {
                                        let ang = (step as f32 / 48.0) * std::f32::consts::TAU;
                                        let rlat = (smap.now.lat + deg_rad * ang.cos()).clamp(-89.0, 89.0);
                                        let cos_lat = (smap.now.lat.to_radians().cos()).abs().max(0.15);
                                        let rlon = smap.now.lon + (deg_rad * ang.sin()) / cos_lat;
                                        if (-180.0..=180.0).contains(&rlon) {
                                            ring.push(proj(rlat as f64, rlon as f64));
                                        }
                                    }
                                    for pair in ring.windows(2) {
                                        painter.line_segment(
                                            [pair[0], pair[1]],
                                            Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(88, 214, 141, 150)),
                                        );
                                    }

                                    // Observer QTH marker
                                    if let Some(pl) = qth {
                                        let qpt = proj(pl.lat, pl.lon);
                                        painter.circle_filled(qpt, 4.5, Color32::from_rgb(90, 195, 255));
                                        painter.text(
                                            qpt + Vec2::new(6.0, -2.0),
                                            egui::Align2::LEFT_CENTER,
                                            "QTH",
                                            FontId::monospace(10.0),
                                            Color32::from_rgb(150, 220, 255),
                                        );
                                    }

                                    // Satellite current position marker
                                    let spt = proj(smap.now.lat as f64, smap.now.lon as f64);
                                    painter.circle_filled(spt, 6.0, Color32::from_rgb(88, 224, 132));
                                    painter.circle_stroke(spt, 6.0, Stroke::new(1.5_f32, Color32::BLACK));
                                    painter.text(
                                        spt + Vec2::new(8.0, 0.0),
                                        egui::Align2::LEFT_CENTER,
                                        &sat.short,
                                        FontId::monospace(11.5),
                                        Color32::WHITE,
                                    );

                                    // Transponders & Upcoming Passes
                                    ui.add_space(8.0);
                                    ui.strong("Transponders");
                                    for tp in &sat.tps {
                                        let up_txt = if tp.up > 0 {
                                            format!("{:.4} MHz ↑", tp.up as f64 / 1e6)
                                        } else {
                                            "RX only".into()
                                        };
                                        let tone_txt = if tp.tone.is_empty() {
                                            String::new()
                                        } else {
                                            format!(" · CTCSS {}", tp.tone)
                                        };
                                        ui.monospace(
                                            RichText::new(format!(
                                                "[{}] {:.4} MHz ↓ / {up_txt}{tone_txt} — {}",
                                                tp.kind,
                                                tp.down as f64 / 1e6,
                                                tp.desc
                                            ))
                                            .small(),
                                        );
                                    }

                                    if !smap.passes.is_empty() {
                                        ui.add_space(6.0);
                                        ui.strong("Upcoming Passes over QTH (next 48h)");
                                        for ps in &smap.passes {
                                            let dur_m = ps.los.saturating_sub(ps.aos) / 60;
                                            ui.label(
                                                RichText::new(format!(
                                                    "• AOS {} UTC → LOS {} UTC ({} min) · Max El {:.1}°",
                                                    fmt_utc_short(ps.aos),
                                                    fmt_utc_short(ps.los),
                                                    dur_m,
                                                    ps.max_el
                                                ))
                                                .small(),
                                            );
                                        }
                                    }
                                }
                                Err(e) => {
                                    ui.colored_label(p.amber, format!("Could not compute orbit map: {e}"));
                                }
                            }
                        });
                });
            });

        // Custom 3-line TLE Builder Modal
        if self.custom_modal_open {
            let mut close = false;
            egui::Window::new("Add Custom Satellite from 3-Line TLE")
                .collapsible(false)
                .resizable(true)
                .default_width(540.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label("Paste 3-line NORAD / Alpha-5 TLE (Name + Line 1 + Line 2):");
                    ui.add(
                        egui::TextEdit::multiline(&mut self.custom_tle)
                            .desired_rows(4)
                            .code_editor()
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(6.0);
                    egui::Grid::new("custom_sat_grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                        ui.label("Radio Name (≤16 chars)");
                        ui.text_edit_singleline(&mut self.custom_short);
                        ui.end_row();

                        ui.label("Mode");
                        egui::ComboBox::from_id_salt("cust_sat_mode")
                            .selected_text(&self.custom_mode)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.custom_mode, "FM".into(), "FM Voice / Beacon");
                                ui.selectable_value(&mut self.custom_mode, "APRS".into(), "APRS Packet");
                            });
                        ui.end_row();

                        ui.label("Downlink (MHz)");
                        ui.text_edit_singleline(&mut self.custom_down);
                        ui.end_row();

                        ui.label("Uplink (MHz, blank = RX only)");
                        ui.text_edit_singleline(&mut self.custom_up);
                        ui.end_row();

                        ui.label("Uplink CTCSS (Hz)");
                        ui.text_edit_singleline(&mut self.custom_tone);
                        ui.end_row();
                    });

                    if let Some(err) = &self.custom_err {
                        ui.colored_label(p.red, format!("⚠ {err}"));
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button("Add & Pick Satellite", p)).clicked() {
                            let input = CustomIn {
                                tle: self.custom_tle.clone(),
                                short: self.custom_short.clone(),
                                tps: vec![CustomTp {
                                    desc: String::new(),
                                    mode: self.custom_mode.clone(),
                                    down: self.custom_down.clone(),
                                    up: self.custom_up.clone(),
                                    tone: self.custom_tone.clone(),
                                }],
                            };
                            match sats::custom(&input) {
                                Ok(row) => {
                                    let id = row.id;
                                    let name = row.short.clone();
                                    self.custom_sats.retain(|s| s.id != id);
                                    self.custom_sats.insert(0, row);
                                    self.picked_ids.insert(id);
                                    self.selected_map_id = Some(id);
                                    actions.notice = Some(format!("Added custom satellite {name} (NORAD {id})."));
                                    close = true;
                                }
                                Err(e) => self.custom_err = Some(e),
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            if close {
                self.custom_modal_open = false;
            }
        }

        actions
    }
}

fn fmt_utc_short(unix: u32) -> String {
    let rem = unix % 86_400;
    let h = rem / 3_600;
    let m = (rem % 3_600) / 60;
    let s = rem % 60;
    format!("{h:02}:{m:02}:{s:02}")
}
