//! Real-time Live View (`LINK-19`, `LINK-19.5`, `LINK-13.4`, `LINK-33`, `LINK-47`):
//! - 240x320 ST7789 radio display (`Home` 3-slot cards + S-meter + RDS, `Menu`/`Group` rows,
//!   `QMenu`, `Popup`/`Toast`/`Help`, `Hints`, and exact `Item` geometry)
//! - Interactive RT-950 Pro Keypad + Rotary Knob + mouse wheel + PC keyboard shortcuts + Macro runner
//!   (never remote PTT!)
//! - 12 kHz µ-law Receive Audio (`Listen`), Volume/Mute, and 16-bit PCM `.wav` Recorder
//! - High-speed 230,400-baud cable switch, VFO Slot Tuner (A/B/C), and PNG Screenshot export.

use egui::{Color32, CornerRadius, FontId, Frame, Margin, Rect, RichText, Sense, Stroke, Vec2};
use ferrite_console_core::keys::Action;
use ferrite_console_core::timing::CABLE_BAUD;
use ferrite_console_core::ui::{Item, Ui as RadioUi};

const CABLE_FAST_BAUD: u32 = 230_400;
use rustplug_fw_studio::media::{encode_rgba_png, encode_wav_i16_mono};
use rustplug_link_io::TransportKind;

use crate::audio_out::PcmPlayer;
use crate::theme::{self, Palette};
use crate::worker::ConnectedInfo;

#[derive(Clone, Debug)]
pub struct SlotTuneRequest {
    pub slot: u8,
    pub label: String,
    pub hz: u64,
    pub mode: String,
    pub tx_tone: String,
    pub rx_tone: String,
    pub shift_hz: i64,
}

#[derive(Default)]
pub struct LiveUiActions {
    pub press_keys: Vec<(String, Action)>,
    pub knob_delta: i32,
    pub tune: Option<SlotTuneRequest>,
    pub open_library: bool,
    pub refresh_once: bool,
    pub set_baud: Option<u32>,
    pub set_audio: Option<bool>,
    pub save_wav: Option<(String, Vec<u8>)>,
    pub save_png: Option<(String, Vec<u8>)>,
    pub error: Option<String>,
    pub notice: Option<String>,
}

pub struct LiveUiState {
    pub screen: Option<RadioUi>,
    pub show_keypad: bool,
    pub with_items: bool,
    pub long_press_mode: bool,
    pub scale: f32,

    // Quick VFO tune form
    pub tune_slot_idx: u8,
    pub tune_mhz: String,
    pub tune_mode: String,
    pub tune_tone: String,
    pub tune_shift_khz: String,
    pub recent_tunes: Vec<SlotTuneRequest>,

    // Key macro sequence
    pub macro_input: String,

    // 12 kHz Receive Audio + WAV Recorder
    pub listening: bool,
    pub sample_rate: u16,
    pub squelch_open: bool,
    pub audio_slot: Option<u8>,
    pub volume_pct: f32,
    pub muted: bool,
    pub recording: bool,
    pub recorded_samples: Vec<i16>,
    player: PcmPlayer,
}

impl Default for LiveUiState {
    fn default() -> Self {
        Self {
            screen: None,
            show_keypad: true,
            with_items: true,
            long_press_mode: false,
            scale: 1.75,
            tune_slot_idx: 0,
            tune_mhz: "146.520".into(),
            tune_mode: "FM".into(),
            tune_tone: String::new(),
            tune_shift_khz: "0".into(),
            recent_tunes: Vec::new(),
            macro_input: "MENU DOWN MENU".into(),
            listening: false,
            sample_rate: 12_000,
            squelch_open: false,
            audio_slot: None,
            volume_pct: 80.0,
            muted: false,
            recording: false,
            recorded_samples: Vec::new(),
            player: PcmPlayer::start(12_000),
        }
    }
}

impl LiveUiState {
    pub fn on_audio_chunk(&mut self, samples: &[i16], slot: Option<u8>, sq_open: bool) {
        self.audio_slot = slot;
        self.squelch_open = sq_open;
        if self.recording && !samples.is_empty() {
            // Cap at ~10 minutes of 12 kHz mono (~7.2M samples = 14.4 MB) so RAM stays bounded.
            if self.recorded_samples.len() < 7_200_000 {
                self.recorded_samples.extend_from_slice(samples);
            }
        }
        if self.listening && !samples.is_empty() {
            self.player.push(samples, self.volume_pct / 100.0, self.muted);
        }
    }

    pub fn on_disconnected(&mut self) {
        self.listening = false;
        self.squelch_open = false;
        self.audio_slot = None;
        self.recording = false;
    }

    pub fn record_recent_tune(&mut self, req: SlotTuneRequest) {
        self.recent_tunes.retain(|r| !(r.hz == req.hz && r.mode == req.mode));
        self.recent_tunes.insert(0, req);
        self.recent_tunes.truncate(14);
    }

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        connected: Option<&ConnectedInfo>,
        busy: bool,
        p: Palette,
    ) -> LiveUiActions {
        let mut actions = LiveUiActions::default();

        // Keyboard shortcuts when Live View is active and no text box has focus:
        if connected.is_some() && !ctx.wants_keyboard_input() {
            ctx.input(|inp| {
                let how = if inp.modifiers.shift { Action::Long } else { Action::Short };
                for (ek, name) in [
                    (egui::Key::ArrowUp, "UP"),
                    (egui::Key::ArrowDown, "DOWN"),
                    (egui::Key::ArrowLeft, "LEFT"),
                    (egui::Key::ArrowRight, "RIGHT"),
                    (egui::Key::Enter, "MENU"),
                    (egui::Key::Escape, "BACK"),
                    (egui::Key::S, "SLOT"),
                    (egui::Key::V, "VM"),
                    (egui::Key::Q, "SIDE1"),
                    (egui::Key::W, "SIDE2"),
                    (egui::Key::Num0, "0"),
                    (egui::Key::Num1, "1"),
                    (egui::Key::Num2, "2"),
                    (egui::Key::Num3, "3"),
                    (egui::Key::Num4, "4"),
                    (egui::Key::Num5, "5"),
                    (egui::Key::Num6, "6"),
                    (egui::Key::Num7, "7"),
                    (egui::Key::Num8, "8"),
                    (egui::Key::Num9, "9"),
                ] {
                    if inp.key_pressed(ek) {
                        actions.press_keys.push((name.into(), how));
                    }
                }
                if inp.key_pressed(egui::Key::OpenBracket) {
                    actions.knob_delta -= 1;
                }
                if inp.key_pressed(egui::Key::CloseBracket) {
                    actions.knob_delta += 1;
                }
            });
        }

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                // Top Live View Toolbar
                theme::toolbar_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let is_conn = connected.is_some();
                        let audio_cap = connected
                            .map(|c| (c.caps & ferrite_core::link::caps::AUDIO) != 0)
                            .unwrap_or(false);
                        let is_cable = connected
                            .map(|c| c.kind == TransportKind::Cable)
                            .unwrap_or(false);
                        let fast_baud = connected
                            .map(|c| c.baud_rate >= CABLE_FAST_BAUD)
                            .unwrap_or(false);

                        if ui
                            .add_enabled(is_conn && !busy, egui::Button::new("↻ Refresh"))
                            .clicked()
                        {
                            actions.refresh_once = true;
                        }

                        ui.checkbox(&mut self.show_keypad, "Show keypad");

                        egui::ComboBox::from_id_salt("live_scale_cb")
                            .selected_text(format!("Scale {:.2}×", self.scale))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.scale, 1.25, "1.25×");
                                ui.selectable_value(&mut self.scale, 1.50, "1.50×");
                                ui.selectable_value(&mut self.scale, 1.75, "1.75×");
                                ui.selectable_value(&mut self.scale, 2.00, "2.00×");
                            });

                        if is_cable {
                            let mut want_fast = fast_baud;
                            if ui
                                .add_enabled(!busy, egui::Checkbox::new(&mut want_fast, "230400 baud"))
                                .on_hover_text("Switch USB cable between 115200 and 230400 baud for smoother Live View & Audio")
                                .changed()
                            {
                                actions.set_baud = Some(if want_fast { CABLE_FAST_BAUD } else { CABLE_BAUD });
                            }
                        }

                        ui.separator();

                        // 12 kHz Receive Audio (`Listen`) + WAV Recorder
                        let listen_lbl = if self.listening { "🔊 Listening (Stop)" } else { "🔈 Listen (12 kHz)" };
                        if ui
                            .add_enabled(
                                is_conn && audio_cap && !busy,
                                if self.listening {
                                    theme::primary_button(listen_lbl, p)
                                } else {
                                    egui::Button::new(listen_lbl)
                                },
                            )
                            .on_disabled_hover_text("12 kHz receive audio requires USB cable or Simulator")
                            .clicked()
                        {
                            actions.set_audio = Some(!self.listening);
                        }

                        if self.listening {
                            let sq_txt = match (self.squelch_open, self.audio_slot) {
                                (true, Some(s)) => format!("Slot {} OPEN", (b'A' + s.min(2)) as char),
                                (true, None) => "SQ OPEN".into(),
                                (false, _) => "Squelched".into(),
                            };
                            ui.colored_label(
                                if self.squelch_open { p.green } else { p.sub },
                                sq_txt,
                            );
                            ui.checkbox(&mut self.muted, "Mute");
                            ui.spacing_mut().slider_width = 90.0;
                            ui.add(
                                egui::Slider::new(&mut self.volume_pct, 0.0..=125.0).suffix("%"),
                            );

                            if !self.recording {
                                if ui.button("● Record WAV").clicked() {
                                    self.recorded_samples.clear();
                                    self.recording = true;
                                }
                            } else {
                                let secs = self.recorded_samples.len() as f32 / (self.sample_rate.max(1) as f32);
                                if ui
                                    .add(theme::danger_button(format!("■ Stop & Save ({secs:.1}s)"), p))
                                    .clicked()
                                {
                                    self.recording = false;
                                    if !self.recorded_samples.is_empty() {
                                        let wav = encode_wav_i16_mono(
                                            &self.recorded_samples,
                                            self.sample_rate.max(12_000) as u32,
                                        );
                                        actions.save_wav = Some(("rt950pro-rx-audio.wav".into(), wav));
                                    }
                                }
                            }
                        }

                        ui.separator();

                        if ui.button("📚 Tune from Library…").clicked() {
                            actions.open_library = true;
                        }

                        if ui
                            .add_enabled(self.screen.is_some(), egui::Button::new("📷 Save PNG"))
                            .clicked()
                        {
                            if let Some(scr) = &self.screen {
                                let rgba = rasterize_ui_to_rgba(scr);
                                match encode_rgba_png(&rgba, 480, 640) {
                                    Ok(png) => actions.save_png = Some(("rt950pro-liveview.png".into(), png)),
                                    Err(e) => actions.error = Some(e),
                                }
                            }
                        }
                    });
                });

                ui.add_space(12.0);

                if connected.is_none() {
                    Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0_f32, p.line))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(24))
                        .show(ui, |ui| {
                            ui.heading("Connect to view and control your RT-950 Pro live");
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(
                                    "Connect via USB cable, Bluetooth, Demo Radio, or open the Hardware Simulator tab and click \"Connect Studio to Simulator\" to mirror the 240×320 screen, turn the knob, listen to 12 kHz audio, and tune slots live.",
                                )
                                .color(p.sub),
                            );
                        });
                    return;
                }

                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        // Left column: 240x320 scaled LCD Screen
                        self.render_lcd_panel(ui, p, &mut actions);

                        ui.add_space(16.0);

                        // Middle column: Interactive RT-950 Pro Keypad + Knob + Macro Sequencer
                        if self.show_keypad {
                            self.render_keypad_panel(ui, p, &mut actions);
                            ui.add_space(16.0);
                        }

                        // Right column: Direct VFO Slot Tuner + Recent Tunes + Raw UI Inspector
                        self.render_tune_and_state_panel(ui, p, &mut actions);
                    });
                });
            });

        actions
    }

    fn render_lcd_panel(&self, ui: &mut egui::Ui, p: Palette, actions: &mut LiveUiActions) {
        let s = self.scale;
        let lcd_size = Vec2::new(240.0 * s, 320.0 * s);

        Frame::new()
            .fill(Color32::from_rgb(16, 18, 22))
            .stroke(Stroke::new(2.0_f32, p.line_strong))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                let (rect, resp) = ui.allocate_exact_size(lcd_size, Sense::click_and_drag());
                let painter = ui.painter_at(rect);

                // Mouse wheel over the LCD turns the channel/menu knob!
                if resp.hovered() {
                    let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
                    if scroll_y.abs() >= 12.0 {
                        actions.knob_delta += if scroll_y > 0.0 { -1 } else { 1 };
                    }
                }

                let dark = self
                    .screen
                    .as_ref()
                    .and_then(|u| u.state.get("dark"))
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0)
                    != 0;
                let bg_col = if dark {
                    Color32::from_rgb(8, 10, 14)
                } else {
                    Color32::from_rgb(14, 17, 23)
                };
                painter.rect_filled(rect, 6.0, bg_col);

                let Some(scr) = &self.screen else {
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Waiting for UI frame…",
                        FontId::proportional(14.0 * s * 0.65),
                        Color32::from_rgb(150, 160, 175),
                    );
                    return;
                };

                // If LINK-19.5 exact drawn items are present (non-Home screens), paint them directly!
                if !scr.items.is_empty() {
                    for item in &scr.items {
                        match item {
                            Item::Rect { x, y, w, h, c } => {
                                let r = Rect::from_min_size(
                                    rect.min + Vec2::new(*x as f32 * s, *y as f32 * s),
                                    Vec2::new((*w).max(1) as f32 * s, (*h).max(1) as f32 * s),
                                );
                                painter.rect_filled(r, 0.0, rgb565_color(*c));
                            }
                            Item::Icon { x, y, w, h, c } => {
                                let center = rect.min
                                    + Vec2::new((*x as f32 + *w as f32 * 0.5) * s, (*y as f32 + *h as f32 * 0.5) * s);
                                let rad = ((*w).min(*h).max(2) as f32 * 0.45) * s;
                                painter.circle_filled(center, rad, rgb565_color(*c));
                            }
                            Item::Text { x, y, w, h, font, fg, bg, s: txt } => {
                                let r = Rect::from_min_size(
                                    rect.min + Vec2::new(*x as f32 * s, *y as f32 * s),
                                    Vec2::new((*w).max(1) as f32 * s, (*h).max(1) as f32 * s),
                                );
                                if let Some(bg16) = bg {
                                    painter.rect_filled(r, 0.0, rgb565_color(*bg16));
                                }
                                let px = match font {
                                    0 => 9.5 * s,
                                    1 => 11.5 * s,
                                    2 => 14.5 * s,
                                    _ => 18.0 * s,
                                };
                                painter.text(
                                    r.left_center(),
                                    egui::Align2::LEFT_CENTER,
                                    txt,
                                    FontId::monospace(px),
                                    rgb565_color(*fg),
                                );
                            }
                        }
                    }
                    return;
                }

                // Structured Renderer (Home 3-slot cards + Menu/List fallback + Popups + Hints)
                // 1. Status bar (y: 0..22)
                let bar_rect = Rect::from_min_size(rect.min, Vec2::new(240.0 * s, 22.0 * s));
                painter.rect_filled(bar_rect, 4.0, Color32::from_rgb(24, 29, 38));
                let title = scr
                    .screen
                    .as_ref()
                    .map(|sc| {
                        if !sc.title.is_empty() {
                            sc.title.as_str()
                        } else {
                            sc.name.as_str()
                        }
                    })
                    .unwrap_or("RT-950 Pro");
                let clock = scr
                    .bar
                    .get("clock")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let call = scr
                    .bar
                    .get("call")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let batt = scr
                    .bar
                    .get("battery")
                    .and_then(|v| v.as_i64())
                    .map(|b| format!("{b}%"))
                    .unwrap_or_default();
                let mut bar_left = if !call.is_empty() {
                    call.to_string()
                } else {
                    title.to_string()
                };
                if scr.bar.get("lock").and_then(|v| v.as_i64()).unwrap_or(0) != 0 {
                    bar_left.push_str(" 🔒");
                }
                if scr.bar.get("dry").and_then(|v| v.as_i64()).unwrap_or(0) != 0 {
                    bar_left.push_str(" DRY");
                }
                painter.text(
                    bar_rect.left_center() + Vec2::new(6.0 * s, 0.0),
                    egui::Align2::LEFT_CENTER,
                    bar_left,
                    FontId::monospace(10.5 * s),
                    Color32::from_rgb(230, 175, 75),
                );
                painter.text(
                    bar_rect.right_center() - Vec2::new(6.0 * s, 0.0),
                    egui::Align2::RIGHT_CENTER,
                    format!("{clock}  {batt}").trim(),
                    FontId::monospace(10.0 * s),
                    Color32::from_rgb(190, 200, 214),
                );

                // 2. Body: Home Cards (`scr.cards`) or Rows (`scr.rows`)
                let active_slot = scr
                    .state
                    .get("active")
                    .and_then(|v| v.as_str())
                    .unwrap_or("A");

                if !scr.cards.is_empty() {
                    let card_h = 86.0 * s;
                    for (idx, card) in scr.cards.iter().take(3).enumerate() {
                        let y0 = (26.0 + idx as f32 * 90.0) * s;
                        let crect = Rect::from_min_size(
                            rect.min + Vec2::new(6.0 * s, y0),
                            Vec2::new(228.0 * s, card_h),
                        );
                        let slot_lbl = card
                            .get("slot")
                            .and_then(|v| v.as_str())
                            .unwrap_or(["A", "B", "C"][idx]);
                        let is_act = slot_lbl == active_slot;
                        let fill = if is_act {
                            Color32::from_rgb(27, 35, 48)
                        } else {
                            Color32::from_rgb(20, 24, 32)
                        };
                        let border = if is_act {
                            Color32::from_rgb(232, 163, 60)
                        } else {
                            Color32::from_rgb(48, 56, 70)
                        };
                        painter.rect_filled(crect, 6.0 * s, fill);
                        painter.rect_stroke(crect, 6.0 * s, Stroke::new(if is_act { 2.0 } else { 1.0_f32 }, border), egui::StrokeKind::Inside);

                        let main_txt = card
                            .get("name")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .or_else(|| card.get("freq").and_then(|v| v.as_str()))
                            .or_else(|| card.get("rx").and_then(|v| v.as_str()))
                            .unwrap_or("—");
                        let sub_freq = card
                            .get("freq")
                            .or_else(|| card.get("rx"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let mode_txt = card.get("mode").and_then(|v| v.as_str()).unwrap_or("");
                        let pwr_txt = card.get("power").and_then(|v| v.as_str()).unwrap_or("");
                        let zone_txt = card.get("zone").and_then(|v| v.as_str()).unwrap_or("");

                        painter.text(
                            crect.left_top() + Vec2::new(8.0 * s, 6.0 * s),
                            egui::Align2::LEFT_TOP,
                            format!("[{slot_lbl}]  {zone_txt}"),
                            FontId::monospace(10.0 * s),
                            if is_act {
                                Color32::from_rgb(232, 163, 60)
                            } else {
                                Color32::from_rgb(145, 155, 172)
                            },
                        );
                        painter.text(
                            crect.right_top() + Vec2::new(-8.0 * s, 6.0 * s),
                            egui::Align2::RIGHT_TOP,
                            format!("{mode_txt} {pwr_txt}").trim(),
                            FontId::monospace(10.0 * s),
                            Color32::from_rgb(130, 195, 235),
                        );

                        painter.text(
                            crect.left_top() + Vec2::new(8.0 * s, 26.0 * s),
                            egui::Align2::LEFT_TOP,
                            main_txt,
                            FontId::monospace(16.5 * s),
                            Color32::WHITE,
                        );
                        if !sub_freq.is_empty() && sub_freq != main_txt {
                            painter.text(
                                crect.left_top() + Vec2::new(8.0 * s, 49.0 * s),
                                egui::Align2::LEFT_TOP,
                                format!("{sub_freq} MHz"),
                                FontId::monospace(11.0 * s),
                                Color32::from_rgb(175, 185, 200),
                            );
                        }

                        // S-meter bar
                        let s_level = card
                            .get("s")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0)
                            .clamp(0, 12) as f32;
                        let meter_bg = Rect::from_min_size(
                            crect.left_bottom() + Vec2::new(8.0 * s, -12.0 * s),
                            Vec2::new(212.0 * s, 5.0 * s),
                        );
                        painter.rect_filled(meter_bg, 2.0, Color32::from_rgb(35, 41, 52));
                        if s_level > 0.0 {
                            let fill_w = (s_level / 12.0) * 212.0 * s;
                            let m_rect = Rect::from_min_size(meter_bg.min, Vec2::new(fill_w, 5.0 * s));
                            painter.rect_filled(m_rect, 2.0, Color32::from_rgb(72, 209, 120));
                        }
                    }
                } else if !scr.rows.is_empty() {
                    let start = scr.sel.unwrap_or(0).saturating_sub(5);
                    for (vis_i, row) in scr.rows.iter().skip(start).take(10).enumerate() {
                        let y0 = (26.0 + vis_i as f32 * 26.5) * s;
                        let rrect = Rect::from_min_size(
                            rect.min + Vec2::new(4.0 * s, y0),
                            Vec2::new(232.0 * s, 24.5 * s),
                        );
                        if row.sel {
                            painter.rect_filled(rrect, 4.0 * s, Color32::from_rgb(48, 62, 86));
                        }
                        let prefix = row
                            .num
                            .filter(|&n| n > 0)
                            .map(|n| format!("{n}. "))
                            .unwrap_or_default();
                        painter.text(
                            rrect.left_center() + Vec2::new(6.0 * s, 0.0),
                            egui::Align2::LEFT_CENTER,
                            format!("{prefix}{}", row.name),
                            FontId::proportional(11.5 * s),
                            if row.grey {
                                Color32::from_rgb(120, 128, 140)
                            } else {
                                Color32::WHITE
                            },
                        );
                        if !row.value.is_empty() {
                            painter.text(
                                rrect.right_center() - Vec2::new(6.0 * s, 0.0),
                                egui::Align2::RIGHT_CENTER,
                                &row.value,
                                FontId::monospace(10.5 * s),
                                Color32::from_rgb(232, 175, 78),
                            );
                        }
                    }
                } else {
                    for (i, line) in scr.other.iter().take(11).enumerate() {
                        let y0 = (30.0 + i as f32 * 22.0) * s;
                        painter.text(
                            rect.min + Vec2::new(8.0 * s, y0),
                            egui::Align2::LEFT_TOP,
                            format!("{} {}", line.kind, line.args.join(" ")),
                            FontId::monospace(10.5 * s),
                            Color32::from_rgb(210, 218, 230),
                        );
                    }
                }

                // 3. Popup / Toast overlay
                if let Some(note) = scr.popup.as_ref().or(scr.toast.as_ref()) {
                    let pop = Rect::from_center_size(rect.center(), Vec2::new(212.0 * s, 84.0 * s));
                    painter.rect_filled(pop, 8.0 * s, Color32::from_rgb(32, 38, 50));
                    painter.rect_stroke(pop, 8.0 * s, Stroke::new(1.5_f32, Color32::from_rgb(232, 163, 60)), egui::StrokeKind::Inside);
                    painter.text(
                        pop.center_top() + Vec2::new(0.0, 12.0 * s),
                        egui::Align2::CENTER_TOP,
                        &note.head,
                        FontId::proportional(12.5 * s),
                        Color32::from_rgb(245, 190, 90),
                    );
                    painter.text(
                        pop.center() + Vec2::new(0.0, 10.0 * s),
                        egui::Align2::CENTER_CENTER,
                        &note.body,
                        FontId::proportional(11.0 * s),
                        Color32::WHITE,
                    );
                }

                // 4. Bottom Hints bar (y: 298..320)
                if !scr.hints.is_empty() {
                    let hrect = Rect::from_min_size(
                        rect.min + Vec2::new(0.0, 298.0 * s),
                        Vec2::new(240.0 * s, 22.0 * s),
                    );
                    painter.rect_filled(hrect, 3.0, Color32::from_rgb(22, 26, 35));
                    let joined = scr
                        .hints
                        .iter()
                        .map(|(k, v)| format!("{k}:{v}"))
                        .collect::<Vec<_>>()
                        .join("  ");
                    painter.text(
                        hrect.center(),
                        egui::Align2::CENTER_CENTER,
                        joined,
                        FontId::monospace(9.5 * s),
                        Color32::from_rgb(175, 188, 206),
                    );
                }
            });
    }

    fn render_keypad_panel(&mut self, ui: &mut egui::Ui, p: Palette, actions: &mut LiveUiActions) {
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_width(256.0);
                ui.horizontal(|ui| {
                    ui.strong("Keypad & Knob");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.checkbox(&mut self.long_press_mode, "Hold (0.7s)")
                            .on_hover_text("Send Long press instead of Short press (or Right-click any key for Long press!)");
                    });
                });
                ui.add_space(6.0);

                // Rotary Knob controls
                ui.horizontal(|ui| {
                    if ui
                        .add_sized([80.0, 30.0], egui::Button::new("⟲ Knob -"))
                        .clicked()
                    {
                        actions.knob_delta -= 1;
                    }
                    ui.label(RichText::new("SCROLL").small().color(p.sub));
                    if ui
                        .add_sized([80.0, 30.0], egui::Button::new("Knob + ⟳"))
                        .clicked()
                    {
                        actions.knob_delta += 1;
                    }
                });

                ui.add_space(6.0);

                let default_how = if self.long_press_mode {
                    Action::Long
                } else {
                    Action::Short
                };

                let mut key_btn = |ui: &mut egui::Ui, label: &str, code: &str, w: f32| {
                    let r = ui
                        .add_sized([w, 32.0], egui::Button::new(label))
                        .on_hover_text("Left-click: press · Right-click: long-press (0.7s)");
                    if r.clicked() {
                        actions.press_keys.push((code.into(), default_how));
                    } else if r.secondary_clicked() {
                        actions.press_keys.push((code.into(), Action::Long));
                    }
                };

                // Side keys + Slot / V/M
                ui.horizontal(|ui| {
                    key_btn(ui, "PF1 (SIDE1)", "SIDE1", 118.0);
                    key_btn(ui, "PF2 (SIDE2)", "SIDE2", 118.0);
                });
                ui.add_space(4.0);

                // Navigation cluster
                ui.horizontal(|ui| {
                    key_btn(ui, "MENU / OK", "MENU", 76.0);
                    key_btn(ui, "▲ UP", "UP", 76.0);
                    key_btn(ui, "BACK", "BACK", 76.0);
                });
                ui.horizontal(|ui| {
                    key_btn(ui, "◀ LEFT", "LEFT", 76.0);
                    key_btn(ui, "▼ DOWN", "DOWN", 76.0);
                    key_btn(ui, "RIGHT ▶", "RIGHT", 76.0);
                });
                ui.horizontal(|ui| {
                    key_btn(ui, "A/B/C (SLOT)", "SLOT", 118.0);
                    key_btn(ui, "VFO / MEM", "VM", 118.0);
                });

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                // 3x4 DTMF / Numeric grid
                for row in [
                    [("1", "1"), ("2 ABC", "2"), ("3 DEF", "3")],
                    [("4 GHI", "4"), ("5 JKL", "5"), ("6 MNO", "6")],
                    [("7 PQRS", "7"), ("8 TUV", "8"), ("9 WXYZ", "9")],
                    [("* SCAN", "*"), ("0", "0"), ("# LOCK", "#")],
                ] {
                    ui.horizontal(|ui| {
                        for (lbl, code) in row {
                            key_btn(ui, lbl, code, 76.0);
                        }
                    });
                }

                ui.add_space(8.0);
                ui.label(
                    RichText::new("Safety: Remote PTT is disabled in RustPlug; keypad keys never key the transmitter.")
                        .small()
                        .color(p.sub),
                );

                ui.separator();
                ui.label(RichText::new("Key Sequence Macro").small().strong());
                ui.add(
                    egui::TextEdit::singleline(&mut self.macro_input)
                        .desired_width(f32::INFINITY)
                        .hint_text("e.g. MENU 0 5 or EXIT:long"),
                );
                if ui.small_button("▶ Run Sequence").clicked() {
                    for token in self.macro_input.split_whitespace() {
                        let (k, how) = match token.split_once(':') {
                            Some((name, h)) => (name, Action::named(h).unwrap_or(Action::Short)),
                            None => (token, Action::Short),
                        };
                        actions.press_keys.push((k.to_string(), how));
                    }
                }
            });
    }

    fn render_tune_and_state_panel(&mut self, ui: &mut egui::Ui, p: Palette, actions: &mut LiveUiActions) {
        ui.vertical(|ui| {
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0_f32, p.line))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(290.0);
                    ui.strong("Direct VFO Slot Tune (LINK-33)");
                    ui.add_space(6.0);

                    egui::Grid::new("live_tune_grid")
                        .num_columns(2)
                        .spacing([8.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Target Slot");
                            ui.horizontal(|ui| {
                                for (idx, lbl) in [(0u8, "Slot A"), (1, "Slot B"), (2, "Slot C")] {
                                    ui.selectable_value(&mut self.tune_slot_idx, idx, lbl);
                                }
                            });
                            ui.end_row();

                            ui.label("Frequency (MHz)");
                            ui.add(egui::TextEdit::singleline(&mut self.tune_mhz).desired_width(130.0));
                            ui.end_row();

                            ui.label("Mode");
                            egui::ComboBox::from_id_salt("live_tune_mode")
                                .selected_text(&self.tune_mode)
                                .show_ui(ui, |ui| {
                                    for m in ["FM", "NFM", "AM", "NAM", "WFM", "USB", "LSB", "CW"] {
                                        ui.selectable_value(&mut self.tune_mode, m.into(), m);
                                    }
                                });
                            ui.end_row();

                            ui.label("CTCSS / DCS");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.tune_tone)
                                    .desired_width(130.0)
                                    .hint_text("optional, e.g. 100.0"),
                            );
                            ui.end_row();

                            ui.label("Shift (kHz)");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.tune_shift_khz)
                                    .desired_width(130.0)
                                    .hint_text("0, -600, +5000"),
                            );
                            ui.end_row();
                        });

                    ui.add_space(8.0);
                    if ui.add(theme::primary_button("Tune Slot Now", p)).clicked() {
                        match self.tune_mhz.trim().parse::<f64>() {
                            Ok(mhz) if mhz > 0.0 => {
                                let hz = (mhz * 1_000_000.0).round() as u64;
                                let shift_khz = self.tune_shift_khz.trim().parse::<f64>().unwrap_or(0.0);
                                let shift_hz = (shift_khz * 1_000.0).round() as i64;
                                actions.tune = Some(SlotTuneRequest {
                                    slot: self.tune_slot_idx,
                                    label: format!("{mhz:.4} MHz"),
                                    hz,
                                    mode: self.tune_mode.clone(),
                                    tx_tone: self.tune_tone.trim().to_string(),
                                    rx_tone: self.tune_tone.trim().to_string(),
                                    shift_hz,
                                });
                            }
                            _ => actions.error = Some("Enter a valid frequency in MHz (e.g. 146.520).".into()),
                        }
                    }

                    if !self.recent_tunes.is_empty() {
                        ui.add_space(10.0);
                        ui.separator();
                        ui.label(RichText::new("Recent Tunes").small().strong());
                        let mut re_tune: Option<SlotTuneRequest> = None;
                        for r in &self.recent_tunes {
                            let slot_ch = (b'A' + r.slot.min(2)) as char;
                            let btn = format!(
                                "[{slot_ch}] {} ({:.4} MHz {})",
                                r.label,
                                r.hz as f64 / 1e6,
                                r.mode
                            );
                            if ui.small_button(btn).clicked() {
                                re_tune = Some(r.clone());
                            }
                        }
                        if let Some(rt) = re_tune {
                            actions.tune = Some(rt);
                        }
                    }
                });
        });
    }
}

fn rgb565_color(c: u16) -> Color32 {
    let r = ((c >> 11) & 31) as u8;
    let g = ((c >> 5) & 63) as u8;
    let b = (c & 31) as u8;
    Color32::from_rgb((r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2))
}

/// Rasterize `RadioUi` at 2× (`480 × 640`) RGBA8 for PNG screenshot export.
fn rasterize_ui_to_rgba(scr: &RadioUi) -> Vec<u8> {
    let (w, h) = (480usize, 640usize);
    let mut px = vec![0u8; w * h * 4];
    let mut fill_rect = |x0: i32, y0: i32, rw: i32, rh: i32, col: Color32| {
        let x1 = (x0 + rw).clamp(0, w as i32) as usize;
        let y1 = (y0 + rh).clamp(0, h as i32) as usize;
        let xs = x0.clamp(0, w as i32) as usize;
        let ys = y0.clamp(0, h as i32) as usize;
        for y in ys..y1 {
            for x in xs..x1 {
                let o = (y * w + x) * 4;
                px[o] = col.r();
                px[o + 1] = col.g();
                px[o + 2] = col.b();
                px[o + 3] = 255;
            }
        }
    };
    fill_rect(0, 0, w as i32, h as i32, Color32::from_rgb(14, 17, 23));
    fill_rect(0, 0, w as i32, 44, Color32::from_rgb(24, 29, 38));
    for item in &scr.items {
        match *item {
            Item::Rect { x, y, w: rw, h: rh, c } | Item::Icon { x, y, w: rw, h: rh, c } => {
                fill_rect(x * 2, y * 2, rw * 2, rh * 2, rgb565_color(c));
            }
            Item::Text { x, y, w: rw, h: rh, fg, bg, .. } => {
                if let Some(bg16) = bg {
                    fill_rect(x * 2, y * 2, rw * 2, rh * 2, rgb565_color(bg16));
                }
                fill_rect(x * 2, y * 2 + rh - 2, rw * 2, 4, rgb565_color(fg));
            }
        }
    }
    if scr.items.is_empty() {
        for i in 0..scr.cards.len().min(3) {
            fill_rect(12, 52 + i as i32 * 180, 456, 170, Color32::from_rgb(24, 30, 42));
        }
    }
    px
}
