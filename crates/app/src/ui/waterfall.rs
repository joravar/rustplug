//! Waterfall: the radio's band scope on the PC, the latest sweep as a spectrum line and the sweeps before it as a
//! scrolling waterfall. Needs RustPlug's test firmware (Ferrite 0.9.10 plus the `SCOPE` message); on official
//! Ferrite the page says so. The radio does the sweeping: open its band scope (centre, step and span are set there).

use std::collections::VecDeque;

use egui::{Color32, ColorImage, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use rustplug_link_io::scope::ScopeFrame;

use crate::theme::{self, Palette};

/// Sweeps kept for the waterfall.
pub const HISTORY: usize = 240;
/// Height of one sweep's row on screen.
const ROW_PX: f32 = 4.0;

pub struct WaterfallUiState {
    /// The latest answer (running or not).
    pub frame: Option<ScopeFrame>,
    /// Newest first: one row of levels per sweep.
    rows: VecDeque<Vec<u8>>,
    last_sweeps: Option<u8>,
    /// Centre, step and bar count: a change starts a new waterfall.
    key: Option<(u64, u32, usize)>,
    /// The radio answered that it has no `SCOPE` (official Ferrite).
    pub unsupported: bool,
    pub paused: bool,
    /// The colour scale's bottom and top, dBm.
    pub floor_dbm: i16,
    pub top_dbm: i16,
    texture: Option<TextureHandle>,
    dirty: bool,
}

impl Default for WaterfallUiState {
    fn default() -> Self {
        Self {
            frame: None,
            rows: VecDeque::new(),
            last_sweeps: None,
            key: None,
            unsupported: false,
            paused: false,
            floor_dbm: -130,
            top_dbm: -60,
            texture: None,
            dirty: false,
        }
    }
}

impl WaterfallUiState {
    /// A new connection: forget what the last radio said.
    pub fn on_connected(&mut self) {
        *self = Self { floor_dbm: self.floor_dbm, top_dbm: self.top_dbm, ..Self::default() };
    }

    /// One answer from the radio: a new sweep goes on top of the waterfall; a new centre, step or span starts over.
    pub fn push(&mut self, f: ScopeFrame) {
        if self.paused {
            return;
        }
        if f.running && !f.bars.is_empty() {
            let key = (f.centre_hz, f.step_hz, f.bars.len());
            if self.key != Some(key) {
                self.key = Some(key);
                self.rows.clear();
                self.last_sweeps = None;
            }
            if self.last_sweeps != Some(f.sweeps) && !f.listening {
                self.last_sweeps = Some(f.sweeps);
                self.rows.push_front(f.bars.clone());
                self.rows.truncate(HISTORY);
                self.dirty = true;
            }
        }
        self.frame = Some(f);
    }

    #[cfg(test)]
    pub fn rows(&self) -> usize {
        self.rows.len()
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.last_sweeps = None;
        self.dirty = true;
    }

    /// 0..1 on the colour scale for a level (0 = not swept).
    fn scale(&self, level: u8) -> Option<f32> {
        let dbm = ScopeFrame::dbm(level)?;
        let span = (self.top_dbm - self.floor_dbm).max(1) as f32;
        Some(((dbm - self.floor_dbm) as f32 / span).clamp(0.0, 1.0))
    }

    fn image(&self) -> ColorImage {
        let w = self.key.map_or(1, |k| k.2.max(1));
        let h = self.rows.len().max(1);
        let mut px = vec![Color32::BLACK; w * h];
        for (y, row) in self.rows.iter().enumerate() {
            for (x, &l) in row.iter().enumerate().take(w) {
                px[y * w + x] = self.scale(l).map_or(Color32::from_gray(18), heat);
            }
        }
        ColorImage { size: [w, h], pixels: px }
    }

    pub fn render(&mut self, ctx: &egui::Context, connected: bool, p: Palette) {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                theme::toolbar_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Waterfall").strong().color(p.text));
                        ui.separator();
                        ui.checkbox(&mut self.paused, "Pause");
                        if ui.button("Clear").clicked() {
                            self.clear();
                        }
                        ui.separator();
                        ui.label(RichText::new("Colours from").color(p.sub));
                        let before = (self.floor_dbm, self.top_dbm);
                        ui.add(egui::DragValue::new(&mut self.floor_dbm).range(-160..=-20).suffix(" dBm"));
                        ui.label(RichText::new("to").color(p.sub));
                        ui.add(egui::DragValue::new(&mut self.top_dbm).range(-150..=0).suffix(" dBm"));
                        if self.top_dbm <= self.floor_dbm {
                            self.top_dbm = self.floor_dbm + 10;
                        }
                        if before != (self.floor_dbm, self.top_dbm) {
                            self.dirty = true;
                        }
                    });
                });
                ui.add_space(10.0);

                if !connected {
                    note(ui, p, "Connect a radio to see its band scope here.");
                    return;
                }
                if self.unsupported {
                    note(
                        ui,
                        p,
                        "This radio's firmware doesn't send its band scope. The waterfall needs RustPlug's test \
                         firmware (Ferrite 0.9.10 with the SCOPE message added). Official Ferrite and the Demo radio \
                         don't have it.",
                    );
                    return;
                }
                let Some(f) = self.frame.clone().filter(|f| f.running && !f.bars.is_empty()) else {
                    note(ui, p, "Open the band scope on the radio (hold 1 on the home screen). Its sweeps appear here while the scope screen is on.");
                    return;
                };

                // Status: centre, span, step, sweeps, listening.
                let n = f.bars.len();
                let (lo, hi) = (f.bar_hz(0), f.bar_hz(n - 1));
                let mut status = format!(
                    "Centre {}  ·  {} – {} MHz  ·  {} bars, {} kHz step  ·  {} sweeps shown",
                    mhz(f.centre_hz),
                    mhz(lo),
                    mhz(hi),
                    n,
                    f.step_hz as f64 / 1000.0,
                    self.rows.len()
                );
                if f.listening {
                    status.push_str(if f.open { "  ·  listening, signal" } else { "  ·  listening" });
                }
                ui.label(RichText::new(status).color(p.sub));
                ui.add_space(6.0);

                let width = ui.available_width();
                let spectrum_h = 170.0;
                let (spec_rect, spec_resp) = ui.allocate_exact_size(Vec2::new(width, spectrum_h), Sense::hover());
                self.draw_spectrum(ui, spec_rect, &f, p);

                ui.add_space(4.0);
                let fall_h = (ui.available_height() - 28.0).max(120.0);
                let (fall_rect, fall_resp) = ui.allocate_exact_size(Vec2::new(width, fall_h), Sense::hover());
                if self.dirty || self.texture.is_none() {
                    let img = self.image();
                    match &mut self.texture {
                        Some(t) => t.set(img, TextureOptions::NEAREST),
                        None => self.texture = Some(ctx.load_texture("waterfall", img, TextureOptions::NEAREST)),
                    }
                    self.dirty = false;
                }
                let painter = ui.painter_at(fall_rect);
                painter.rect_filled(fall_rect, 0.0, Color32::from_gray(10));
                if let Some(t) = &self.texture {
                    // One row per sweep, ROW_PX tall, newest at the top; the oldest fall off the bottom.
                    let rows = self.rows.len().max(1) as f32;
                    let h = (rows * ROW_PX).min(fall_rect.height());
                    let r = Rect::from_min_size(fall_rect.min, Vec2::new(fall_rect.width(), h));
                    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, h / (rows * ROW_PX)));
                    painter.image(t.id(), r, uv, Color32::WHITE);
                }
                centre_line(&painter, fall_rect, p);

                // Frequency axis.
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} MHz", mhz(lo))).small().color(p.sub));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(format!("{} MHz", mhz(hi))).small().color(p.sub));
                    });
                });

                // Hover: the bar's frequency and level.
                for (resp, rect) in [(&spec_resp, spec_rect), (&fall_resp, fall_rect)] {
                    if let Some(pos) = resp.hover_pos() {
                        let i = (((pos.x - rect.left()) / rect.width()) * n as f32).floor().clamp(0.0, (n - 1) as f32) as usize;
                        let level = match ScopeFrame::dbm(f.bars[i]) {
                            Some(d) => format!("{d} dBm now"),
                            None => "not swept".into(),
                        };
                        resp.clone().on_hover_text(format!("{} MHz\n{level}", mhz(f.bar_hz(i))));
                    }
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(150));
            });
    }

    fn draw_spectrum(&self, ui: &egui::Ui, rect: Rect, f: &ScopeFrame, p: Palette) {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, p.surface);
        let (lo, hi) = (self.floor_dbm as f32, self.top_dbm as f32);
        let y_of = |dbm: f32| rect.bottom() - (dbm - lo) / (hi - lo) * rect.height();
        // Grid every 10 dB, labelled every 20.
        let mut d = (self.floor_dbm / 10 + 1) * 10;
        while d < self.top_dbm {
            let y = y_of(d as f32);
            painter.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0_f32, p.line));
            if d % 20 == 0 {
                painter.text(Pos2::new(rect.left() + 4.0, y - 2.0), egui::Align2::LEFT_BOTTOM, format!("{d}"), egui::FontId::proportional(10.0), p.dim);
            }
            d += 10;
        }
        centre_line(&painter, rect, p);
        let n = f.bars.len() as f32;
        let bw = rect.width() / n;
        for (i, &l) in f.bars.iter().enumerate() {
            let Some(dbm) = ScopeFrame::dbm(l) else { continue };
            let top = y_of((dbm as f32).clamp(lo, hi));
            let x0 = rect.left() + i as f32 * bw;
            let c = self.scale(l).map_or(p.dim, heat);
            painter.rect_filled(Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x0 + bw.max(1.0), rect.bottom())), 0.0, c.gamma_multiply(0.85));
        }
    }
}

fn centre_line(painter: &egui::Painter, rect: Rect, p: Palette) {
    let x = rect.center().x;
    painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0_f32, p.accent.gamma_multiply(0.6)));
}

fn note(ui: &mut egui::Ui, p: Palette, text: &str) {
    theme::card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(text).color(p.sub));
    });
}

fn mhz(hz: u64) -> String {
    format!("{:.4}", hz as f64 / 1e6)
}

/// Dark blue through cyan, green and yellow to red.
fn heat(t: f32) -> Color32 {
    const STOPS: [(f32, [u8; 3]); 5] =
        [(0.0, [8, 12, 60]), (0.3, [20, 90, 200]), (0.55, [30, 200, 160]), (0.8, [240, 220, 40]), (1.0, [240, 40, 30])];
    let t = t.clamp(0.0, 1.0);
    for w in STOPS.windows(2) {
        let ((a, ca), (b, cb)) = (w[0], w[1]);
        if t <= b {
            let k = (t - a) / (b - a);
            let mix = |i: usize| (ca[i] as f32 + (cb[i] as f32 - ca[i] as f32) * k) as u8;
            return Color32::from_rgb(mix(0), mix(1), mix(2));
        }
    }
    Color32::from_rgb(240, 40, 30)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sweep(sweeps: u8, centre_hz: u64, bars: Vec<u8>) -> ScopeFrame {
        ScopeFrame { running: true, listening: false, open: false, centre_hz, step_hz: 12_500, sweeps, bars }
    }

    #[test]
    fn a_new_sweep_adds_a_row_and_a_repeat_does_not() {
        let mut w = WaterfallUiState::default();
        w.push(sweep(1, 146_000_000, vec![40; 60]));
        w.push(sweep(1, 146_000_000, vec![41; 60]));
        assert_eq!(w.rows(), 1, "the same sweep read twice");
        w.push(sweep(2, 146_000_000, vec![50; 60]));
        assert_eq!(w.rows(), 2);
        assert_eq!(w.rows[0][0], 50, "newest on top");
    }

    #[test]
    fn a_new_centre_starts_over_and_history_is_capped() {
        let mut w = WaterfallUiState::default();
        for s in 0..=255u8 {
            w.push(sweep(s, 146_000_000, vec![40; 30]));
        }
        assert_eq!(w.rows(), HISTORY);
        w.push(sweep(0, 446_000_000, vec![40; 30]));
        assert_eq!(w.rows(), 1);
    }

    #[test]
    fn listening_and_pause_hold_the_waterfall() {
        let mut w = WaterfallUiState::default();
        w.push(sweep(1, 146_000_000, vec![40; 30]));
        w.push(ScopeFrame { listening: true, ..sweep(2, 146_000_000, vec![40; 30]) });
        assert_eq!(w.rows(), 1);
        w.paused = true;
        w.push(sweep(3, 146_000_000, vec![40; 30]));
        assert_eq!(w.rows(), 1);
    }

    #[test]
    fn colours_follow_the_scale() {
        let w = WaterfallUiState::default();
        assert_eq!(w.scale(0), None, "not swept");
        assert_eq!(w.scale(30), Some(0.0), "-130 dBm, the floor");
        assert_eq!(w.scale(100), Some(1.0), "-60 dBm, the top");
    }
}
