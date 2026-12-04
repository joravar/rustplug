//! Real-time Live View (`LINK-19`, `LINK-19.5`, `LINK-13.4`, `LINK-33`, `LINK-47`):
//! - 240x320 ST7789 radio display (`Home` 3-slot cards + S-meter + RDS, `Menu`/`Group` rows,
//!   `QMenu`, `Popup`/`Toast`/`Help`, `Hints`, and exact `Item` geometry)
//! - Interactive RT-950 Pro Keypad + Rotary Knob + mouse wheel + PC keyboard shortcuts + Macro runner
//!   (never remote PTT!)
//! - 12 kHz µ-law Receive Audio (`Listen`), Volume/Mute, and 16-bit PCM `.wav` Recorder
//! - High-speed 230,400-baud cable switch, VFO Slot Tuner (A/B/C), and PNG Screenshot export.

use std::collections::HashMap;

use egui::{
    Color32, ColorImage, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, TextureHandle,
    TextureOptions, Vec2,
};
use ferrite_console_core::keys::Action;
use ferrite_console_core::timing::CABLE_BAUD;
use ferrite_console_core::ui::Ui as RadioUi;

use super::lcd;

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

    // The radio's face: the screen as the firmware draws it (texture rebuilt when the readback changes), keys held
    // down (when, and whether their long press went), keys lit for a moment after a press, the wheel's remainder.
    lcd_tex: Option<TextureHandle>,
    lcd_lines: Vec<String>,
    lcd_px: Vec<u16>,
    held: HashMap<&'static str, (f64, bool)>,
    lit: HashMap<String, (f64, bool)>,
    wheel_acc: f32,
}

impl Default for LiveUiState {
    fn default() -> Self {
        Self {
            screen: None,
            show_keypad: true,
            with_items: true,
            long_press_mode: false,
            scale: 1.25,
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
            lcd_tex: None,
            lcd_lines: Vec::new(),
            lcd_px: Vec::new(),
            held: HashMap::new(),
            lit: HashMap::new(),
            wheel_acc: 0.0,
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
            // the face's keys light up for PC-keyboard presses too
            let now = ctx.input(|i| i.time);
            for (k, how) in &actions.press_keys {
                self.lit.insert(k.clone(), (now + 0.18, matches!(how, Action::Long)));
            }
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

                        ui.checkbox(&mut self.show_keypad, "Radio keys")
                            .on_hover_text("Show the radio's front keys under the screen, or the screen alone");

                        egui::ComboBox::from_id_salt("live_scale_cb")
                            .selected_text(format!("Screen {:.2}×", self.scale))
                            .show_ui(ui, |ui| {
                                for k in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
                                    ui.selectable_value(&mut self.scale, k, format!("{k:.2}×"));
                                }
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
                            .add_enabled(!self.lcd_px.is_empty(), egui::Button::new("📷 Save PNG"))
                            .on_hover_text("The screen at 480 × 640 (2×), as drawn here")
                            .clicked()
                        {
                            let rgba = lcd::to_rgba(&self.lcd_px, 2, false);
                            match encode_rgba_png(&rgba, 480, 640) {
                                Ok(png) => actions.save_png = Some(("rt950pro-liveview.png".into(), png)),
                                Err(e) => actions.error = Some(e),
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
                        // Left: the radio's face, its screen drawn by the firmware's own code, its keys live.
                        self.render_radio(ui, ctx, p, &mut actions);

                        ui.add_space(20.0);

                        // Right: Direct VFO Slot Tuner + Recent Tunes, then the key options and macro runner.
                        ui.vertical(|ui| {
                            self.render_tune_and_state_panel(ui, p, &mut actions);
                            ui.add_space(12.0);
                            self.render_keys_panel(ui, p, &mut actions);
                        });
                    });
                });
            });

        actions
    }

    /// The screen's texture, redrawn only when the readback's lines change.
    fn lcd_texture(&mut self, ctx: &egui::Context) -> Option<TextureHandle> {
        let scr = self.screen.as_ref()?;
        if self.lcd_tex.is_none() || scr.lines != self.lcd_lines {
            self.lcd_px = lcd::render(scr);
            self.lcd_lines = scr.lines.clone();
            // 3x, sampled down smoothly: sharp at every screen scale from 1x to 2x
            let rgba = lcd::to_rgba(&self.lcd_px, 3, false);
            let img = ColorImage::from_rgba_unmultiplied([720, 960], &rgba);
            match &mut self.lcd_tex {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => self.lcd_tex = Some(ctx.load_texture("rt950pro_live_lcd", img, TextureOptions::LINEAR)),
            }
        }
        self.lcd_tex.clone()
    }

    /// The RT-950 Pro's front, after ferrite's simulator face and Console's RadioFace: the volume and channel knobs,
    /// the LED and the antenna on top; PTT A, PTT B (drawn, never pressed: remote keys never transmit), SIDE1 and
    /// SIDE2 on the left edge; the screen in its bezel; OK/MENU, A·B·C, the D-pad, BACK, V/M and the 3 x 4 keypad.
    fn render_radio(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: Palette, actions: &mut LiveUiActions) {
        const SIDE_W: f32 = 58.0;
        const TOP_H: f32 = 40.0;
        const PAD_X: f32 = 24.0;
        const PAD_TOP: f32 = 22.0;
        const PAD_BOT: f32 = 26.0;
        const GAP: f32 = 18.0;
        const FKEYS_H: f32 = 98.0;
        const DIGITS_H: f32 = 4.0 * 40.0 + 3.0 * 9.0;

        let k = self.scale;
        let screen = Vec2::new(240.0 * k, 320.0 * k);
        let bezel = screen + Vec2::splat(18.0);
        let keys = self.show_keypad;
        let body_h = PAD_TOP + bezel.y + if keys { GAP + FKEYS_H + GAP + DIGITS_H } else { 0.0 } + PAD_BOT;
        let body_w = bezel.x + 2.0 * PAD_X;
        let (all, _) = ui.allocate_exact_size(Vec2::new(SIDE_W + body_w, TOP_H + body_h), Sense::hover());
        let painter = ui.painter().clone();
        let now = ui.input(|i| i.time);

        let body = Rect::from_min_size(all.min + Vec2::new(SIDE_W, TOP_H), Vec2::new(body_w, body_h));
        let key_fill = Color32::from_rgb(50, 55, 62);
        let key_edge = Color32::from_rgb(74, 80, 90);
        let ridge = Color32::from_rgb(30, 33, 38);

        // The radio's state for the LED: red while transmitting, green while a slot receives.
        let (tx, rx) = self.screen.as_ref().map_or((false, false), |s| {
            let st = |c: &serde_json::Map<String, serde_json::Value>| c.get("state").and_then(|v| v.as_str()).unwrap_or("").to_string();
            (s.cards.iter().any(|c| st(c) == "TX"), s.cards.iter().any(|c| st(c).starts_with("RX")))
        });

        // --- Top: volume, channel knob, LED, antenna ---
        // Proportions from the radio's top; a narrow body (small screen scale) shrinks them together.
        let f = (body_w / 470.0).min(1.0);
        let vol = Rect::from_min_size(Pos2::new(body.min.x + 30.0 * f, body.min.y - 26.0), Vec2::new(84.0 * f, 26.0));
        let knob = Rect::from_min_size(Pos2::new(vol.max.x + 14.0 * f, body.min.y - 34.0), Vec2::new(120.0 * f, 34.0));
        let antenna =
            Rect::from_min_size(Pos2::new(body.max.x - 34.0 * f - 64.0 * f, all.min.y), Vec2::new(64.0 * f, TOP_H));
        let led = Rect::from_center_size(
            Pos2::new((knob.max.x + antenna.min.x) / 2.0, body.min.y - 6.5),
            Vec2::new(34.0 * f, 13.0),
        );
        let ridged = |r: Rect, alpha: u8| {
            let top = CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 };
            painter.rect_filled(r, top, key_fill.gamma_multiply(alpha as f32 / 255.0));
            let mut x = r.min.x + 6.0;
            while x + 3.0 < r.max.x {
                painter.rect_filled(Rect::from_min_size(Pos2::new(x, r.min.y + 2.0), Vec2::new(3.0, r.height() - 2.0)), 0.0, ridge);
                x += 9.0;
            }
            painter.rect_stroke(r, top, Stroke::new(1.0_f32, key_edge), egui::StrokeKind::Inside);
        };
        ridged(vol, 180);
        let knob_resp = ui
            .interact(knob, ui.id().with("live_knob"), Sense::click())
            .on_hover_text("Channel knob: click the left half (−1) or the right half (+1), or scroll over the radio");
        ridged(knob, 255);
        if knob_resp.hovered() {
            painter.rect_stroke(knob, CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }, Stroke::new(1.5_f32, p.blue), egui::StrokeKind::Inside);
        }
        for (x, t) in [(knob.min.x + 10.0, "‹"), (knob.max.x - 10.0, "›")] {
            painter.text(Pos2::new(x, knob.center().y + 1.0), egui::Align2::CENTER_CENTER, t, FontId::proportional(18.0), Color32::from_rgb(225, 229, 235));
        }
        if knob_resp.clicked() {
            let left = knob_resp.interact_pointer_pos().is_some_and(|pos| pos.x < knob.center().x);
            actions.knob_delta += if left { -1 } else { 1 };
        }
        let led_c = if tx {
            Color32::from_rgb(235, 60, 60)
        } else if rx {
            Color32::from_rgb(90, 225, 120)
        } else {
            Color32::from_rgb(217, 222, 228)
        };
        painter.rect_filled(led, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, led_c);
        if tx || rx {
            painter.rect_filled(led.expand(3.0), 6.0, led_c.gamma_multiply(0.18));
        }
        painter.rect_filled(antenna, CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 }, Color32::from_rgb(21, 23, 26));

        // --- Body ---
        painter.add(
            egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(90) }.as_shape(body, 26),
        );
        painter.rect_filled(body, 26.0, Color32::from_rgb(36, 39, 45));
        painter.rect_stroke(body, 26.0, Stroke::new(1.0_f32, Color32::from_rgb(62, 67, 76)), egui::StrokeKind::Inside);
        // a faint sheen across the top of the moulding
        painter.rect_filled(
            Rect::from_min_size(body.min + Vec2::new(20.0, 2.0), Vec2::new(body_w - 40.0, 1.5)),
            1.0,
            Color32::from_white_alpha(14),
        );

        // --- Screen in its bezel ---
        let bz = Rect::from_min_size(body.min + Vec2::new(PAD_X, PAD_TOP), bezel);
        painter.rect_filled(bz, 10.0, Color32::from_rgb(8, 9, 11));
        let lcd_rect = Rect::from_min_size(bz.min + Vec2::splat(9.0), screen);
        let asleep = self
            .screen
            .as_ref()
            .and_then(|u| u.state.get("dark"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            != 0;
        match self.lcd_texture(ctx) {
            Some(tex) => {
                let tint = if asleep { Color32::from_gray(48) } else { Color32::WHITE };
                painter.image(tex.id(), lcd_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
            }
            None => {
                painter.rect_filled(lcd_rect, 0.0, Color32::BLACK);
                painter.text(lcd_rect.center(), egui::Align2::CENTER_CENTER, "Waiting for the radio's screen…", FontId::proportional(13.0), Color32::from_gray(140));
            }
        }
        if asleep {
            painter
                .text(bz.max - Vec2::new(6.0, 4.0), egui::Align2::RIGHT_BOTTOM, "☾", FontId::proportional(11.0), Color32::from_gray(140));
        }
        let lcd_resp = ui.interact(lcd_rect, ui.id().with("live_lcd"), Sense::hover());
        if asleep {
            lcd_resp.on_hover_text("The radio's screen is dark. A key from here wakes it and acts at once.");
        }

        // Scrolling over the radio turns the channel knob (and doesn't scroll the page).
        if ui.rect_contains_pointer(all) {
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            if dy != 0.0 {
                ui.ctx().input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
                self.wheel_acc += dy;
                let steps = (self.wheel_acc / 40.0).trunc();
                if steps != 0.0 {
                    self.wheel_acc -= steps * 40.0;
                    actions.knob_delta -= steps as i32; // wheel up = clockwise
                }
            }
        }

        // --- Side keys: PTT A, PTT B (never from here), SIDE1, SIDE2 ---
        let side = CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 };
        let mut y = body.min.y + 90.0;
        for name in ["PTT A", "PTT B"] {
            let r = Rect::from_min_size(Pos2::new(all.min.x, y), Vec2::new(SIDE_W, 56.0));
            painter.rect_filled(r, side, Color32::from_rgb(21, 23, 26));
            painter.text(r.center(), egui::Align2::CENTER_CENTER, name, FontId::proportional(11.0), Color32::from_rgb(74, 80, 89));
            ui.interact(r, ui.id().with(name), Sense::hover())
                .on_hover_text("PTT is never pressed from RustPlug's Live View: remote keys never transmit (LINK-19).");
            y += 66.0;
        }
        let default_how = if self.long_press_mode { Action::Long } else { Action::Short };
        for (code, label, small) in [("SIDE1", "SIDE1", "PF1"), ("SIDE2", "SIDE2", "PF2")] {
            let r = Rect::from_min_size(Pos2::new(all.min.x, y), Vec2::new(SIDE_W, 58.0));
            self.face_key(ui, &painter, r, side, code, label, Some(small), 10.0, default_how, now, p, actions);
            y += 68.0;
        }

        if keys {
            let inner = Rect::from_min_size(Pos2::new(bz.min.x, bz.max.y + GAP), Vec2::new(bezel.x, FKEYS_H));
            let r8 = CornerRadius::same(8);
            let cw = (inner.width() - 138.0 - 24.0) / 2.0;
            let col = |x: f32, i: f32| Rect::from_min_size(Pos2::new(x, inner.min.y + 5.0 + i * 48.0), Vec2::new(cw, 40.0));
            self.face_key(ui, &painter, col(inner.min.x, 0.0), r8, "MENU", "OK", Some("MENU"), 13.0, default_how, now, p, actions);
            self.face_key(ui, &painter, col(inner.min.x, 1.0), r8, "SLOT", "A·B·C", Some("SLOT"), 13.0, default_how, now, p, actions);
            let rx_ = inner.max.x - cw;
            self.face_key(ui, &painter, col(rx_, 0.0), r8, "BACK", "BACK", None, 13.0, default_how, now, p, actions);
            self.face_key(ui, &painter, col(rx_, 1.0), r8, "VM", "V/M", None, 13.0, default_how, now, p, actions);
            // D-pad
            let dx = inner.min.x + cw + 12.0;
            let pad = Rect::from_min_size(Pos2::new(dx, inner.min.y), Vec2::new(138.0, FKEYS_H));
            painter.rect_filled(pad, 12.0, Color32::from_rgb(35, 39, 45));
            painter.rect_stroke(pad, 12.0, Stroke::new(1.0_f32, p.line_strong.gamma_multiply(0.5)), egui::StrokeKind::Inside);
            let r6 = CornerRadius::same(6);
            let (x0, y0) = (dx + 4.0, inner.min.y + 4.0);
            let dkeys = [
                ("UP", "▲", Rect::from_min_size(Pos2::new(x0, y0), Vec2::new(130.0, 30.0))),
                ("LEFT", "◀", Rect::from_min_size(Pos2::new(x0, y0 + 32.0), Vec2::new(38.0, 26.0))),
                ("RIGHT", "▶", Rect::from_min_size(Pos2::new(x0 + 92.0, y0 + 32.0), Vec2::new(38.0, 26.0))),
                ("DOWN", "▼", Rect::from_min_size(Pos2::new(x0, y0 + 60.0), Vec2::new(130.0, 30.0))),
            ];
            for (code, label, r) in dkeys {
                self.face_key(ui, &painter, r, r6, code, label, None, 12.0, default_how, now, p, actions);
            }
            // 3 x 4 keypad
            let dy0 = inner.max.y + GAP;
            let kw = (bezel.x - 24.0) / 3.0;
            let digits = [
                ("1", "1", "!<"),
                ("2", "2", "ABC"),
                ("3", "3", "DEF"),
                ("4", "4", "GHI"),
                ("5", "5", "JKL"),
                ("6", "6", "MNO"),
                ("7", "7", "PQRS"),
                ("8", "8", "TUV"),
                ("9", "9", "WXYZ"),
                ("*", "*", "SCAN"),
                ("0", "0", "+"),
                ("#", "#", "LOCK"),
            ];
            for (i, (code, label, small)) in digits.into_iter().enumerate() {
                let (c, r) = ((i % 3) as f32, (i / 3) as f32);
                let rect = Rect::from_min_size(Pos2::new(bz.min.x + c * (kw + 12.0), dy0 + r * 49.0), Vec2::new(kw, 40.0));
                self.face_key(ui, &painter, rect, r8, code, label, Some(small), 16.0, default_how, now, p, actions);
            }
        }

        self.lit.retain(|_, (until, _)| *until > now);
        if !self.held.is_empty() || !self.lit.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(40));
        }
    }

    /// One key on the face: drawn, and pressed with the mouse as on the radio: a click is a short press, holding it
    /// 0.7 s a long press (sent as the time is reached, as the radio acts), a right-click a long press too.
    #[allow(clippy::too_many_arguments)]
    fn face_key(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        rect: Rect,
        radius: CornerRadius,
        code: &'static str,
        label: &str,
        small: Option<&str>,
        size: f32,
        how: Action,
        now: f64,
        p: Palette,
        actions: &mut LiveUiActions,
    ) {
        let resp = ui
            .interact(rect, ui.id().with(("face_key", code)), Sense::click_and_drag())
            .on_hover_text(format!("{label}: click, or hold 0.7 s for a long press (right-click: long press)"));
        let primary_down = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
        if primary_down {
            let e = self.held.entry(code).or_insert((now, false));
            if !e.1 && now - e.0 >= 0.7 {
                e.1 = true;
                actions.press_keys.push((code.into(), Action::Long));
                self.lit.insert(code.into(), (now + 0.25, true));
            }
        } else if let Some((_, fired)) = self.held.remove(code) {
            if !fired {
                let long = matches!(how, Action::Long);
                actions.press_keys.push((code.into(), how));
                self.lit.insert(code.into(), (now + 0.15, long));
            }
        } else if resp.clicked() {
            // pressed and released between two frames: never seen held
            actions.press_keys.push((code.into(), how));
            self.lit.insert(code.into(), (now + 0.15, matches!(how, Action::Long)));
        }
        if resp.secondary_clicked() {
            actions.press_keys.push((code.into(), Action::Long));
            self.lit.insert(code.into(), (now + 0.25, true));
        }

        let held_long = self.held.get(code).is_some_and(|h| h.1);
        let lit = self.lit.get(code).copied();
        let (fill, fg, sub) = if held_long || lit.is_some_and(|l| l.1) {
            (p.amber, Color32::from_rgb(26, 20, 0), Color32::from_rgb(26, 20, 0))
        } else if primary_down || lit.is_some() {
            (p.blue, Color32::from_rgb(8, 18, 31), Color32::from_rgb(8, 18, 31))
        } else {
            (Color32::from_rgb(50, 55, 62), Color32::from_rgb(228, 232, 238), Color32::from_rgb(154, 163, 174))
        };
        let r = if primary_down { rect.translate(Vec2::new(0.0, 1.0)) } else { rect };
        painter.rect_filled(r, radius, fill);
        let edge = if resp.hovered() { p.blue } else { Color32::from_rgb(74, 80, 90) };
        painter.rect_stroke(r, radius, Stroke::new(1.0_f32, edge), egui::StrokeKind::Inside);
        match small {
            Some(sm) if r.height() >= 38.0 => {
                painter.text(r.center() - Vec2::new(0.0, 6.0), egui::Align2::CENTER_CENTER, label, FontId::proportional(size), fg);
                painter.text(r.center() + Vec2::new(0.0, size * 0.55 + 2.0), egui::Align2::CENTER_CENTER, sm, FontId::proportional(9.0), sub);
            }
            _ => {
                painter.text(r.center(), egui::Align2::CENTER_CENTER, label, FontId::proportional(size), fg);
            }
        }
    }

    /// Key options beside the radio: long presses, the PC keyboard's keys, and the key-sequence macro.
    fn render_keys_panel(&mut self, ui: &mut egui::Ui, p: Palette, actions: &mut LiveUiActions) {
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_min_width(290.0);
                ui.set_max_width(360.0);
                ui.strong("Keys");
                ui.add_space(4.0);
                ui.checkbox(&mut self.long_press_mode, "Every click is a long press")
                    .on_hover_text("Or hold a key 0.7 s, or right-click it");
                ui.label(
                    RichText::new(
                        "PC keys: arrows · Enter = OK/MENU · Esc = BACK · S = A·B·C · V = V/M · Q / W = SIDE1 / SIDE2 · \
                         0-9 · [ ] or the mouse wheel = knob · Shift = long press",
                    )
                    .small()
                    .color(p.sub),
                );
                ui.label(
                    RichText::new("PTT A and B are never pressed from here: Live View keys don't transmit.")
                        .small()
                        .color(p.sub),
                );
                ui.add_space(6.0);
                ui.separator();
                ui.label(RichText::new("Key sequence macro").small().strong());
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.macro_input)
                            .desired_width(200.0)
                            .hint_text("e.g. MENU 0 5 or BACK:long"),
                    );
                    if ui.button("▶ Run").clicked() {
                        for token in self.macro_input.split_whitespace() {
                            let (k, how) = match token.split_once(':') {
                                Some((name, h)) => (name, Action::named(h).unwrap_or(Action::Short)),
                                None => (token, Action::Short),
                            };
                            actions.press_keys.push((k.to_string(), how));
                        }
                    }
                });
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
