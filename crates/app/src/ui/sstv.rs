//! SSTV Pictures Studio (`DATA_READ` / `DATA_WRITE` at `0x15D000 + k * 0x29000`, `320 × 256` RGB565):
//! - Slot 0 ("Picture to Send"): pick any PNG/JPEG, center-cover crop to 320x256 RGB565, preview,
//!   and write over USB cable with sector erase + CRC-32 readback verification before header commit!
//! - Slots 1–3 ("Received SSTV Pictures"): decode VIS mode (`Robot 36`, `Martin M1`, `Scottie S1`,
//!   `PD90`, `PD120`), frequency, and RGB565 scanlines into `egui::ColorImage` textures + Save as PNG!

use egui::{ColorImage, CornerRadius, Frame, Margin, RichText, Stroke, TextureHandle, TextureOptions, Vec2};
use rustplug_fw_studio::media::{
    crop_image_to_sstv_rgb565, encode_rgba_png, rgb565_to_rgba, SstvSlot, SSTV_H, SSTV_SLOTS,
    SSTV_W,
};
use rustplug_link_io::TransportKind;

use crate::theme::{self, Palette};
use crate::worker::ConnectedInfo;

#[derive(Default)]
pub struct SstvUiActions {
    pub read_slots: bool,
    pub pick_send_image: bool,
    pub write_slot0: Option<(Vec<u8>, String, u32)>,
    pub save_png: Option<(String, Vec<u8>)>,
    pub error: Option<String>,
}

pub struct SstvUiState {
    pub slots: Vec<SstvSlot>,
    slot_textures: [Option<TextureHandle>; SSTV_SLOTS],
    textures_dirty: bool,

    // Staged outgoing image for Slot 0
    pub staged_name: String,
    pub staged_rgb565: Option<Vec<u8>>,
    staged_texture: Option<TextureHandle>,
    staged_dirty: bool,
}

impl Default for SstvUiState {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            slot_textures: [None, None, None, None],
            textures_dirty: false,
            staged_name: String::new(),
            staged_rgb565: None,
            staged_texture: None,
            staged_dirty: false,
        }
    }
}

impl SstvUiState {
    pub fn set_slots(&mut self, slots: Vec<SstvSlot>) {
        self.slots = slots;
        self.textures_dirty = true;
    }

    pub fn stage_image_bytes(&mut self, file_name: String, bytes: &[u8]) -> Result<(), String> {
        let rgb565 = crop_image_to_sstv_rgb565(bytes)?;
        self.staged_name = file_name;
        self.staged_rgb565 = Some(rgb565);
        self.staged_dirty = true;
        Ok(())
    }

    fn ensure_textures(&mut self, ctx: &egui::Context) {
        if self.textures_dirty {
            self.textures_dirty = false;
            self.slot_textures = [None, None, None, None];
            for slot in &self.slots {
                if slot.index < SSTV_SLOTS && slot.rows > 0 {
                    if let Some(px565) = &slot.rgb565 {
                        let rgba = rgb565_to_rgba(px565);
                        if rgba.len() == SSTV_W * slot.rows * 4 {
                            let img = ColorImage::from_rgba_unmultiplied([SSTV_W, slot.rows], &rgba);
                            self.slot_textures[slot.index] = Some(ctx.load_texture(
                                format!("sstv_slot_{}", slot.index),
                                img,
                                TextureOptions::LINEAR,
                            ));
                        }
                    }
                }
            }
        }
        if self.staged_dirty {
            self.staged_dirty = false;
            if let Some(px565) = &self.staged_rgb565 {
                let rgba = rgb565_to_rgba(px565);
                let img = ColorImage::from_rgba_unmultiplied([SSTV_W, SSTV_H], &rgba);
                self.staged_texture = Some(ctx.load_texture(
                    "sstv_staged_slot0",
                    img,
                    TextureOptions::LINEAR,
                ));
            }
        }
    }

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        connected: Option<&ConnectedInfo>,
        busy: bool,
        p: Palette,
    ) -> SstvUiActions {
        let mut actions = SstvUiActions::default();
        self.ensure_textures(ctx);

        let is_conn = connected.is_some();
        let is_cable = connected
            .map(|c| c.kind == TransportKind::Cable)
            .unwrap_or(false);

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                theme::toolbar_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("SSTV Pictures (320 × 256 RGB565 · Slot 0 Send + Slots 1–3 Received)");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(is_conn && !busy, theme::primary_button("↻ Read All 4 Slots", p))
                                .clicked()
                            {
                                actions.read_slots = true;
                            }
                        });
                    });
                });

                ui.add_space(12.0);

                egui::ScrollArea::vertical().show(ui, |ui| {
                    // Section 1: Outgoing Slot 0
                    Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0_f32, p.line))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(14))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.heading("Slot 0 — Picture to Send on SSTV");
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if let Some(rgb565) = &self.staged_rgb565 {
                                        let now = (rustplug_link_io::time::now_ms() / 1000.0) as u32;
                                        if ui
                                            .add_enabled(
                                                is_conn && is_cable && !busy,
                                                theme::primary_button("⬆ Write Staged Picture to Slot 0", p),
                                            )
                                            .on_disabled_hover_text("Writing 160 KB of pixels requires USB cable (or Simulator)")
                                            .clicked()
                                        {
                                            actions.write_slot0 =
                                                Some((rgb565.clone(), self.staged_name.clone(), now));
                                        }
                                    }
                                    if ui.button("🖼 Choose PNG / JPEG…").clicked() {
                                        actions.pick_send_image = true;
                                    }
                                });
                            });

                            ui.add_space(8.0);
                            ui.horizontal_top(|ui| {
                                // Current radio Slot 0
                                ui.vertical(|ui| {
                                    ui.strong("Currently Stored on Radio (Slot 0)");
                                    self.render_slot_card(ui, 0, p, &mut actions);
                                });

                                ui.add_space(20.0);

                                // Staged local picture preview
                                ui.vertical(|ui| {
                                    ui.strong("Staged Image Preview (320 × 256 center-crop)");
                                    if let Some(tex) = &self.staged_texture {
                                        ui.image((tex.id(), Vec2::new(320.0, 256.0)));
                                        ui.label(RichText::new(&self.staged_name).small().color(p.sub));
                                    } else {
                                        Frame::new()
                                            .fill(p.surface2)
                                            .corner_radius(CornerRadius::same(6))
                                            .inner_margin(Margin::same(24))
                                            .show(ui, |ui| {
                                                ui.set_min_size(Vec2::new(272.0, 208.0));
                                                ui.label(
                                                    RichText::new(
                                                        "Click \"Choose PNG / JPEG…\" to crop any photo or QSL card to 320×256 RGB565 for SSTV transmission.",
                                                    )
                                                    .color(p.sub),
                                                );
                                            });
                                    }
                                });
                            });
                        });

                    ui.add_space(14.0);

                    // Section 2: Received Slots 1..=3
                    Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0_f32, p.line))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(14))
                        .show(ui, |ui| {
                            ui.heading("Slots 1–3 — Received SSTV Pictures");
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                for k in 1..SSTV_SLOTS {
                                    self.render_slot_card(ui, k, p, &mut actions);
                                    ui.add_space(12.0);
                                }
                            });
                        });
                });
            });

        actions
    }

    fn render_slot_card(
        &self,
        ui: &mut egui::Ui,
        slot_idx: usize,
        p: Palette,
        actions: &mut SstvUiActions,
    ) {
        Frame::new()
            .fill(p.surface2)
            .stroke(Stroke::new(1.0_f32, p.line))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(324.0);
                let slot = self.slots.iter().find(|s| s.index == slot_idx);
                if let (Some(sl), Some(tex)) = (slot, &self.slot_textures[slot_idx]) {
                    let h = sl.rows as f32;
                    ui.image((tex.id(), Vec2::new(320.0, h)));
                    if let Some(hdr) = &sl.header {
                        let mode = hdr.mode_name();
                        let freq_txt = if hdr.freq > 0 {
                            format!("{:.4} MHz", hdr.freq as f64 / 100_000.0)
                        } else {
                            String::new()
                        };
                        ui.horizontal(|ui| {
                            ui.strong(if !hdr.name.is_empty() {
                                hdr.name.as_str()
                            } else {
                                if mode.is_empty() { "SSTV Image" } else { &mode }
                            });
                            if !mode.is_empty() {
                                ui.colored_label(p.accent, &mode);
                            }
                            if !freq_txt.is_empty() {
                                ui.monospace(RichText::new(freq_txt).small());
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("💾 Save PNG").clicked() {
                                    if let Some(px565) = &sl.rgb565 {
                                        let rgba = rgb565_to_rgba(px565);
                                        match encode_rgba_png(&rgba, SSTV_W as u32, sl.rows as u32) {
                                            Ok(png) => {
                                                let fname = if hdr.name.is_empty() {
                                                    format!("sstv-slot-{slot_idx}.png")
                                                } else {
                                                    format!("{}.png", hdr.name)
                                                };
                                                actions.save_png = Some((fname, png));
                                            }
                                            Err(e) => actions.error = Some(e),
                                        }
                                    }
                                }
                            });
                        });
                    }
                } else {
                    ui.set_min_height(190.0);
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new(format!("Slot {slot_idx}: Empty (click Read All 4 Slots)"))
                                .color(p.sub),
                        );
                    });
                }
            });
    }
}
