//! Full 7-Tab APRS Studio (`LINK-43`..`LINK-46`, `LINK-54`, `LINK-55`):
//! 1. Messages (Inbox / Outbox, retry/ack badges, live compose/send & delete)
//! 2. Quick Messages (9 editable slots + factory reset, `what::QUICK`)
//! 3. Heard Stations (callsign, symbol, age, digipeater path, speed/course/alt, comment)
//! 4. Interactive Pan/Zoom Vector Map (world graticule + coastlines, heard stations, waypoints, QTH)
//! 5. Waypoints (up to 2,032 slots, delta sync, add/delete, CSV import/export, `what::WAYPOINT`)
//! 6. Contacts (up to 1,016 slots, search, add/rename/delete, CSV import/export, `what::CONTACT`)
//! 7. APRS Settings (`MENU 0 5`, Auto-Reply, Message Retries, dry-run diff review).

use std::collections::{BTreeMap, BTreeSet};

use egui::{Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use egui_extras::{Column, TableBuilder};
use ferrite_console_core::aprs::{Event as RadioPushEvent, Message as AprsMessage, Station as AprsStation};
use ferrite_console_core::aprs_settings;
use ferrite_console_core::lists::{self, QuickMessage, Waypoint, QUICK_COUNT};
use ferrite_console_core::settings::{Extras, Kind, Plan as SettingsPlan};
use rustplug_link_io::ContactEntry;

use crate::history::{History, Measure, Sample};
use crate::theme::{self, Palette};
use crate::units;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AprsSubTab {
    Messages,
    QuickMessages,
    Heard,
    Map,
    Waypoints,
    Contacts,
    Settings,
}

#[derive(Default)]
pub struct AprsUiActions {
    pub refresh_aprs: bool,
    pub send_msg: Option<(String, String)>,
    pub delete_msg: Option<(bool, String, String)>,
    pub read_quick: bool,
    pub write_quick: Option<Vec<QuickMessage>>,
    pub read_waypoints: bool,
    pub write_waypoints: Option<(Vec<Waypoint>, Vec<Waypoint>)>,
    pub import_waypoints_csv: bool,
    pub export_waypoints_csv: Option<String>,
    pub export_waypoints_gpx: Option<String>,
    pub write_contacts: Option<(Vec<ContactEntry>, Vec<String>)>,
    pub import_contacts_csv: bool,
    pub export_contacts_csv: Option<String>,
    pub write_aprs_settings: Option<(Vec<u8>, Vec<u8>, Extras, Vec<u8>, Extras)>,
    pub notice: Option<String>,
    pub error: Option<String>,
}

pub struct AprsUiState {
    pub sub: AprsSubTab,

    // Messages & Heard
    pub msgs: Vec<AprsMessage>,
    pub heard: Vec<AprsStation>,
    pub compose_to: String,
    pub compose_text: String,
    pub msg_filter: String,
    pub heard_filter: String,

    // Quick Messages (9 slots)
    pub base_quick: Vec<QuickMessage>,
    pub quick: Vec<QuickMessage>,

    // Waypoints
    pub base_waypoints: Vec<Waypoint>,
    pub waypoints: Vec<Waypoint>,
    pub wp_name: String,
    pub wp_lat: String,
    pub wp_lon: String,
    pub wp_filter: String,

    // Contacts
    pub base_contacts: Vec<ContactEntry>,
    pub contacts: Vec<ContactEntry>,
    pub ct_call: String,
    pub ct_name: String,
    pub ct_filter: String,

    // APRS Settings (`MENU 0 5`)
    pub base_aprs: Option<(Vec<u8>, Extras)>,
    pub aprs_settings: Option<(Vec<u8>, Extras)>,
    aprs_text_bufs: BTreeMap<String, String>,
    aprs_review: Option<SettingsPlan>,

    // Interactive Vector Map state
    pub map_center_lat: f64,
    pub map_center_lon: f64,
    pub map_zoom: f32,
    pub map_show_heard: bool,
    pub map_show_waypoints: bool,

    /// LINK-66: the radio's own place `(lat, lon, from_gps)` for distances; `None` until read or when it has none.
    pub me: Option<(f64, f64, bool)>,
    /// GPS-16 (MENU 0 6 4): the radio's units, refreshed from the settings record each frame.
    units: u8,

    /// Station graphs (Console decision 397): readings recorded while connected, persisted for 3 days.
    pub history: History,
    /// The station whose graphs are open under Heard.
    graph_call: Option<String>,
}

impl Default for AprsUiState {
    fn default() -> Self {
        let factories: Vec<QuickMessage> = lists::quick_factory()
            .into_iter()
            .map(|text| QuickMessage { own: false, text })
            .collect();
        Self {
            sub: AprsSubTab::Messages,
            msgs: Vec::new(),
            heard: Vec::new(),
            compose_to: String::new(),
            compose_text: String::new(),
            msg_filter: String::new(),
            heard_filter: String::new(),
            base_quick: factories.clone(),
            quick: factories,
            base_waypoints: Vec::new(),
            waypoints: Vec::new(),
            wp_name: String::new(),
            wp_lat: "49.2500".into(),
            wp_lon: "-123.1000".into(),
            wp_filter: String::new(),
            base_contacts: Vec::new(),
            contacts: Vec::new(),
            ct_call: String::new(),
            ct_name: String::new(),
            ct_filter: String::new(),
            base_aprs: None,
            aprs_settings: None,
            aprs_text_bufs: BTreeMap::new(),
            aprs_review: None,
            map_center_lat: 38.0,
            map_center_lon: -95.0,
            map_zoom: 1.8,
            map_show_heard: true,
            map_show_waypoints: true,
            me: None,
            units: units::METRIC,
            history: History::default(),
            graph_call: None,
        }
    }
}

impl AprsUiState {
    pub fn on_push_event(&mut self, ev: &RadioPushEvent) {
        match ev {
            RadioPushEvent::Heard { station, .. } => {
                self.history.record(station, rustplug_link_io::time::unix_ms());
                self.heard.retain(|s| s.call != station.call);
                self.heard.insert(0, station.clone());
            }
            RadioPushEvent::Message { message, .. } => {
                self.msgs.insert(0, message.clone());
            }
            RadioPushEvent::MessageState { message, .. } => {
                if let Some(existing) = self
                    .msgs
                    .iter_mut()
                    .find(|m| m.inbound == message.inbound && m.peer == message.peer && m.text == message.text)
                {
                    *existing = message.clone();
                } else {
                    self.msgs.insert(0, message.clone());
                }
            }
            _ => {}
        }
    }

    /// A heard list read from the radio: shown, and each station's readings recorded for its graphs.
    pub fn set_heard(&mut self, list: Vec<AprsStation>) {
        self.history.record_all(&list, rustplug_link_io::time::unix_ms());
        self.heard = list;
    }

    pub fn set_quick(&mut self, list: Vec<QuickMessage>) {
        let mut q = list;
        if q.len() < QUICK_COUNT as usize {
            for f in lists::quick_factory().into_iter().skip(q.len()) {
                q.push(QuickMessage { own: false, text: f });
            }
        }
        self.base_quick = q.clone();
        self.quick = q;
    }

    pub fn set_waypoints(&mut self, list: Vec<Waypoint>) {
        self.base_waypoints = list.clone();
        self.waypoints = list;
    }

    pub fn set_contacts(&mut self, list: Vec<ContactEntry>) {
        self.base_contacts = list.clone();
        self.contacts = list;
    }

    pub fn set_aprs_settings(&mut self, pair: (Vec<u8>, Extras)) {
        self.base_aprs = Some(pair.clone());
        self.aprs_settings = Some(pair);
        self.aprs_text_bufs.clear();
    }

    pub fn import_contacts_csv_text(&mut self, text: &str) -> usize {
        let mut added = 0usize;
        for (idx, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || (idx == 0 && line.to_ascii_lowercase().starts_with("call")) {
                continue;
            }
            let (call_raw, name_raw) = line.split_once(',').unwrap_or((line, ""));
            let call = call_raw.trim().trim_matches('"').to_ascii_uppercase();
            let name = ContactEntry::clean_name(name_raw.trim().trim_matches('"'));
            if ContactEntry::call_ok(&call) {
                if let Some(ex) = self.contacts.iter_mut().find(|c| c.call == call) {
                    ex.name = name;
                } else {
                    self.contacts.push(ContactEntry { call, name });
                }
                added += 1;
            }
        }
        self.contacts.sort_by(|a, b| a.call.cmp(&b.call));
        added
    }

    /// Waypoints from a CSV (name,latitude,longitude[,source]) or GPX 1.1 file (decision 396); a name already in the
    /// list is replaced. Returns how many were taken.
    pub fn import_waypoints_csv_text(&mut self, text: &str) -> usize {
        if crate::gpx::looks_like_gpx(text) {
            return self.import_waypoints_gpx_text(text);
        }
        let mut added = 0usize;
        for (idx, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || (idx == 0 && line.to_ascii_lowercase().starts_with("name")) {
                continue;
            }
            let cols: Vec<&str> = line.split(',').collect();
            if cols.len() < 3 {
                continue;
            }
            let name: String = cols[0].trim().trim_matches('"').chars().take(16).collect();
            let Ok(lat_deg) = cols[1].trim().parse::<f64>() else { continue };
            let Ok(lon_deg) = cols[2].trim().parse::<f64>() else { continue };
            let src = cols
                .get(3)
                .map(|s| s.trim().trim_matches('"'))
                .filter(|s| !s.is_empty())
                .unwrap_or("link")
                .to_string();
            let wp = Waypoint {
                name,
                lat: (lat_deg * 1e7).round() as i32,
                lon: (lon_deg * 1e7).round() as i32,
                source: src,
            };
            if lists::check_waypoint(&wp).is_none() {
                if let Some(ex) = self.waypoints.iter_mut().find(|w| w.name == wp.name) {
                    *ex = wp;
                } else {
                    self.waypoints.push(wp);
                }
                added += 1;
            }
        }
        added
    }

    fn import_waypoints_gpx_text(&mut self, text: &str) -> usize {
        let mut added = 0usize;
        for pt in crate::gpx::parse(text) {
            let wp = Waypoint {
                name: pt.name,
                lat: (pt.lat * 1e7).round() as i32,
                lon: (pt.lon * 1e7).round() as i32,
                source: "link".into(),
            };
            if lists::check_waypoint(&wp).is_some() {
                continue;
            }
            if let Some(ex) = self.waypoints.iter_mut().find(|w| w.name == wp.name) {
                *ex = wp;
            } else {
                self.waypoints.push(wp);
            }
            added += 1;
        }
        added
    }

    pub fn render_sub_tabs(&mut self, ctx: &egui::Context, p: Palette) {
        let tab_frame = Frame::new()
            .fill(p.bg)
            .stroke(Stroke::new(1.0_f32, p.line))
            .inner_margin(Margin::symmetric(20, 0));
        egui::TopBottomPanel::top("aprs_sub_tabs")
            .frame(tab_frame)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let unread = self.msgs.iter().filter(|m| m.state == "unread").count();
                    let msg_lbl = if unread > 0 {
                        format!("Messages ({} · {unread} new)", self.msgs.len())
                    } else {
                        format!("Messages ({})", self.msgs.len())
                    };
                    if theme::sub_tab_button(ui, &msg_lbl, self.sub == AprsSubTab::Messages, p) {
                        self.sub = AprsSubTab::Messages;
                    }
                    if theme::sub_tab_button(ui, "Quick messages", self.sub == AprsSubTab::QuickMessages, p) {
                        self.sub = AprsSubTab::QuickMessages;
                    }
                    let hd_lbl = format!("Heard ({})", self.heard.len());
                    if theme::sub_tab_button(ui, &hd_lbl, self.sub == AprsSubTab::Heard, p) {
                        self.sub = AprsSubTab::Heard;
                    }
                    if theme::sub_tab_button(ui, "Map", self.sub == AprsSubTab::Map, p) {
                        self.sub = AprsSubTab::Map;
                    }
                    let wp_lbl = format!("Waypoints ({})", self.waypoints.len());
                    if theme::sub_tab_button(ui, &wp_lbl, self.sub == AprsSubTab::Waypoints, p) {
                        self.sub = AprsSubTab::Waypoints;
                    }
                    let ct_lbl = format!("Contacts ({})", self.contacts.len());
                    if theme::sub_tab_button(ui, &ct_lbl, self.sub == AprsSubTab::Contacts, p) {
                        self.sub = AprsSubTab::Contacts;
                    }
                    if theme::sub_tab_button(ui, "Settings", self.sub == AprsSubTab::Settings, p) {
                        self.sub = AprsSubTab::Settings;
                    }
                });
            });
    }

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        settings_rec: &[u8],
        connected: bool,
        busy: bool,
        p: Palette,
    ) -> AprsUiActions {
        let mut actions = AprsUiActions::default();
        self.units = units::of_settings(settings_rec);

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ctx, |ui| match self.sub {
                AprsSubTab::Messages => self.render_messages(ui, connected, busy, p, &mut actions),
                AprsSubTab::QuickMessages => self.render_quick(ui, connected, busy, p, &mut actions),
                AprsSubTab::Heard => self.render_heard(ui, connected, busy, p, &mut actions),
                AprsSubTab::Map => self.render_map(ui, p),
                AprsSubTab::Waypoints => self.render_waypoints(ui, connected, busy, p, &mut actions),
                AprsSubTab::Contacts => self.render_contacts(ui, connected, busy, p, &mut actions),
                AprsSubTab::Settings => {
                    self.render_aprs_settings(ctx, ui, settings_rec, connected, busy, p, &mut actions);
                }
            });

        actions
    }

    fn render_messages(
        &mut self,
        ui: &mut egui::Ui,
        connected: bool,
        busy: bool,
        p: Palette,
        actions: &mut AprsUiActions,
    ) {
        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("To Callsign:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.compose_to)
                        .desired_width(105.0)
                        .hint_text("VE7ABC-7"),
                );
                ui.label("Message:");
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.compose_text)
                        .desired_width(320.0)
                        .hint_text("Up to 67 ASCII characters…"),
                );
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                // Quick-message picker menu
                let quick_texts: Vec<String> = self
                    .quick
                    .iter()
                    .map(|q| q.text.clone())
                    .filter(|t| !t.is_empty())
                    .collect();
                ui.menu_button("Quick ▾", |ui| {
                    for qt in &quick_texts {
                        if ui.button(qt).clicked() {
                            self.compose_text = qt.clone();
                            ui.close_menu();
                        }
                    }
                });

                if (ui
                    .add_enabled(
                        connected && !busy && !self.compose_to.trim().is_empty() && !self.compose_text.trim().is_empty(),
                        theme::primary_button("Send APRS Message", p),
                    )
                    .clicked()
                    || enter)
                    && connected
                    && !self.compose_to.trim().is_empty()
                    && !self.compose_text.trim().is_empty()
                {
                    actions.send_msg = Some((
                        self.compose_to.trim().to_ascii_uppercase(),
                        self.compose_text.trim().to_string(),
                    ));
                    self.compose_text.clear();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(connected && !busy, egui::Button::new("↻ Refresh")).clicked() {
                        actions.refresh_aprs = true;
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.msg_filter)
                            .desired_width(150.0)
                            .hint_text("Filter peer or text…"),
                    );
                });
            });
        });

        ui.add_space(10.0);

        let q = self.msg_filter.trim().to_ascii_lowercase();
        let filtered: Vec<&AprsMessage> = self
            .msgs
            .iter()
            .filter(|m| {
                q.is_empty()
                    || m.peer.to_ascii_lowercase().contains(&q)
                    || m.text.to_ascii_lowercase().contains(&q)
            })
            .collect();

        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                if filtered.is_empty() {
                    ui.label(RichText::new("No APRS messages in radio mailbox.").color(p.sub));
                    return;
                }
                let mut del_req: Option<(bool, String, String)> = None;
                let mut reply_to: Option<String> = None;

                TableBuilder::new(ui)
                    .id_salt("aprs_msgs_table")
                    .striped(true)
                    .resizable(true)
                    .column(Column::exact(52.0))
                    .column(Column::exact(100.0))
                    .column(Column::exact(92.0))
                    .column(Column::exact(84.0))
                    .column(Column::remainder().at_least(220.0))
                    .column(Column::exact(115.0))
                    .header(24.0, |mut h| {
                        for col in ["Dir", "Peer", "State", "Age", "Message Text", "Actions"] {
                            h.col(|ui| {
                                ui.strong(col);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(26.0, filtered.len(), |mut row| {
                            let m = filtered[row.index()];
                            row.col(|ui| {
                                ui.colored_label(
                                    if m.inbound { p.green } else { p.accent },
                                    if m.inbound { "← IN" } else { "→ OUT" },
                                );
                            });
                            row.col(|ui| {
                                ui.monospace(&m.peer);
                            });
                            row.col(|ui| {
                                let st = if m.tries > 0 && m.state == "retrying" {
                                    format!("retry #{}", m.tries)
                                } else {
                                    m.state.clone()
                                };
                                ui.label(st);
                            });
                            row.col(|ui| {
                                ui.label(fmt_ago(m.ago_s));
                            });
                            row.col(|ui| {
                                ui.label(&m.text);
                            });
                            row.col(|ui| {
                                ui.horizontal(|ui| {
                                    if ui.small_button("Reply").clicked() {
                                        reply_to = Some(m.peer.clone());
                                    }
                                    if ui
                                        .add_enabled(connected && !busy, egui::Button::new("✕").small())
                                        .on_hover_text("Delete from radio")
                                        .clicked()
                                    {
                                        del_req = Some((m.inbound, m.peer.clone(), m.text.clone()));
                                    }
                                });
                            });
                        });
                    });

                if let Some(call) = reply_to {
                    self.compose_to = call;
                }
                if let Some(d) = del_req {
                    actions.delete_msg = Some(d);
                }
            });
    }

    fn render_quick(
        &mut self,
        ui: &mut egui::Ui,
        connected: bool,
        busy: bool,
        p: Palette,
        actions: &mut AprsUiActions,
    ) {
        let factories = lists::quick_factory();
        let pending = self
            .base_quick
            .iter()
            .zip(self.quick.iter())
            .filter(|(a, b)| a != b)
            .count();

        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Quick Messages (9 Canned APRS Texts · LINK-54)");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let wlbl = if pending > 0 {
                        format!("Write Quick ({pending})…")
                    } else {
                        "Write Quick".into()
                    };
                    if ui
                        .add_enabled(connected && !busy && pending > 0, theme::primary_button(wlbl, p))
                        .clicked()
                    {
                        actions.write_quick = Some(self.quick.clone());
                    }
                    if ui.button("Reset All to Factory").clicked() {
                        for (i, f) in factories.iter().enumerate() {
                            if let Some(slot) = self.quick.get_mut(i) {
                                slot.own = false;
                                slot.text = f.clone();
                            }
                        }
                    }
                    if ui.add_enabled(connected && !busy, egui::Button::new("Read")).clicked() {
                        actions.read_quick = true;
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
                for (i, qm) in self.quick.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.monospace(format!("#{}", i + 1));
                        let prev_own = qm.own;
                        ui.checkbox(&mut qm.own, "Custom");
                        if !qm.own && prev_own {
                            if let Some(def) = factories.get(i) {
                                qm.text = def.clone();
                            }
                        }
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut qm.text)
                                    .desired_width(420.0)
                                    .hint_text("Up to 67 printable ASCII characters"),
                            )
                            .changed()
                        {
                            qm.own = true;
                        }
                        if let Some(why) = lists::check_quick(qm) {
                            ui.colored_label(p.red, format!("⚠ {why}"));
                        } else {
                            ui.colored_label(p.sub, if qm.own { "Owner" } else { "Factory" });
                        }
                    });
                }
            });
    }

    fn render_heard(
        &mut self,
        ui: &mut egui::Ui,
        connected: bool,
        busy: bool,
        p: Palette,
        actions: &mut AprsUiActions,
    ) {
        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("Heard APRS Stations ({})", self.heard.len()));
                ui.add(
                    egui::TextEdit::singleline(&mut self.heard_filter)
                        .desired_width(200.0)
                        .hint_text("Filter callsign, comment, path…"),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(connected && !busy, egui::Button::new("↻ Refresh")).clicked() {
                        actions.refresh_aprs = true;
                    }
                });
            });
        });

        ui.add_space(10.0);
        self.render_station_graphs(ui, p);

        let q = self.heard_filter.trim().to_ascii_lowercase();
        let rows: Vec<&AprsStation> = self
            .heard
            .iter()
            .filter(|s| {
                q.is_empty()
                    || s.call.to_ascii_lowercase().contains(&q)
                    || s.comment.to_ascii_lowercase().contains(&q)
                    || s.path.to_ascii_lowercase().contains(&q)
            })
            .collect();

        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                let mut focus_map: Option<(f64, f64)> = None;
                let mut msg_call: Option<String> = None;
                let mut graph_req: Option<String> = None;
                let (me, u) = (self.me, self.units);
                match me {
                    Some((lat, lon, gps)) => {
                        ui.weak(format!(
                            "Distances from the radio's {} ({lat:.4}, {lon:.4}), in its units (MENU 0 6 4).",
                            if gps { "GPS fix" } else { "fixed position" }
                        ));
                    }
                    None => {
                        ui.weak("The radio has no position: no distances.");
                    }
                }

                TableBuilder::new(ui)
                    .id_salt("aprs_heard_table")
                    .striped(true)
                    .resizable(true)
                    .column(Column::exact(100.0))
                    .column(Column::exact(76.0))
                    .column(Column::exact(74.0))
                    .column(Column::exact(48.0))
                    .column(Column::exact(150.0))
                    .column(Column::exact(84.0))
                    .column(Column::exact(190.0))
                    .column(Column::exact(120.0))
                    .column(Column::remainder().at_least(160.0))
                    .header(24.0, |mut h| {
                        for col in ["Callsign", "Symbol", "Last Heard", "Pkts", "Position", "Distance", "Speed / Alt", "Path", "Comment & Actions"] {
                            h.col(|ui| {
                                ui.strong(col);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(25.0, rows.len(), |mut row| {
                            let s = rows[row.index()];
                            row.col(|ui| {
                                ui.monospace(&s.call);
                            });
                            row.col(|ui| {
                                ui.label(&s.symbol_name);
                            });
                            row.col(|ui| {
                                ui.label(fmt_ago(s.ago_s));
                            });
                            row.col(|ui| {
                                ui.label(format!("{}", s.times));
                            });
                            row.col(|ui| {
                                if let (Some(lat), Some(lon)) = (s.lat, s.lon) {
                                    if ui
                                        .small_button(format!("{lat:.4}, {lon:.4}"))
                                        .on_hover_text("Show on APRS Map")
                                        .clicked()
                                    {
                                        focus_map = Some((lat, lon));
                                    }
                                } else {
                                    ui.label("—");
                                }
                            });
                            row.col(|ui| match (me, s.lat, s.lon) {
                                (Some((mlat, mlon, _)), Some(lat), Some(lon)) => {
                                    ui.label(units::dist_bearing((mlat, mlon), (lat, lon), u));
                                }
                                _ => {
                                    ui.weak("—");
                                }
                            });
                            row.col(|ui| {
                                let mut parts = Vec::new();
                                if let Some(sp) = s.speed.filter(|&v| v > 0) {
                                    let (v, unit) = units::speed_in(sp as f64, u);
                                    let course = s.course.map(|c| format!(" {c}°")).unwrap_or_default();
                                    parts.push(format!("{} {unit}{course}", v.round() as i64));
                                }
                                if let Some(alt) = s.alt_m {
                                    let (v, unit) = units::alt_in(alt as f64, u);
                                    parts.push(format!("{} {unit}", v.round() as i64));
                                }
                                ui.label(parts.join(" · "));
                            });
                            row.col(|ui| {
                                ui.monospace(if s.path.is_empty() { "direct" } else { &s.path });
                            });
                            row.col(|ui| {
                                ui.horizontal(|ui| {
                                    if ui.small_button("Msg").clicked() {
                                        msg_call = Some(s.call.clone());
                                    }
                                    let n = self.history.of(&s.call).len();
                                    if ui
                                        .add_enabled(n > 0, egui::Button::new("Graphs").small())
                                        .on_hover_text(format!("{n} readings recorded while connected"))
                                        .on_disabled_hover_text("No speed, altitude or weather recorded for this station yet")
                                        .clicked()
                                    {
                                        graph_req = Some(s.call.clone());
                                    }
                                    ui.label(&s.comment);
                                });
                            });
                        });
                    });

                if let Some((lat, lon)) = focus_map {
                    self.map_center_lat = lat;
                    self.map_center_lon = lon;
                    self.map_zoom = 7.0;
                    self.sub = AprsSubTab::Map;
                }
                if let Some(call) = msg_call {
                    self.compose_to = call;
                    self.sub = AprsSubTab::Messages;
                }
                if let Some(call) = graph_req {
                    self.graph_call = if self.graph_call.as_deref() == Some(call.as_str()) { None } else { Some(call) };
                }
            });
    }

    /// Station graphs (Console decision 397): one small chart per measure the station sends, in the radio's units.
    fn render_station_graphs(&mut self, ui: &mut egui::Ui, p: Palette) {
        let Some(call) = self.graph_call.clone() else { return };
        let samples: Vec<Sample> = self.history.of(&call).to_vec();
        let u = self.units;
        let mut close = false;
        let mut forget = false;
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(format!("{call}: station graphs"));
                    ui.weak(format!("{} readings", samples.len()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("✕ Close").clicked() {
                            close = true;
                        }
                        if ui
                            .small_button("Forget all recorded readings")
                            .on_hover_text("Clears the station graphs kept on this computer for every station")
                            .clicked()
                        {
                            forget = true;
                        }
                    });
                });
                if samples.len() < 2 {
                    ui.weak(
                        "The radio keeps only the latest; RustPlug records each reading it sees while connected, \
                         for 3 days, and draws them here.",
                    );
                }
                let charts: Vec<(Measure, Vec<(f64, f64)>, &'static str)> = Measure::ALL
                    .iter()
                    .filter_map(|&m| {
                        let pts: Vec<(f64, f64)> =
                            samples.iter().filter_map(|s| m.get(s).map(|v| (s.t, m.convert(v, u).0))).collect();
                        (!pts.is_empty()).then(|| (m, pts, m.convert(0.0, u).1))
                    })
                    .collect();
                // as many 280 px charts a row as fit, then the next row
                let per_row = ((ui.available_width() + 12.0) / (CHART_W + 12.0)).floor().max(1.0) as usize;
                for row in charts.chunks(per_row) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        for (m, pts, unit) in row {
                            line_chart(ui, p, m.title(), unit, m.digits(), pts);
                        }
                    });
                    ui.add_space(6.0);
                }
            });
        if close {
            self.graph_call = None;
        }
        if forget {
            self.history.forget();
            self.graph_call = None;
        }
        ui.add_space(8.0);
    }

    fn render_map(&mut self, ui: &mut egui::Ui, p: Palette) {
        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("APRS Station & Waypoint Vector Map");
                ui.checkbox(&mut self.map_show_heard, format!("Heard Stations ({})", self.heard.len()));
                ui.checkbox(&mut self.map_show_waypoints, format!("Waypoints ({})", self.waypoints.len()));
                ui.add(egui::Slider::new(&mut self.map_zoom, 1.0..=30.0).logarithmic(true).text("Zoom"));
                if ui.small_button("Fit All").clicked() {
                    if let Some((lat, lon)) = self
                        .heard
                        .iter()
                        .find_map(|s| s.lat.zip(s.lon))
                        .or_else(|| self.waypoints.first().map(|w| (w.lat as f64 / 1e7, w.lon as f64 / 1e7)))
                    {
                        self.map_center_lat = lat;
                        self.map_center_lon = lon;
                        self.map_zoom = 5.0;
                    } else {
                        self.map_center_lat = 20.0;
                        self.map_center_lon = 0.0;
                        self.map_zoom = 1.0;
                    }
                }
                ui.label(
                    RichText::new("Drag to pan · Mouse wheel to zoom")
                        .small()
                        .color(p.sub),
                );
            });
        });

        ui.add_space(8.0);

        let avail = ui.available_size_before_wrap();
        let size = Vec2::new(avail.x.max(400.0), avail.y.max(360.0));
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 8.0, Color32::from_rgb(13, 21, 32));
        painter.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, p.line), egui::StrokeKind::Inside);

        let span_lon = (360.0 / self.map_zoom as f64).clamp(0.2, 360.0);
        let span_lat = (span_lon * (rect.height() as f64 / rect.width().max(1.0) as f64)).clamp(0.1, 180.0);

        if resp.dragged() {
            let d = resp.drag_delta();
            self.map_center_lon -= (d.x as f64 / rect.width() as f64) * span_lon;
            self.map_center_lat += (d.y as f64 / rect.height() as f64) * span_lat;
            self.map_center_lat = self.map_center_lat.clamp(-85.0, 85.0);
            if self.map_center_lon > 180.0 {
                self.map_center_lon -= 360.0;
            } else if self.map_center_lon < -180.0 {
                self.map_center_lon += 360.0;
            }
        }
        if resp.hovered() {
            let sy = ui.input(|i| i.smooth_scroll_delta.y);
            if sy.abs() > 1.0 {
                self.map_zoom = (self.map_zoom * (1.0 + sy * 0.003)).clamp(1.0, 40.0);
            }
        }

        let project = |lat: f64, lon: f64| -> Pos2 {
            let mut dlon = lon - self.map_center_lon;
            while dlon > 180.0 {
                dlon -= 360.0;
            }
            while dlon < -180.0 {
                dlon += 360.0;
            }
            let x = rect.center().x + ((dlon / span_lon) as f32) * rect.width();
            let y = rect.center().y - (((lat - self.map_center_lat) / span_lat) as f32) * rect.height();
            Pos2::new(x, y)
        };

        // Graticule grid lines
        let step_deg = if self.map_zoom > 10.0 {
            1.0
        } else if self.map_zoom > 3.5 {
            5.0
        } else {
            30.0
        };
        let grid_col = Color32::from_rgba_unmultiplied(90, 120, 155, 45);
        let mut glon = -180.0;
        while glon <= 180.0 {
            let p0 = project(85.0, glon);
            let p1 = project(-85.0, glon);
            if rect.x_range().contains(p0.x) {
                painter.line_segment([Pos2::new(p0.x, rect.top()), Pos2::new(p1.x, rect.bottom())], Stroke::new(1.0_f32, grid_col));
            }
            glon += step_deg;
        }
        let mut glat = -80.0;
        while glat <= 80.0 {
            let p0 = project(glat, self.map_center_lon);
            if rect.y_range().contains(p0.y) {
                painter.line_segment([Pos2::new(rect.left(), p0.y), Pos2::new(rect.right(), p0.y)], Stroke::new(1.0_f32, grid_col));
            }
            glat += step_deg;
        }

        // Simplified continent outlines so orientation is immediately clear
        draw_world_outlines(&painter, rect, &project);

        // Plot Waypoints
        if self.map_show_waypoints {
            for w in &self.waypoints {
                let lat = w.lat as f64 / 1e7;
                let lon = w.lon as f64 / 1e7;
                let pt = project(lat, lon);
                if rect.contains(pt) {
                    painter.rect_filled(
                        Rect::from_center_size(pt, Vec2::splat(7.0)),
                        1.5,
                        Color32::from_rgb(94, 196, 255),
                    );
                    painter.text(
                        pt + Vec2::new(6.0, -2.0),
                        egui::Align2::LEFT_CENTER,
                        &w.name,
                        FontId::monospace(11.0),
                        Color32::from_rgb(165, 222, 255),
                    );
                }
            }
        }

        // Plot Heard APRS Stations
        if self.map_show_heard {
            for s in &self.heard {
                if let (Some(lat), Some(lon)) = (s.lat, s.lon) {
                    let pt = project(lat, lon);
                    if rect.contains(pt) {
                        painter.circle_filled(pt, 5.5, Color32::from_rgb(240, 172, 62));
                        painter.circle_stroke(pt, 5.5, Stroke::new(1.2_f32, Color32::BLACK));
                        let dist = self
                            .me
                            .map(|(mlat, mlon, _)| format!(" · {}", units::dist_bearing((mlat, mlon), (lat, lon), self.units)))
                            .unwrap_or_default();
                        painter.text(
                            pt + Vec2::new(7.0, 0.0),
                            egui::Align2::LEFT_CENTER,
                            format!("{} ({}){dist}", s.call, s.symbol_name),
                            FontId::monospace(11.5),
                            Color32::WHITE,
                        );
                    }
                }
            }
        }

        // The radio's own place (LINK-66)
        if let Some((lat, lon, _)) = self.me {
            let pt = project(lat, lon);
            if rect.contains(pt) {
                painter.circle_stroke(pt, 8.0, Stroke::new(2.0_f32, Color32::from_rgb(110, 231, 140)));
                painter.circle_filled(pt, 3.0, Color32::from_rgb(110, 231, 140));
                painter.text(
                    pt + Vec2::new(10.0, -8.0),
                    egui::Align2::LEFT_CENTER,
                    "This radio",
                    FontId::proportional(11.5),
                    Color32::from_rgb(170, 245, 190),
                );
            }
        }
    }

    fn render_waypoints(
        &mut self,
        ui: &mut egui::Ui,
        connected: bool,
        busy: bool,
        p: Palette,
        actions: &mut AprsUiActions,
    ) {
        let delta_ops = lists::waypoint_writes(&self.base_waypoints, &self.waypoints).len();

        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Name:");
                ui.add(egui::TextEdit::singleline(&mut self.wp_name).desired_width(120.0).hint_text("SUMMIT-1"));
                ui.label("Lat:");
                ui.add(egui::TextEdit::singleline(&mut self.wp_lat).desired_width(86.0));
                ui.label("Lon:");
                ui.add(egui::TextEdit::singleline(&mut self.wp_lon).desired_width(92.0));
                if ui.button("+ Add Waypoint").clicked() {
                    match (self.wp_lat.trim().parse::<f64>(), self.wp_lon.trim().parse::<f64>()) {
                        (Ok(lat), Ok(lon)) => {
                            let wp = Waypoint {
                                name: self.wp_name.trim().to_string(),
                                lat: (lat * 1e7).round() as i32,
                                lon: (lon * 1e7).round() as i32,
                                source: "link".into(),
                            };
                            if let Some(why) = lists::check_waypoint(&wp) {
                                actions.error = Some(format!("Waypoint invalid: {why}"));
                            } else {
                                self.waypoints.push(wp);
                                self.wp_name.clear();
                            }
                        }
                        _ => actions.error = Some("Enter decimal latitude and longitude.".into()),
                    }
                }

                ui.separator();
                if ui.button("Import CSV / GPX…").on_hover_text("CSV (name,latitude,longitude) or GPX 1.1 waypoints").clicked() {
                    actions.import_waypoints_csv = true;
                }
                if ui
                    .add_enabled(!self.waypoints.is_empty(), egui::Button::new("Export CSV…"))
                    .clicked()
                {
                    let mut csv = String::from("name,latitude,longitude,source\r\n");
                    for w in &self.waypoints {
                        csv.push_str(&format!(
                            "\"{}\",{:.6},{:.6},{}\r\n",
                            w.name.replace('"', "\"\""),
                            w.lat as f64 / 1e7,
                            w.lon as f64 / 1e7,
                            w.source
                        ));
                    }
                    actions.export_waypoints_csv = Some(csv);
                }
                if ui
                    .add_enabled(!self.waypoints.is_empty(), egui::Button::new("Export GPX…"))
                    .clicked()
                {
                    let pts: Vec<crate::gpx::GpxPoint> = self
                        .waypoints
                        .iter()
                        .map(|w| crate::gpx::GpxPoint { name: w.name.clone(), lat: w.lat as f64 / 1e7, lon: w.lon as f64 / 1e7 })
                        .collect();
                    actions.export_waypoints_gpx = Some(crate::gpx::to_gpx(&pts, "RustPlug"));
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let wlbl = if delta_ops > 0 {
                        format!("Write Waypoints ({delta_ops})…")
                    } else {
                        "Write Waypoints".into()
                    };
                    if ui
                        .add_enabled(connected && !busy && delta_ops > 0, theme::primary_button(wlbl, p))
                        .clicked()
                    {
                        actions.write_waypoints = Some((self.base_waypoints.clone(), self.waypoints.clone()));
                    }
                    if ui.add_enabled(connected && !busy, egui::Button::new("Read")).clicked() {
                        actions.read_waypoints = true;
                    }
                    ui.add(egui::TextEdit::singleline(&mut self.wp_filter).desired_width(140.0).hint_text("Search…"));
                });
            });
        });

        ui.add_space(10.0);

        let q = self.wp_filter.trim().to_ascii_lowercase();
        let vis: Vec<usize> = self
            .waypoints
            .iter()
            .enumerate()
            .filter(|(_, w)| q.is_empty() || w.name.to_ascii_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect();

        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                let mut del_idx: Option<usize> = None;
                let mut focus_map: Option<(f64, f64)> = None;
                let (me, u) = (self.me, self.units);

                TableBuilder::new(ui)
                    .id_salt("waypoints_table")
                    .striped(true)
                    .resizable(true)
                    .column(Column::exact(48.0))
                    .column(Column::exact(180.0))
                    .column(Column::exact(110.0))
                    .column(Column::exact(110.0))
                    .column(Column::exact(96.0))
                    .column(Column::exact(84.0))
                    .column(Column::remainder().at_least(120.0))
                    .header(24.0, |mut h| {
                        for col in ["#", "Name", "Latitude", "Longitude", "Distance", "Source", "Actions"] {
                            h.col(|ui| {
                                ui.strong(col);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(25.0, vis.len(), |mut row| {
                            let idx = vis[row.index()];
                            let w = &self.waypoints[idx];
                            let lat = w.lat as f64 / 1e7;
                            let lon = w.lon as f64 / 1e7;
                            row.col(|ui| {
                                ui.label(format!("{}", idx + 1));
                            });
                            row.col(|ui| {
                                ui.monospace(&w.name);
                            });
                            row.col(|ui| {
                                ui.monospace(format!("{lat:.5}"));
                            });
                            row.col(|ui| {
                                ui.monospace(format!("{lon:.5}"));
                            });
                            row.col(|ui| match me {
                                Some((mlat, mlon, _)) => {
                                    ui.label(units::dist_bearing((mlat, mlon), (lat, lon), u));
                                }
                                None => {
                                    ui.weak("—");
                                }
                            });
                            row.col(|ui| {
                                ui.label(&w.source);
                            });
                            row.col(|ui| {
                                ui.horizontal(|ui| {
                                    if ui.small_button("Map").clicked() {
                                        focus_map = Some((lat, lon));
                                    }
                                    if ui.small_button(RichText::new("Delete").color(p.red)).clicked() {
                                        del_idx = Some(idx);
                                    }
                                });
                            });
                        });
                    });

                if let Some((lat, lon)) = focus_map {
                    self.map_center_lat = lat;
                    self.map_center_lon = lon;
                    self.map_zoom = 7.0;
                    self.sub = AprsSubTab::Map;
                }
                if let Some(i) = del_idx {
                    self.waypoints.remove(i);
                }
            });
    }

    fn render_contacts(
        &mut self,
        ui: &mut egui::Ui,
        connected: bool,
        busy: bool,
        p: Palette,
        actions: &mut AprsUiActions,
    ) {
        let base_calls: BTreeMap<&str, &str> = self
            .base_contacts
            .iter()
            .map(|c| (c.call.as_str(), c.name.as_str()))
            .collect();
        let cur_calls: BTreeSet<&str> = self.contacts.iter().map(|c| c.call.as_str()).collect();
        let save_list: Vec<ContactEntry> = self
            .contacts
            .iter()
            .filter(|c| base_calls.get(c.call.as_str()).copied() != Some(c.name.as_str()))
            .cloned()
            .collect();
        let del_list: Vec<String> = self
            .base_contacts
            .iter()
            .filter(|c| !cur_calls.contains(c.call.as_str()))
            .map(|c| c.call.clone())
            .collect();
        let pending = save_list.len() + del_list.len();

        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Callsign:");
                ui.add(egui::TextEdit::singleline(&mut self.ct_call).desired_width(105.0).hint_text("VE7XYZ-7"));
                ui.label("Name:");
                ui.add(egui::TextEdit::singleline(&mut self.ct_name).desired_width(140.0).hint_text("Max 12 chars"));
                if ui.button("+ Add / Update").clicked() {
                    let call = self.ct_call.trim().to_ascii_uppercase();
                    if !ContactEntry::call_ok(&call) {
                        actions.error = Some("Callsign must be 3–9 uppercase letters, digits, or '-'.".into());
                    } else {
                        let name = ContactEntry::clean_name(&self.ct_name);
                        if let Some(ex) = self.contacts.iter_mut().find(|c| c.call == call) {
                            ex.name = name;
                        } else {
                            self.contacts.push(ContactEntry { call, name });
                            self.contacts.sort_by(|a, b| a.call.cmp(&b.call));
                        }
                        self.ct_call.clear();
                        self.ct_name.clear();
                    }
                }

                ui.separator();
                if ui.button("Import CSV…").clicked() {
                    actions.import_contacts_csv = true;
                }
                if ui
                    .add_enabled(!self.contacts.is_empty(), egui::Button::new("Export CSV…"))
                    .clicked()
                {
                    let mut csv = String::from("callsign,name\r\n");
                    for c in &self.contacts {
                        csv.push_str(&format!("{},\"{}\"\r\n", c.call, c.name.replace('"', "\"\"")));
                    }
                    actions.export_contacts_csv = Some(csv);
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let wlbl = if pending > 0 {
                        format!("Write Contacts ({pending})…")
                    } else {
                        "Write Contacts".into()
                    };
                    if ui
                        .add_enabled(connected && !busy && pending > 0, theme::primary_button(wlbl, p))
                        .clicked()
                    {
                        actions.write_contacts = Some((save_list, del_list));
                    }
                    if ui.add_enabled(connected && !busy, egui::Button::new("Read")).clicked() {
                        actions.refresh_aprs = true;
                    }
                    ui.add(egui::TextEdit::singleline(&mut self.ct_filter).desired_width(140.0).hint_text("Search…"));
                });
            });
        });

        ui.add_space(10.0);

        let q = self.ct_filter.trim().to_ascii_lowercase();
        let vis: Vec<usize> = self
            .contacts
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                q.is_empty()
                    || c.call.to_ascii_lowercase().contains(&q)
                    || c.name.to_ascii_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect();

        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                let mut del_idx: Option<usize> = None;
                let mut msg_to: Option<String> = None;

                TableBuilder::new(ui)
                    .id_salt("aprs_contacts_table")
                    .striped(true)
                    .resizable(true)
                    .column(Column::exact(130.0))
                    .column(Column::exact(220.0))
                    .column(Column::remainder().at_least(140.0))
                    .header(24.0, |mut h| {
                        for col in ["Callsign-SSID", "Name (max 12)", "Actions"] {
                            h.col(|ui| {
                                ui.strong(col);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(26.0, vis.len(), |mut row| {
                            let idx = vis[row.index()];
                            let c = &mut self.contacts[idx];
                            row.col(|ui| {
                                ui.monospace(&c.call);
                            });
                            row.col(|ui| {
                                ui.text_edit_singleline(&mut c.name);
                            });
                            row.col(|ui| {
                                ui.horizontal(|ui| {
                                    if ui.small_button("Message").clicked() {
                                        msg_to = Some(c.call.clone());
                                    }
                                    if ui.small_button(RichText::new("Delete").color(p.red)).clicked() {
                                        del_idx = Some(idx);
                                    }
                                });
                            });
                        });
                    });

                if let Some(call) = msg_to {
                    self.compose_to = call;
                    self.sub = AprsSubTab::Messages;
                }
                if let Some(i) = del_idx {
                    self.contacts.remove(i);
                }
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn render_aprs_settings(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        settings_rec: &[u8],
        connected: bool,
        busy: bool,
        p: Palette,
        actions: &mut AprsUiActions,
    ) {
        let Some((cur_rec, cur_ex)) = self.aprs_settings.clone() else {
            ui.label(
                RichText::new("Connect to a radio (or Simulator) to read & configure APRS Settings (MENU 0 5).")
                    .color(p.sub),
            );
            return;
        };
        let (base_rec, base_ex) = self
            .base_aprs
            .clone()
            .unwrap_or_else(|| (cur_rec.clone(), cur_ex.clone()));
        let changes = aprs_settings::diff(settings_rec, &base_rec, &base_ex, &cur_rec, &cur_ex);
        let view = aprs_settings::view(settings_rec, &cur_rec, &cur_ex);

        theme::toolbar_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("APRS Settings (MENU 0 5 · Auto-Reply · Retries)");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let wlbl = if !changes.is_empty() {
                        format!("Review & Write ({})…", changes.len())
                    } else {
                        "Write APRS Settings".into()
                    };
                    if ui
                        .add_enabled(connected && !busy && !changes.is_empty(), theme::primary_button(wlbl, p))
                        .clicked()
                    {
                        self.aprs_review = Some(aprs_settings::plan(
                            settings_rec,
                            &base_rec,
                            &base_ex,
                            &cur_rec,
                            &cur_ex,
                        ));
                    }
                    if ui.add_enabled(!changes.is_empty(), egui::Button::new("Revert")).clicked() {
                        self.aprs_settings = Some((base_rec.clone(), base_ex.clone()));
                        self.aprs_text_bufs.clear();
                    }
                    if ui.add_enabled(connected && !busy, egui::Button::new("Read")).clicked() {
                        actions.refresh_aprs = true;
                    }
                });
            });
        });

        ui.add_space(8.0);
        for n in &view.notes {
            ui.colored_label(p.amber, n);
        }

        let mut apply_edit: Option<(String, String)> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0_f32, p.line))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    egui::Grid::new("aprs_settings_grid")
                        .num_columns(3)
                        .spacing([14.0, 8.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for item in &view.items {
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.monospace(RichText::new(&item.path).small().weak());
                                        ui.label(if item.changed {
                                            RichText::new(format!("• {}", item.name)).strong()
                                        } else {
                                            RichText::new(&item.name)
                                        });
                                    });
                                    if !item.help.is_empty() {
                                        ui.label(RichText::new(&item.help).small().weak());
                                    }
                                });

                                match item.kind {
                                    Kind::Pick | Kind::Level => {
                                        let mut val = item.value.clone();
                                        egui::ComboBox::from_id_salt(format!("aprs_set_{}", item.id))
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
                                            .aprs_text_bufs
                                            .entry(item.id.clone())
                                            .or_insert_with(|| item.value.clone());
                                        ui.horizontal(|ui| {
                                            let r = ui.add(
                                                egui::TextEdit::singleline(buf)
                                                    .desired_width(165.0)
                                                    .hint_text(&item.hint),
                                            );
                                            if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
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

                                ui.label(RichText::new(if !item.note.is_empty() { &item.note } else { &item.sub }).small().weak());
                                ui.end_row();
                            }
                        });
                });
        });

        if let Some((id, val)) = apply_edit {
            match aprs_settings::set(settings_rec, &cur_rec, &cur_ex, &id, &val) {
                Ok(next) => {
                    self.aprs_settings = Some(next);
                    self.aprs_text_bufs.remove(&id);
                }
                Err(e) => actions.error = Some(e),
            }
        }

        // Dry-run review modal for APRS settings
        if let Some(plan) = self.aprs_review.clone() {
            let mut close = false;
            egui::Window::new("Review APRS Settings Write")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    for c in &plan.changes {
                        ui.label(format!("{} {}: {:?} → {:?}", c.path, c.name, c.from, c.to));
                    }
                    for prob in &plan.problems {
                        ui.colored_label(p.red, format!("⚠ {}", prob.error));
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                plan.problems.is_empty() && !busy,
                                theme::primary_button("Write to Radio", p),
                            )
                            .clicked()
                        {
                            actions.write_aprs_settings = Some((
                                settings_rec.to_vec(),
                                base_rec,
                                base_ex,
                                cur_rec,
                                cur_ex,
                            ));
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            if close {
                self.aprs_review = None;
            }
        }
    }
}

/// A small time-series chart: `pts` are `(unix_ms, value)`, oldest first. Hover shows the nearest reading.
const CHART_W: f32 = 280.0;

fn line_chart(ui: &mut egui::Ui, p: Palette, title: &str, unit: &str, digits: usize, pts: &[(f64, f64)]) {
    let size = Vec2::new(CHART_W, 120.0);
    ui.vertical(|ui| {
        let last = pts.last().map(|&(_, v)| format!("{v:.digits$} {unit}")).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.strong(title);
            ui.weak(last);
        });
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, p.bg);
        painter.rect_stroke(rect, 4.0, Stroke::new(1.0_f32, p.line), egui::StrokeKind::Inside);
        let (t0, t1) = (pts.first().map_or(0.0, |x| x.0), pts.last().map_or(1.0, |x| x.0));
        let (mut lo, mut hi) = pts.iter().fold((f64::MAX, f64::MIN), |(a, b), &(_, v)| (a.min(v), b.max(v)));
        if (hi - lo).abs() < 1e-9 {
            lo -= 1.0;
            hi += 1.0;
        }
        let inner = rect.shrink2(Vec2::new(8.0, 14.0));
        let at = |t: f64, v: f64| -> Pos2 {
            let x = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.5 };
            Pos2::new(inner.left() + x as f32 * inner.width(), inner.bottom() - ((v - lo) / (hi - lo)) as f32 * inner.height())
        };
        let line: Vec<Pos2> = pts.iter().map(|&(t, v)| at(t, v)).collect();
        if line.len() > 1 {
            painter.add(egui::Shape::line(line.clone(), Stroke::new(1.6_f32, p.blue)));
        }
        for q in &line {
            painter.circle_filled(*q, 2.2, p.blue);
        }
        let small = FontId::proportional(10.0);
        painter.text(rect.left_top() + Vec2::new(4.0, 1.0), egui::Align2::LEFT_TOP, format!("{hi:.digits$}"), small.clone(), p.sub);
        painter.text(rect.left_bottom() + Vec2::new(4.0, -1.0), egui::Align2::LEFT_BOTTOM, format!("{lo:.digits$}"), small, p.sub);
        if let Some(hp) = resp.hover_pos() {
            if let Some((i, q)) = line.iter().enumerate().min_by(|a, b| (a.1.x - hp.x).abs().total_cmp(&(b.1.x - hp.x).abs())) {
                painter.circle_stroke(*q, 4.5, Stroke::new(1.5_f32, p.text));
                let ago_min = ((rustplug_link_io::time::unix_ms() - pts[i].0) / 60_000.0).max(0.0);
                let when = if ago_min < 90.0 { format!("{ago_min:.0} min ago") } else { format!("{:.1} h ago", ago_min / 60.0) };
                resp.on_hover_text(format!("{:.digits$} {unit}, {when}", pts[i].1));
            }
        }
    });
}

fn fmt_ago(ago_s: u32) -> String {
    if ago_s == u32::MAX {
        "before boot".into()
    } else if ago_s < 60 {
        format!("{ago_s}s ago")
    } else if ago_s < 3_600 {
        format!("{}m ago", ago_s / 60)
    } else if ago_s < 86_400 {
        format!("{}h ago", ago_s / 3_600)
    } else {
        format!("{}d ago", ago_s / 86_400)
    }
}

/// Coarse continental coastline polylines (`(lat, lon)`) for world map orientation.
pub fn draw_world_outlines(
    painter: &egui::Painter,
    clip: Rect,
    project: &dyn Fn(f64, f64) -> Pos2,
) {
    const LAND: &[&[(f64, f64)]] = &[
        // North America
        &[
            (70.0, -165.0), (60.0, -140.0), (49.0, -124.0), (33.0, -118.0), (19.0, -104.0),
            (8.0, -79.0), (25.0, -80.0), (35.0, -75.0), (45.0, -66.0), (55.0, -58.0), (70.0, -75.0),
            (71.0, -156.0),
        ],
        // South America
        &[
            (11.0, -75.0), (-5.0, -81.0), (-33.0, -71.0), (-54.0, -69.0), (-35.0, -54.0),
            (-5.0, -35.0), (8.0, -60.0), (11.0, -75.0),
        ],
        // Europe + Africa
        &[
            (36.0, -9.0), (43.0, -9.0), (48.0, -4.0), (58.0, 8.0), (70.0, 26.0), (60.0, 30.0),
            (45.0, 35.0), (36.0, 28.0), (31.0, 32.0), (12.0, 44.0), (-34.0, 18.0), (5.0, -8.0),
            (35.0, -6.0),
        ],
        // Asia
        &[
            (70.0, 30.0), (72.0, 130.0), (65.0, 170.0), (40.0, 140.0), (22.0, 114.0), (1.0, 104.0),
            (20.0, 88.0), (8.0, 77.0), (25.0, 62.0), (30.0, 48.0),
        ],
        // Australia
        &[
            (-12.0, 130.0), (-20.0, 118.0), (-34.0, 115.0), (-38.0, 145.0), (-27.0, 153.0),
            (-12.0, 142.0), (-12.0, 130.0),
        ],
    ];
    let stroke = Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(110, 155, 190, 95));
    for poly in LAND {
        for pair in poly.windows(2) {
            let p0 = project(pair[0].0, pair[0].1);
            let p1 = project(pair[1].0, pair[1].1);
            if (p0.x - p1.x).abs() < clip.width() * 0.48 && (clip.contains(p0) || clip.contains(p1)) {
                painter.line_segment([p0, p1], stroke);
            }
        }
    }
}
