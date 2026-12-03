//! Channel Library ("Add from Library") & Crossband Repeater Helper:
//! - Fixed Regional Channel Sets (`US`, `Canada`, `International`, `Quick Sets`)
//! - Near-Me Search (`lat,lon`, Maidenhead Grid Square `CN89`/`FN25`, NMEA GGA) over bundled
//!   and user-imported `columnar-1` tiles (`airports`, `repeaters`, `fcc`, `tafl`) + RepeaterBook CSV
//! - 1-click VFO Slot A/B/C Live Tune & Undoable Add to Zone (with >256 auto-split)
//! - Crossband Repeater Helper (`xb.*` configuration + dual-slot tuning).

use std::collections::BTreeSet;

use egui::{CornerRadius, Frame, Margin, RichText, Stroke};
use egui_extras::{Column, TableBuilder};
use ferrite_console_core::library::{self, grid_of, parse_place, Place};
use ferrite_console_core::settings;
use rustplug_codeplug::catalog::{
    bundled_library_packs, bundled_near_sites, decode_columnar_tile, parse_repeater_csv,
    query_sites_near, DecodedSite, LibraryPack,
};

use crate::editor::EditorState;
use crate::theme::{self, Palette};
use crate::ui::live::SlotTuneRequest;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LibraryTab {
    FixedSets,
    NearMe,
    CrossbandHelper,
}

#[derive(Default)]
pub struct LibraryUiActions {
    pub dirty: bool,
    pub tune: Option<SlotTuneRequest>,
    pub tune_second: Option<SlotTuneRequest>,
    pub import_sites_file: bool,
    pub close_modal: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
}

pub struct LibraryUiState {
    pub tab: LibraryTab,
    pub tune_slot: u8,
    pub split_overfull: bool,

    // Fixed sets state
    packs: Vec<LibraryPack>,
    pub region_filter: String,
    pub pack_search: String,
    pub selected_pack: usize,
    pub checked_freqs: BTreeSet<usize>,
    pub zone_name: String,

    // Near Me state
    sites: Vec<DecodedSite>,
    pub place_input: String,
    pub radius_km: f64,
    pub source_filter: String,
    pub near_search: String,
    pub near_checked: BTreeSet<usize>,
    pub near_zone_override: String,

    // Crossband helper state
    pub xb_vhf_mhz: String,
    pub xb_vhf_tone: String,
    pub xb_uhf_mhz: String,
    pub xb_uhf_tone: String,
}

impl Default for LibraryUiState {
    fn default() -> Self {
        let packs = bundled_library_packs();
        let default_zone = packs
            .first()
            .map(|p| p.default_zone_name())
            .unwrap_or_else(|| "Library".into());
        let first_len = packs.first().map(|p| p.set.frequencies.len()).unwrap_or(0);
        let checked_freqs: BTreeSet<usize> = (0..first_len).collect();

        Self {
            tab: LibraryTab::FixedSets,
            tune_slot: 0,
            split_overfull: true,
            packs,
            region_filter: "ALL".into(),
            pack_search: String::new(),
            selected_pack: 0,
            checked_freqs,
            zone_name: default_zone,
            sites: bundled_near_sites(),
            place_input: "CN89".into(),
            radius_km: 60.0,
            source_filter: "all".into(),
            near_search: String::new(),
            near_checked: BTreeSet::new(),
            near_zone_override: String::new(),
            xb_vhf_mhz: "146.550".into(),
            xb_vhf_tone: "100.0".into(),
            xb_uhf_mhz: "446.100".into(),
            xb_uhf_tone: "100.0".into(),
        }
    }
}

impl LibraryUiState {
    /// Import an offline `columnar-1` tile JSON or RepeaterBook CSV file into the Near-Me catalog.
    pub fn import_sites_text(&mut self, file_name: &str, text: &str) -> Result<usize, String> {
        let lower = file_name.to_ascii_lowercase();
        if lower.ends_with(".json") {
            let guessed_src = if lower.contains("airport") {
                "airports"
            } else if lower.contains("repeat") {
                "repeaters"
            } else if lower.contains("tafl") {
                "tafl"
            } else {
                "fcc"
            };
            let rows = decode_columnar_tile(guessed_src, text)?;
            let count = rows.len();
            if let Some(first) = rows.first() {
                self.place_input = format!("{:.4}, {:.4}", first.lat, first.lon);
            }
            self.sites.extend(rows);
            Ok(count)
        } else {
            let rows = parse_repeater_csv(text);
            if rows.is_empty() {
                return Err("No repeater rows found in CSV (expected Output Freq, Call, Lat, Long columns).".into());
            }
            let count = rows.len();
            if let Some(first) = rows.iter().find(|r| r.lat != 0.0 || r.lon != 0.0) {
                self.place_input = format!("{:.4}, {:.4}", first.lat, first.lon);
            }
            self.sites.extend(rows);
            Ok(count)
        }
    }

    pub fn render_tab(
        &mut self,
        ctx: &egui::Context,
        editor: &mut EditorState,
        connected: bool,
        p: Palette,
    ) -> LibraryUiActions {
        let mut actions = LibraryUiActions::default();
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                self.render_contents(ui, editor, connected, false, p, &mut actions);
            });
        actions
    }

    pub fn render_modal(
        &mut self,
        ctx: &egui::Context,
        editor: &mut EditorState,
        connected: bool,
        p: Palette,
    ) -> LibraryUiActions {
        let mut actions = LibraryUiActions::default();
        let mut open = true;
        egui::Window::new("Channel Library & Tune Helper")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([1040.0, 660.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                self.render_contents(ui, editor, connected, true, p, &mut actions);
            });
        if !open {
            actions.close_modal = true;
        }
        actions
    }

    fn render_contents(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut EditorState,
        connected: bool,
        is_modal: bool,
        p: Palette,
        actions: &mut LibraryUiActions,
    ) {
        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.tab, LibraryTab::FixedSets, "📦 Fixed Channel Sets");
                ui.selectable_value(&mut self.tab, LibraryTab::NearMe, "📍 Near Me (Airports / Repeaters / Sites)");
                ui.selectable_value(&mut self.tab, LibraryTab::CrossbandHelper, "⇄ Crossband Repeater Helper");

                ui.separator();

                ui.label("Live Tune Target:");
                for (s, lbl) in [(0u8, "Slot A"), (1, "Slot B"), (2, "Slot C")] {
                    ui.selectable_value(&mut self.tune_slot, s, lbl);
                }

                ui.checkbox(&mut self.split_overfull, "Auto-split zones > 256 ch");

                if is_modal {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            actions.close_modal = true;
                        }
                    });
                }
            });
        });

        ui.add_space(10.0);

        match self.tab {
            LibraryTab::FixedSets => self.render_fixed_sets(ui, editor, connected, p, actions),
            LibraryTab::NearMe => self.render_near_me(ui, editor, connected, p, actions),
            LibraryTab::CrossbandHelper => self.render_crossband(ui, editor, connected, p, actions),
        }
    }

    fn render_fixed_sets(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut EditorState,
        connected: bool,
        p: Palette,
        actions: &mut LibraryUiActions,
    ) {
        let q = self.pack_search.trim().to_ascii_lowercase();
        let filtered_indices: Vec<usize> = self
            .packs
            .iter()
            .enumerate()
            .filter(|(_, pk)| {
                let reg_ok = self.region_filter == "ALL" || pk.region_code == self.region_filter;
                if !reg_ok {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                pk.title().to_ascii_lowercase().contains(&q)
                    || pk.set.description.to_ascii_lowercase().contains(&q)
                    || pk
                        .set
                        .frequencies
                        .iter()
                        .any(|f| f.name.to_ascii_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect();

        if !filtered_indices.contains(&self.selected_pack) {
            if let Some(&first) = filtered_indices.first() {
                self.select_pack(first);
            }
        }

        ui.columns(2, |cols| {
            // Left column: Region filter + Pack list
            cols[0].set_max_width(330.0);
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0_f32, p.line))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(&mut cols[0], |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (code, lbl) in [
                            ("ALL", "All"),
                            ("US", "US"),
                            ("CA", "Canada"),
                            ("OTHER", "Intl"),
                            ("CLASSIC", "Quick"),
                        ] {
                            ui.selectable_value(&mut self.region_filter, code.into(), lbl);
                        }
                    });
                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.pack_search)
                            .desired_width(f32::INFINITY)
                            .hint_text("Search FRS, GMRS, MURS, Marine, NOAA, PMR446…"),
                    );
                    ui.separator();

                    let mut newly_picked = None;
                    egui::ScrollArea::vertical()
                        .id_salt("lib_pack_scroll")
                        .max_height(460.0)
                        .show(ui, |ui| {
                            for &idx in &filtered_indices {
                                let pk = &self.packs[idx];
                                let is_sel = self.selected_pack == idx;
                                let lbl = format!(
                                    "[{}] {} ({})",
                                    pk.region_code,
                                    pk.title(),
                                    pk.set.frequencies.len()
                                );
                                if ui.selectable_label(is_sel, lbl).clicked() {
                                    newly_picked = Some(idx);
                                }
                            }
                        });
                    if let Some(idx) = newly_picked {
                        self.select_pack(idx);
                    }
                });

            // Right column: Selected pack details & frequency table
            let Some(pk) = self.packs.get(self.selected_pack).cloned() else {
                cols[1].label("No matching channel set.");
                return;
            };

            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0_f32, p.line))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(12))
                .show(&mut cols[1], |ui| {
                    ui.heading(pk.title());
                    ui.label(RichText::new(&pk.set.description).color(p.sub));
                    ui.add_space(6.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.label("Target Zone:");
                        ui.add(egui::TextEdit::singleline(&mut self.zone_name).desired_width(150.0));

                        if ui.small_button("Select All").clicked() {
                            self.checked_freqs = (0..pk.set.frequencies.len()).collect();
                        }
                        if ui.small_button("Clear").clicked() {
                            self.checked_freqs.clear();
                        }

                        let sel_n = self.checked_freqs.len();
                        if ui
                            .add_enabled(
                                sel_n > 0,
                                theme::primary_button(format!("+ Add {sel_n} Channel(s) to Codeplug"), p),
                            )
                            .clicked()
                        {
                            let picks: Vec<usize> = self.checked_freqs.iter().copied().collect();
                            let items = library::fixed_items(&pk.set, &picks, &self.zone_name);
                            let res = editor.add_library_items(&items, self.split_overfull);
                            actions.dirty = !res.channels.is_empty() || !res.zones.is_empty();
                            let mut msg = format!(
                                "Added {} channel(s) ({} new zone(s), {} skipped).",
                                res.channels.len(),
                                res.zones.len(),
                                res.skipped
                            );
                            if res.made_rx_only > 0 {
                                msg.push_str(&format!(" {} set RX-only by band rules.", res.made_rx_only));
                            }
                            actions.notice = Some(msg);
                        }
                    });

                    ui.separator();

                    let mode_str = match pk.set.default_mode.as_deref() {
                        Some("AM") => "AM",
                        _ if pk.set.default_bandwidth.starts_with("12.5") => "NFM",
                        _ => "FM",
                    };

                    TableBuilder::new(ui)
                        .id_salt("fixed_set_freqs_table")
                        .striped(true)
                        .resizable(true)
                        .max_scroll_height(380.0)
                        .column(Column::exact(28.0))
                        .column(Column::initial(150.0).at_least(90.0))
                        .column(Column::exact(96.0))
                        .column(Column::exact(96.0))
                        .column(Column::exact(54.0))
                        .column(Column::exact(68.0))
                        .column(Column::remainder().at_least(70.0))
                        .header(24.0, |mut h| {
                            for col in ["✓", "Name", "RX MHz", "TX MHz", "Mode", "Tone", "Live"] {
                                h.col(|ui| {
                                    ui.strong(col);
                                });
                            }
                        })
                        .body(|body| {
                            body.rows(24.0, pk.set.frequencies.len(), |mut row| {
                                let i = row.index();
                                let f = &pk.set.frequencies[i];
                                let mut chk = self.checked_freqs.contains(&i);
                                row.col(|ui| {
                                    if ui.checkbox(&mut chk, "").changed() {
                                        if chk {
                                            self.checked_freqs.insert(i);
                                        } else {
                                            self.checked_freqs.remove(&i);
                                        }
                                    }
                                });
                                row.col(|ui| {
                                    ui.label(&f.name);
                                });
                                row.col(|ui| {
                                    ui.monospace(format!("{:.4}", f.rx));
                                });
                                row.col(|ui| {
                                    if pk.set.rx_only || f.rx_only {
                                        ui.label(RichText::new("RX only").weak());
                                    } else {
                                        ui.monospace(format!("{:.4}", f.tx));
                                    }
                                });
                                row.col(|ui| {
                                    ui.label(mode_str);
                                });
                                let tone_txt = f
                                    .ctcss
                                    .map(|t| format!("{t:.1}"))
                                    .or_else(|| f.dcs.map(|d| format!("D{d:03}N")))
                                    .unwrap_or_default();
                                row.col(|ui| {
                                    ui.label(&tone_txt);
                                });
                                row.col(|ui| {
                                    let slot_ch = (b'A' + self.tune_slot.min(2)) as char;
                                    if ui
                                        .add_enabled(connected, egui::Button::new(format!("Tune {slot_ch}")).small())
                                        .clicked()
                                    {
                                        let hz = (f.rx * 1_000_000.0).round() as u64;
                                        let shift_hz = if pk.set.rx_only || f.rx_only {
                                            0
                                        } else {
                                            ((f.tx - f.rx) * 1_000_000.0).round() as i64
                                        };
                                        actions.tune = Some(SlotTuneRequest {
                                            slot: self.tune_slot,
                                            label: f.name.clone(),
                                            hz,
                                            mode: mode_str.into(),
                                            tx_tone: tone_txt.clone(),
                                            rx_tone: tone_txt,
                                            shift_hz,
                                        });
                                    }
                                });
                            });
                        });
                });
        });
    }

    fn select_pack(&mut self, idx: usize) {
        self.selected_pack = idx;
        if let Some(pk) = self.packs.get(idx) {
            self.zone_name = pk.default_zone_name();
            self.checked_freqs = (0..pk.set.frequencies.len()).collect();
        }
    }

    fn render_near_me(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut EditorState,
        connected: bool,
        p: Palette,
        actions: &mut LibraryUiActions,
    ) {
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Your Place (Lat,Lon / Grid / GGA):");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.place_input)
                            .desired_width(170.0)
                            .hint_text("49.19,-123.18 or CN89 or FN25"),
                    );
                    for (preset_lbl, preset_val) in [
                        ("Vancouver (CN89)", "49.1947, -123.1839"),
                        ("Seattle (CN87)", "47.4489, -122.3094"),
                        ("Ottawa (FN25)", "45.4215, -75.6972"),
                        ("NYC/NJ (FN20)", "40.7128, -74.0060"),
                    ] {
                        if ui.small_button(preset_lbl).clicked() {
                            self.place_input = preset_val.into();
                        }
                    }

                    ui.separator();
                    ui.add(egui::Slider::new(&mut self.radius_km, 5.0..=300.0).suffix(" km").text("Radius"));

                    if ui
                        .button("📂 Import Tile JSON / RepeaterBook CSV…")
                        .on_hover_text("Load any data.ferritefw.dev columnar-1 .json tile or RepeaterBook .csv export")
                        .clicked()
                    {
                        actions.import_sites_file = true;
                    }
                });

                let parsed_place: Option<Place> = parse_place(&self.place_input);
                let Some(place) = parsed_place else {
                    ui.colored_label(
                        p.amber,
                        "Enter decimal coordinates (e.g. 49.19, -123.18), a 4/6-char Maidenhead grid square (e.g. CN89, FN25dk), or an NMEA GGA fix.",
                    );
                    return;
                };

                let src_opt = (self.source_filter != "all").then_some(self.source_filter.as_str());
                let q = self.near_search.trim().to_ascii_lowercase();
                let mut hits = query_sites_near(&self.sites, place, self.radius_km, src_opt, 400);
                if !q.is_empty() {
                    hits.retain(|(s, _, _)| {
                        s.name.to_ascii_lowercase().contains(&q)
                            || s.use_type.to_ascii_lowercase().contains(&q)
                            || s.category.to_ascii_lowercase().contains(&q)
                            || format!("{:.4}", s.rx_mhz).contains(&q)
                    });
                }

                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        p.green,
                        format!(
                            "Grid {} ({:.4}°, {:.4}°) · {} matching frequencies (of {} loaded sites)",
                            grid_of(place),
                            place.lat,
                            place.lon,
                            hits.len(),
                            self.sites.len()
                        ),
                    );

                    ui.separator();
                    for (src_id, lbl) in [
                        ("all", "All"),
                        ("airports", "Airports"),
                        ("repeaters", "Repeaters"),
                        ("fcc", "FCC"),
                        ("tafl", "TAFL"),
                    ] {
                        ui.selectable_value(&mut self.source_filter, src_id.into(), lbl);
                    }

                    ui.add(
                        egui::TextEdit::singleline(&mut self.near_search)
                            .desired_width(140.0)
                            .hint_text("Filter call, ICAO, MHz…"),
                    );

                    ui.add(
                        egui::TextEdit::singleline(&mut self.near_zone_override)
                            .desired_width(120.0)
                            .hint_text("Zone (auto by type)"),
                    );

                    if ui.small_button("Select All").clicked() {
                        self.near_checked = (0..hits.len()).collect();
                    }
                    if ui.small_button("Clear").clicked() {
                        self.near_checked.clear();
                    }

                    let sel_count = self.near_checked.iter().filter(|&&i| i < hits.len()).count();
                    if ui
                        .add_enabled(
                            sel_count > 0,
                            theme::primary_button(format!("+ Add {sel_count} to Codeplug"), p),
                        )
                        .clicked()
                    {
                        let items: Vec<library::Item> = self
                            .near_checked
                            .iter()
                            .copied()
                            .filter_map(|i| hits.get(i))
                            .map(|(site, _, rep)| site.to_library_item(&self.near_zone_override, *rep))
                            .collect();
                        let res = editor.add_library_items(&items, self.split_overfull);
                        actions.dirty = !res.channels.is_empty() || !res.zones.is_empty();
                        actions.notice = Some(format!(
                            "Added {} nearby channel(s) ({} new zone(s), {} skipped).",
                            res.channels.len(),
                            res.zones.len(),
                            res.skipped
                        ));
                    }
                });

                ui.separator();

                TableBuilder::new(ui)
                    .id_salt("near_me_sites_table")
                    .striped(true)
                    .resizable(true)
                    .max_scroll_height(380.0)
                    .column(Column::exact(28.0))
                    .column(Column::exact(62.0))
                    .column(Column::exact(74.0))
                    .column(Column::initial(160.0).at_least(100.0))
                    .column(Column::exact(92.0))
                    .column(Column::exact(88.0))
                    .column(Column::exact(50.0))
                    .column(Column::exact(68.0))
                    .column(Column::remainder().at_least(80.0))
                    .header(24.0, |mut h| {
                        for col in ["✓", "Dist", "Source", "Station / ICAO", "RX MHz", "TX / Type", "Mode", "Tone", "Live"] {
                            h.col(|ui| {
                                ui.strong(col);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(24.0, hits.len(), |mut row| {
                            let idx = row.index();
                            let (site, dist_km, repeat_flag) = hits[idx];
                            let lib_item = site.to_library_item(&self.near_zone_override, repeat_flag);
                            let mut chk = self.near_checked.contains(&idx);
                            row.col(|ui| {
                                if ui.checkbox(&mut chk, "").changed() {
                                    if chk {
                                        self.near_checked.insert(idx);
                                    } else {
                                        self.near_checked.remove(&idx);
                                    }
                                }
                            });
                            row.col(|ui| {
                                ui.label(format!("{dist_km:.1} km"));
                            });
                            row.col(|ui| {
                                ui.label(&site.source);
                            });
                            row.col(|ui| {
                                ui.label(&lib_item.name).on_hover_text(&site.name);
                            });
                            row.col(|ui| {
                                ui.monospace(format!("{:.4}", site.rx_mhz));
                            });
                            row.col(|ui| {
                                if let Some(tx) = site.tx_mhz {
                                    ui.monospace(format!("{tx:.4}"));
                                } else if !site.use_type.is_empty() {
                                    ui.label(&site.use_type);
                                } else {
                                    ui.label(&site.category);
                                }
                            });
                            row.col(|ui| {
                                ui.label(&site.mode);
                            });
                            row.col(|ui| {
                                ui.label(&site.tx_tone);
                            });
                            row.col(|ui| {
                                let slot_ch = (b'A' + self.tune_slot.min(2)) as char;
                                if ui
                                    .add_enabled(connected, egui::Button::new(format!("Tune {slot_ch}")).small())
                                    .clicked()
                                {
                                    let hz = (site.rx_mhz * 1_000_000.0).round() as u64;
                                    let shift_hz = site
                                        .tx_mhz
                                        .filter(|_| !site.rx_only)
                                        .map(|tx| ((tx - site.rx_mhz) * 1_000_000.0).round() as i64)
                                        .unwrap_or(0);
                                    actions.tune = Some(SlotTuneRequest {
                                        slot: self.tune_slot,
                                        label: lib_item.name,
                                        hz,
                                        mode: site.mode.clone(),
                                        tx_tone: site.tx_tone.clone(),
                                        rx_tone: site.rx_tone.clone(),
                                        shift_hz,
                                    });
                                }
                            });
                        });
                    });
            });
    }

    fn render_crossband(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut EditorState,
        connected: bool,
        p: Palette,
        actions: &mut LibraryUiActions,
    ) {
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.heading("Crossband Repeater Pair Builder (VHF ⇄ UHF)");
                ui.label(
                    RichText::new(
                        "The RT-950 Pro's dual BK4829 transceivers support full crossband repeating (MENU 0 3 4) with one side on VHF (144–148 MHz) and the other on UHF (420–450 MHz), capped at Mid power for PA thermal safety (XB-3).",
                    )
                    .color(p.sub),
                );
                ui.add_space(10.0);

                egui::Grid::new("xb_builder_grid")
                    .num_columns(3)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.strong("Side 1 (VHF Slot A)");
                        ui.add(egui::TextEdit::singleline(&mut self.xb_vhf_mhz).desired_width(110.0));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.xb_vhf_tone)
                                .desired_width(90.0)
                                .hint_text("Tone (e.g. 100.0)"),
                        );
                        ui.end_row();

                        ui.strong("Side 2 (UHF Slot B)");
                        ui.add(egui::TextEdit::singleline(&mut self.xb_uhf_mhz).desired_width(110.0));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.xb_uhf_tone)
                                .desired_width(90.0)
                                .hint_text("Tone (e.g. 100.0)"),
                        );
                        ui.end_row();
                    });

                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add(theme::primary_button("+ Add VHF/UHF Pair to Zone \"Crossband\"", p)).clicked() {
                        match (
                            self.xb_vhf_mhz.trim().parse::<f64>(),
                            self.xb_uhf_mhz.trim().parse::<f64>(),
                        ) {
                            (Ok(vhf), Ok(uhf)) => {
                                let items = vec![
                                    library::Item {
                                        name: "XB VHF".into(),
                                        rx: vhf,
                                        tx: Some(vhf),
                                        mode: "FM".into(),
                                        power: Some("Low".into()),
                                        rx_only: false,
                                        zone: "Crossband".into(),
                                        tone: (!self.xb_vhf_tone.trim().is_empty())
                                            .then(|| self.xb_vhf_tone.trim().to_string()),
                                        rx_tone: None,
                                        pos: None,
                                    },
                                    library::Item {
                                        name: "XB UHF".into(),
                                        rx: uhf,
                                        tx: Some(uhf),
                                        mode: "FM".into(),
                                        power: Some("Low".into()),
                                        rx_only: false,
                                        zone: "Crossband".into(),
                                        tone: (!self.xb_uhf_tone.trim().is_empty())
                                            .then(|| self.xb_uhf_tone.trim().to_string()),
                                        rx_tone: None,
                                        pos: None,
                                    },
                                ];
                                let res = editor.add_library_items(&items, true);
                                actions.dirty = !res.channels.is_empty() || !res.zones.is_empty();
                                actions.notice = Some(format!(
                                    "Added {} crossband channel(s) into zone \"Crossband\".",
                                    res.channels.len()
                                ));
                            }
                            _ => actions.error = Some("Enter valid VHF and UHF frequencies in MHz.".into()),
                        }
                    }

                    if ui
                        .add_enabled(connected, egui::Button::new("⚡ Tune Slot A (VHF) + Slot B (UHF) Live"))
                        .clicked()
                    {
                        if let (Ok(vhf), Ok(uhf)) = (
                            self.xb_vhf_mhz.trim().parse::<f64>(),
                            self.xb_uhf_mhz.trim().parse::<f64>(),
                        ) {
                            actions.tune = Some(SlotTuneRequest {
                                slot: 0,
                                label: "XB VHF".into(),
                                hz: (vhf * 1e6).round() as u64,
                                mode: "FM".into(),
                                tx_tone: self.xb_vhf_tone.trim().into(),
                                rx_tone: self.xb_vhf_tone.trim().into(),
                                shift_hz: 0,
                            });
                            actions.tune_second = Some(SlotTuneRequest {
                                slot: 1,
                                label: "XB UHF".into(),
                                hz: (uhf * 1e6).round() as u64,
                                mode: "FM".into(),
                                tx_tone: self.xb_uhf_tone.trim().into(),
                                rx_tone: self.xb_uhf_tone.trim().into(),
                                shift_hz: 0,
                            });
                        }
                    }
                });

                // Inline Crossband Settings from `editor.settings` if loaded
                if let Some((cur_rec, cur_ex)) = editor.settings.clone() {
                    ui.add_space(12.0);
                    ui.separator();
                    ui.strong("Crossband Repeater Settings (MENU 0 3 4)");
                    let s_view = settings::view(&cur_rec, &cur_ex);
                    if let Some(xb_group) = s_view.groups.iter().find(|g| g.path == "xb") {
                        let mut edit_req: Option<(String, String)> = None;
                        egui::Grid::new("xb_inline_settings_grid")
                            .num_columns(3)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                for it in &xb_group.items {
                                    ui.label(&it.name);
                                    let mut val = it.value.clone();
                                    egui::ComboBox::from_id_salt(format!("xb_inline_{}", it.id))
                                        .selected_text(&val)
                                        .show_ui(ui, |ui| {
                                            for ch in &it.choices {
                                                if ui.selectable_value(&mut val, ch.clone(), ch).changed() {
                                                    edit_req = Some((it.id.clone(), ch.clone()));
                                                }
                                            }
                                        });
                                    ui.label(RichText::new(&it.help).small().weak());
                                    ui.end_row();
                                }
                            });
                        if let Some((id, v)) = edit_req {
                            match settings::set(&cur_rec, &cur_ex, &id, &v) {
                                Ok(next) => {
                                    editor.settings = Some(next);
                                    actions.notice = Some(format!("Updated {id} -> {v} (write in Radio Settings to apply)."));
                                }
                                Err(e) => actions.error = Some(e),
                            }
                        }
                    }
                }
            });
    }
}
