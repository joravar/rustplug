//! Embedded Pixel-Exact RT-950 Pro Hardware Simulator (`rustplug_fw_studio::simcore::SimCore`):
//! - Runs the actual RT-950 Pro firmware (`ferrite-app`, `ferrite-ui`, `ferrite-store`, `FakeRadio`)
//!   in-process at interactive frame rates
//! - Interactive Front-Panel Mouse Clicks (`SimCore::mouse`), Rotary Knob + Mouse Wheel, PC Keyboard
//!   Controls (`KEYMAP`), and 15 Hardware Event Triggers (APRS Msg, SAME Alert, GPS, BT, Power, RDS…)
//! - 1-Click **"🔌 Connect Studio to This Simulator"** so Channels, Live View, APRS, Satellites,
//!   SSTV, Event Log, and Terminal all talk live to this simulated radio!

use std::sync::Arc;

use egui::{ColorImage, CornerRadius, Frame, Margin, RichText, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use ferrite_core::keys::Key;
use ferrite_core::txplan::Region;
use rustplug_fw_studio::media::encode_rgb_u32_png;
use rustplug_fw_studio::simcore::{Event as SimEvent, SimCore, KEYMAP};
use rustplug_fw_studio::SharedSim;

use crate::theme::{self, Palette};

#[derive(Default)]
pub struct SimulatorUiActions {
    pub connect_studio: Option<Arc<SharedSim>>,
    pub save_png: Option<(String, Vec<u8>)>,
    pub error: Option<String>,
    /// The simulated radio's callsign was changed here: (callsign, its stored region byte), to keep and to show.
    pub callsign_applied: Option<(String, u8)>,
}

pub struct SimulatorUiState {
    pub sim: Arc<SharedSim>,
    start_ms: f64,
    texture: Option<TextureHandle>,
    pub show_redraw_flash: bool,
    pub scale: usize,
    /// Your callsign for the simulated radio (empty: the firmware sample's own); kept between sessions.
    pub callsign: String,
    callsign_buf: String,
}

/// A callsign the radio takes: 3 to 7 letters and digits, with at least one of each (no SSID).
pub fn valid_callsign(call: &str) -> bool {
    (3..=7).contains(&call.len())
        && call.bytes().all(|b| b.is_ascii_alphanumeric())
        && call.bytes().any(|b| b.is_ascii_digit())
        && call.bytes().any(|b| b.is_ascii_alphabetic())
}

/// The country a callsign's prefix belongs to (ITU allocations), as the radio's transmit-plan region; None where
/// the prefix alone doesn't say.
pub fn region_for_call(call: &str) -> Option<Region> {
    let c = call.trim().to_ascii_uppercase();
    let b = c.as_bytes();
    let (a, n) = (*b.first()?, b.get(1).copied().unwrap_or(b'0'));
    let two = &c[..c.len().min(2)];
    Some(match a {
        b'K' | b'N' | b'W' => Region::Us,
        b'A' if (b'A'..=b'L').contains(&n) => Region::Us,
        b'V' if matches!(n, b'A' | b'E' | b'O' | b'Y') => Region::Canada,
        b'C' if matches!(n, b'Y' | b'Z') => Region::Canada,
        b'V' if n == b'K' => Region::Australia,
        b'Z' if matches!(n, b'L' | b'M') => Region::NewZealand,
        b'J' if (b'A'..=b'S').contains(&n) => Region::Japan,
        b'7' | b'8' if (b'J'..=b'N').contains(&n) => Region::Japan,
        b'G' | b'M' => Region::Uk,
        b'2' if matches!(n, b'D' | b'E' | b'I' | b'J' | b'M' | b'U' | b'W') => Region::Uk,
        b'D' if (b'A'..=b'R').contains(&n) => Region::Europe,
        b'F' | b'I' => Region::Europe,
        _ if matches!(
            two,
            "EA" | "EB" | "EC" | "ED" | "EE" | "EF" | "EG" | "EH" | "EI" | "EJ" | "ON" | "OO" | "OP" | "OQ" | "OR" | "OS"
                | "OT" | "PA" | "PB" | "PC" | "PD" | "PE" | "PF" | "PG" | "PH" | "PI" | "OE" | "HB" | "SM" | "SA" | "SB"
                | "SC" | "SD" | "SE" | "SF" | "SG" | "SH" | "SI" | "SJ" | "SK" | "SL" | "OH" | "OF" | "OG" | "OI"
                | "OZ" | "OU" | "OV" | "OW" | "LA" | "LB" | "LC" | "LD" | "LE" | "LF" | "LG" | "LH" | "LI" | "LJ"
                | "LK" | "LL" | "LM" | "LN" | "SP" | "SN" | "SO" | "SQ" | "SR" | "HF" | "3Z" | "OK" | "OL" | "OM"
                | "HA" | "HG" | "YO" | "YP" | "YQ" | "YR" | "LZ" | "SV" | "SW" | "SX" | "SY" | "SZ" | "J4" | "S5"
                | "9A" | "CT" | "CQ" | "CR" | "CS" | "LX" | "ES" | "YL" | "LY" | "OD" | "9H" | "5B" | "C4" | "H2"
                | "P3" | "T7" | "HV" | "3A" | "TF" | "OY" | "E7" | "Z3" | "YU" | "YT" | "4O" | "ZA" | "ER" | "UR"
                | "US" | "UT" | "UU" | "UV" | "UW" | "UX" | "UY" | "UZ" | "EM" | "EN" | "EO"
        ) =>
        {
            Region::Europe
        }
        _ => return None,
    })
}

impl Default for SimulatorUiState {
    fn default() -> Self {
        let now_ms = rustplug_link_io::time::now_ms();
        let mut core = SimCore::new(1, false);
        let utc = (now_ms / 1000.0).max(1_794_600_000.0) as u64;
        core.set_clock(utc);
        Self {
            sim: Arc::new(SharedSim::new(core)),
            start_ms: now_ms,
            texture: None,
            show_redraw_flash: false,
            scale: 1,
            callsign: String::new(),
            callsign_buf: String::new(),
        }
    }
}

impl SimulatorUiState {
    pub fn shared_sim(&self) -> Arc<SharedSim> {
        Arc::clone(&self.sim)
    }

    /// Gives the simulated radio `call` as its callsign (MENU's Callsign setting), and the region its prefix
    /// says when it says one. Returns the callsign as taken and the radio's region byte (as `INFO` sends it), or
    /// None for a callsign the radio wouldn't take.
    pub fn apply_callsign(&mut self, call: &str) -> Option<(String, u8)> {
        let call = call.trim().to_ascii_uppercase();
        if !valid_callsign(&call) {
            return None;
        }
        let mut g = self.sim.lock().ok()?;
        let set = g.app_mut().settings_mut();
        set.set_callsign(call.as_bytes());
        if let Some(r) = region_for_call(&call) {
            set.set_region(Some(r));
        }
        let region = set.region;
        drop(g);
        self.callsign = call.clone();
        self.callsign_buf = call.clone();
        Some((call, region))
    }

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        studio_connected_to_sim: bool,
        p: Palette,
    ) -> SimulatorUiActions {
        let mut actions = SimulatorUiActions::default();

        // Request smooth ~30 FPS animation while Simulator view is open
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
        let elapsed_ms = (rustplug_link_io::time::now_ms() - self.start_ms).max(0.0) as u32;

        // Forward PC keyboard presses/releases when no text input has focus
        if !ctx.wants_keyboard_input() {
            if let Ok(mut guard) = self.sim.lock() {
                ctx.input(|inp| {
                    for (ek, rk) in [
                        (egui::Key::ArrowUp, Key::Up),
                        (egui::Key::ArrowDown, Key::Down),
                        (egui::Key::ArrowLeft, Key::Left),
                        (egui::Key::ArrowRight, Key::Right),
                        (egui::Key::Enter, Key::Menu),
                        (egui::Key::Escape, Key::Exit),
                        (egui::Key::S, Key::Slot),
                        (egui::Key::V, Key::VfoMem),
                        (egui::Key::Q, Key::Side(1)),
                        (egui::Key::W, Key::Side(2)),
                        (egui::Key::Space, Key::Ptt(0)),
                        (egui::Key::Comma, Key::Star),
                        (egui::Key::Period, Key::Hash),
                        (egui::Key::Num0, Key::Digit(0)),
                        (egui::Key::Num1, Key::Digit(1)),
                        (egui::Key::Num2, Key::Digit(2)),
                        (egui::Key::Num3, Key::Digit(3)),
                        (egui::Key::Num4, Key::Digit(4)),
                        (egui::Key::Num5, Key::Digit(5)),
                        (egui::Key::Num6, Key::Digit(6)),
                        (egui::Key::Num7, Key::Digit(7)),
                        (egui::Key::Num8, Key::Digit(8)),
                        (egui::Key::Num9, Key::Digit(9)),
                    ] {
                        if inp.key_pressed(ek) {
                            guard.key(rk, true);
                        }
                        if inp.key_released(ek) {
                            guard.key(rk, false);
                        }
                    }
                    if inp.key_pressed(egui::Key::OpenBracket) {
                        guard.knob(-1);
                    }
                    if inp.key_pressed(egui::Key::CloseBracket) {
                        guard.knob(1);
                    }
                });
            }
        }

        let (panel_w, panel_h) = {
            let mut guard = self.sim.lock().expect("sim lock");
            guard.set_scale(self.scale);
            guard.step(elapsed_ms);
            let (w, h) = guard.size();
            let px = guard.compose(self.show_redraw_flash, None);
            let mut rgba = Vec::with_capacity(px.len() * 4);
            for &c in px {
                rgba.push((c >> 16) as u8);
                rgba.push((c >> 8) as u8);
                rgba.push(c as u8);
                rgba.push(255);
            }
            let img = ColorImage::from_rgba_unmultiplied([w, h], &rgba);
            match &mut self.texture {
                Some(tex) if tex.size() == [w, h] => tex.set(img, TextureOptions::NEAREST),
                _ => {
                    self.texture = Some(ctx.load_texture("rt950pro_sim_face", img, TextureOptions::NEAREST));
                }
            }
            (w, h)
        };

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                theme::toolbar_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("RT-950 Pro Firmware Simulator (In-Process SimCore)");

                        if studio_connected_to_sim {
                            ui.colored_label(p.green, "● Studio Connected Live to Simulator");
                        } else if ui
                            .add(theme::primary_button("🔌 Connect Studio to This Simulator", p))
                            .on_hover_text("Attach RustPlug's Link Protocol v1 session directly to this simulated radio!")
                            .clicked()
                        {
                            actions.connect_studio = Some(self.shared_sim());
                        }

                        ui.separator();
                        ui.label("Callsign");
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.callsign_buf)
                                .desired_width(72.0)
                                .char_limit(7)
                                .hint_text("VA7FER"),
                        );
                        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let want = self.callsign_buf.trim().to_ascii_uppercase();
                        let ok = valid_callsign(&want);
                        if (ui
                            .add_enabled(ok && want != self.callsign, egui::Button::new("Set"))
                            .on_hover_text(
                                "The simulated radio's callsign (and its region from the prefix), kept for next time",
                            )
                            .on_disabled_hover_text("3 to 7 letters and digits, no SSID")
                            .clicked()
                            || enter && ok && want != self.callsign)
                            && !want.is_empty()
                        {
                            actions.callsign_applied = self.apply_callsign(&want);
                        }

                        ui.separator();
                        ui.selectable_value(&mut self.scale, 1, "1×");
                        ui.selectable_value(&mut self.scale, 2, "2×");
                        ui.checkbox(&mut self.show_redraw_flash, "Show LCD dirty-rect flash");

                        if ui.button("📷 Save PNG").clicked() {
                            if let Ok(mut guard) = self.sim.lock() {
                                let (w, h) = guard.size();
                                let px = guard.compose(false, None).to_vec();
                                match encode_rgb_u32_png(&px, w as u32, h as u32) {
                                    Ok(png) => actions.save_png = Some(("rt950pro-simulator.png".into(), png)),
                                    Err(e) => actions.error = Some(e),
                                }
                            }
                        }
                    });
                });

                ui.add_space(12.0);

                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        // Left: Interactive Radio Front Panel
                        Frame::new()
                            .fill(p.surface)
                            .stroke(Stroke::new(1.0_f32, p.line))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                let disp_scale = if self.scale == 1 { 1.25 } else { 0.85 };
                                let draw_size = Vec2::new(panel_w as f32 * disp_scale, panel_h as f32 * disp_scale);
                                let (rect, resp) = ui.allocate_exact_size(draw_size, Sense::click_and_drag());

                                if let Some(tex) = &self.texture {
                                    ui.painter().image(
                                        tex.id(),
                                        rect,
                                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                        egui::Color32::WHITE,
                                    );
                                }

                                // Translate pointer down/up & scroll wheel to SimCore panel coordinates!
                                if let Ok(mut guard) = self.sim.lock() {
                                    if let Some(pos) = resp.interact_pointer_pos() {
                                        let sx = ((pos.x - rect.min.x) / disp_scale) as i32;
                                        let sy = ((pos.y - rect.min.y) / disp_scale) as i32;
                                        let is_down = ui.input(|i| i.pointer.primary_down());
                                        guard.mouse(sx, sy, is_down);
                                    } else if resp.drag_stopped() || ui.input(|i| i.pointer.primary_released()) {
                                        guard.mouse(0, 0, false);
                                    }

                                    if resp.hovered() {
                                        let sy = ui.input(|i| i.smooth_scroll_delta.y);
                                        if sy.abs() >= 10.0 {
                                            guard.knob(if sy > 0.0 { -1 } else { 1 });
                                        }
                                    }
                                }
                            });

                        ui.add_space(16.0);

                        // Right: Simulated World / Hardware Event Triggers & Keymap Reference
                        ui.vertical(|ui| {
                            Frame::new()
                                .fill(p.surface)
                                .stroke(Stroke::new(1.0_f32, p.line))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::same(14))
                                .show(ui, |ui| {
                                    ui.heading("Hardware & RF World Events");
                                    ui.label(
                                        RichText::new(
                                            "Trigger real firmware interrupts & RF decoder events on the simulated RT-950 Pro:",
                                        )
                                        .small()
                                        .color(p.sub),
                                    );
                                    ui.add_space(8.0);

                                    let mut fire: Option<SimEvent> = None;
                                    ui.horizontal_wrapped(|ui| {
                                        for (lbl, ev) in [
                                            ("📩 Incoming APRS Msg (M)", SimEvent::Message),
                                            ("🌩 Weather SAME Alert (N)", SimEvent::Alert),
                                            ("🛰 Cycle GPS Fix (F5)", SimEvent::Gps),
                                            ("📶 Toggle Bluetooth (F6)", SimEvent::Bluetooth),
                                            ("🔋 Cycle Battery (F7)", SimEvent::Battery),
                                            ("🪫 Empty Battery (F9)", SimEvent::EmptyBattery),
                                            ("⏻ Power Switch (F8)", SimEvent::PowerSwitch),
                                            ("📻 Broadcast FM RDS (R)", SimEvent::FmStation),
                                            ("🎵 CTCSS Tone Hint 88.5 (T)", SimEvent::ToneHint),
                                            ("⇄ Crossband Screen (X)", SimEvent::Crossband),
                                            ("📡 APRS Beacon TX (B)", SimEvent::Beacon),
                                            ("🖼 Cycle Home Layout (L)", SimEvent::Layout),
                                            ("🎤 Speaker Mic Plug (K)", SimEvent::SpeakerMic),
                                            ("🌙 Dark Screen LED Demo (D)", SimEvent::ScreenOff),
                                            ("🔐 Unknown SSB Boot Prompt", SimEvent::SsbPatch),
                                        ] {
                                            if ui.button(lbl).clicked() {
                                                fire = Some(ev);
                                            }
                                        }
                                    });
                                    if let Some(ev) = fire {
                                        if let Ok(mut guard) = self.sim.lock() {
                                            guard.event(ev);
                                        }
                                    }
                                });

                            ui.add_space(12.0);

                            Frame::new()
                                .fill(p.surface)
                                .stroke(Stroke::new(1.0_f32, p.line))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::same(14))
                                .show(ui, |ui| {
                                    ui.strong("Keyboard & Mouse Controls");
                                    ui.add_space(4.0);
                                    ui.monospace(RichText::new(KEYMAP).small().color(p.sub));
                                });
                        });
                    });
                });
            });

        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callsign_prefixes_give_the_radio_region() {
        for (c, r) in [
            ("K1ABC", Some(Region::Us)),
            ("W1AW", Some(Region::Us)),
            ("KD2ABC", Some(Region::Us)),
            ("AA1A", Some(Region::Us)),
            ("VA7FER", Some(Region::Canada)),
            ("VE3KPW", Some(Region::Canada)),
            ("G4ABC", Some(Region::Uk)),
            ("2E0XYZ", Some(Region::Uk)),
            ("DL1ABC", Some(Region::Europe)),
            ("JA1XYZ", Some(Region::Japan)),
            ("VK2ABC", Some(Region::Australia)),
            ("ZL1AB", Some(Region::NewZealand)),
            ("XX9ZZ", None),
        ] {
            assert_eq!(region_for_call(c), r, "{c}");
        }
        assert!(valid_callsign("K1ABC"));
        assert!(!valid_callsign("K1ABC-9") && !valid_callsign("ABCD") && !valid_callsign("12"));
    }

    #[test]
    fn the_simulated_radio_takes_your_callsign_and_region() {
        let mut s = SimulatorUiState::default();
        let (call, region) = s.apply_callsign(" k1abc ").expect("taken");
        assert_eq!(call, "K1ABC");
        assert_eq!(region, 1, "US is the radio region byte 1");
        assert_eq!(s.sim.lock().unwrap().app().callsign(), b"K1ABC");
        assert!(s.apply_callsign("K1ABC-9").is_none());
    }
}
