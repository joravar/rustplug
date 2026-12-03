//! Visual theme modeled after Ferrite Console's dark & daylight radio palettes,
//! pairing JetBrains Mono for UI/tables with Barlow Semi Condensed for headings/wordmark.

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin,
    RichText, Stroke, Style, TextStyle, Visuals,
};
use serde::{Deserialize, Serialize};

const JETBRAINS_MONO: &[u8] = include_bytes!("../../../upstream/ferrite/fonts/JetBrainsMono-Regular.ttf");
const BARLOW_SEMIBOLD: &[u8] =
    include_bytes!("../../../upstream/ferrite/fonts/BarlowSemiCondensed-SemiBold.ttf");

pub const DISPLAY_FONT: &str = "barlow";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    pub fn icon_label(self) -> &'static str {
        match self {
            Self::Dark => "☾ Dark",
            Self::Light => "☀ Light",
        }
    }
}

/// Exact color tokens matching Ferrite Console's dark and daylight themes.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub surface2: Color32,
    pub raised: Color32,
    pub line: Color32,
    pub line_strong: Color32,
    pub text: Color32,
    pub sub: Color32,
    pub dim: Color32,
    pub blue: Color32,
    pub accent: Color32,
    pub blue_fg: Color32,
    pub green: Color32,
    pub amber: Color32,
    pub red: Color32,
    pub violet: Color32,
    pub focus: Color32,
}

impl Palette {
    pub fn of(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self {
                bg: Color32::from_rgb(0x0b, 0x0d, 0x10),
                surface: Color32::from_rgb(0x11, 0x14, 0x18),
                surface2: Color32::from_rgb(0x17, 0x1b, 0x20),
                raised: Color32::from_rgb(0x17, 0x1b, 0x20),
                line: Color32::from_rgb(0x2a, 0x2f, 0x36),
                line_strong: Color32::from_rgb(0x46, 0x4f, 0x5c),
                text: Color32::from_rgb(0xf0, 0xf3, 0xf6),
                sub: Color32::from_rgb(0x9a, 0xa3, 0xae),
                dim: Color32::from_rgb(0x7f, 0x87, 0x92),
                blue: Color32::from_rgb(0x4d, 0xa3, 0xff),
                accent: Color32::from_rgb(0x4d, 0xa3, 0xff),
                blue_fg: Color32::from_rgb(0x08, 0x12, 0x1f),
                green: Color32::from_rgb(0x7c, 0xe3, 0x8b),
                amber: Color32::from_rgb(0xf5, 0xc5, 0x42),
                red: Color32::from_rgb(0xe5, 0x48, 0x4d),
                violet: Color32::from_rgb(0xb5, 0x9c, 0xff),
                focus: Color32::from_rgb(0x0f, 0x1b, 0x2a),
            },
            ThemeMode::Light => Self {
                bg: Color32::from_rgb(0xff, 0xff, 0xff),
                surface: Color32::from_rgb(0xee, 0xf1, 0xf4),
                surface2: Color32::from_rgb(0xf6, 0xf8, 0xfa),
                raised: Color32::from_rgb(0xf6, 0xf8, 0xfa),
                line: Color32::from_rgb(0xb3, 0xbc, 0xc7),
                line_strong: Color32::from_rgb(0x7d, 0x88, 0x96),
                text: Color32::from_rgb(0x0b, 0x0d, 0x10),
                sub: Color32::from_rgb(0x3d, 0x46, 0x52),
                dim: Color32::from_rgb(0x5c, 0x65, 0x70),
                blue: Color32::from_rgb(0x00, 0x57, 0xc2),
                accent: Color32::from_rgb(0x00, 0x57, 0xc2),
                blue_fg: Color32::from_rgb(0xff, 0xff, 0xff),
                green: Color32::from_rgb(0x0e, 0x7a, 0x2a),
                amber: Color32::from_rgb(0x9a, 0x67, 0x00),
                red: Color32::from_rgb(0xc2, 0x1a, 0x1f),
                violet: Color32::from_rgb(0x6a, 0x3f, 0xd1),
                focus: Color32::from_rgb(0xe1, 0xec, 0xfa),
            },
        }
    }
}

/// Install JetBrains Mono (primary UI + monospace) and Barlow Semi Condensed (display/wordmark).
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "jetbrains".into(),
        FontData::from_static(JETBRAINS_MONO).into(),
    );
    fonts.font_data.insert(
        DISPLAY_FONT.into(),
        FontData::from_static(BARLOW_SEMIBOLD).into(),
    );

    if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
        prop.insert(0, "jetbrains".into());
    }
    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
        mono.insert(0, "jetbrains".into());
    }
    fonts.families.insert(
        FontFamily::Name(DISPLAY_FONT.into()),
        vec![DISPLAY_FONT.into(), "jetbrains".into()],
    );

    ctx.set_fonts(fonts);
}

/// Apply the selected Dark or Light palette and typography scale to `egui`.
pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) -> Palette {
    let p = Palette::of(mode);
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };

    visuals.panel_fill = p.bg;
    visuals.window_fill = p.surface;
    visuals.extreme_bg_color = p.bg;
    visuals.faint_bg_color = p.surface;
    visuals.code_bg_color = p.raised;
    visuals.override_text_color = Some(p.text);
    visuals.hyperlink_color = p.blue;
    visuals.warn_fg_color = p.amber;
    visuals.error_fg_color = p.red;
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.window_stroke = Stroke::new(1.0_f32, p.line);
    visuals.menu_corner_radius = CornerRadius::same(8);

    visuals.selection.bg_fill = p.focus;
    visuals.selection.stroke = Stroke::new(1.0_f32, p.blue);

    // Non-interactive surfaces
    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.line);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    // Default buttons / inputs
    visuals.widgets.inactive.bg_fill = p.surface;
    visuals.widgets.inactive.weak_bg_fill = p.surface;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.line);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    // Hover state: Ferrite Console blue border accent
    visuals.widgets.hovered.bg_fill = p.raised;
    visuals.widgets.hovered.weak_bg_fill = p.raised;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.blue);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.expansion = 0.0;

    // Active / pressed state
    visuals.widgets.active.bg_fill = p.focus;
    visuals.widgets.active.weak_bg_fill = p.focus;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.blue);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = p.raised;
    visuals.widgets.open.weak_bg_fill = p.raised;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, p.blue);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.open.corner_radius = CornerRadius::same(8);

    visuals.striped = true;

    let mut style = Style {
        visuals,
        ..Default::default()
    };
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.window_margin = Margin::same(18);
    style.spacing.interact_size.y = 30.0;
    style.text_styles = [
        (TextStyle::Heading, FontId::new(18.0, FontFamily::Name(DISPLAY_FONT.into()))),
        (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(13.0, FontFamily::Proportional)),
        (TextStyle::Small, FontId::new(11.5, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
    ]
    .into();

    ctx.set_style(style);
    p
}

/// Primary solid-blue CTA button (`.btn.primary`).
pub fn primary_button(text: impl Into<String>, p: Palette) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(p.blue_fg).strong())
        .fill(p.blue)
        .stroke(Stroke::new(1.0_f32, p.blue))
        .corner_radius(CornerRadius::same(8))
}

/// Danger-outlined button for destructive actions.
pub fn danger_button(text: impl Into<String>, p: Palette) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(p.red))
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.red))
        .corner_radius(CornerRadius::same(8))
}

/// Page toolbar card frame (`.pg-bar`: `--surface`, 1px `--line`, 8px radius).
pub fn toolbar_frame(p: Palette) -> Frame {
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.line))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 8))
}

/// Elevated content card (`.card`: `--surface`, 1px `--line`, 12px radius).
pub fn card_frame(p: Palette) -> Frame {
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.line))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
}

/// Paint a crisp 8px circular connection status dot.
pub fn status_dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

/// Paint the RustPlug geometric wordmark (distinct from Ferrite's trademark, same crisp technical vibe).
pub fn wordmark(ui: &mut egui::Ui, p: Palette, size: f32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(size * 0.72, size * 0.72), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(6), p.blue);
        // Inner RF waveform bars inside the badge
        let cx = rect.center().x;
        let cy = rect.center().y;
        let h = rect.height() * 0.44;
        for (dx, scale) in [(-4.5, 0.55), (0.0, 1.0), (4.5, 0.7)] {
            let half = (h * scale) * 0.5;
            painter.line_segment(
                [egui::pos2(cx + dx, cy - half), egui::pos2(cx + dx, cy + half)],
                Stroke::new(2.2_f32, p.blue_fg),
            );
        }
        ui.label(
            RichText::new("RUSTPLUG")
                .font(FontId::new(size * 0.62, FontFamily::Name(DISPLAY_FONT.into())))
                .color(p.text),
        );
    });
}

/// Full-width sidebar navigation link styled like `App.svelte`'s `nav a` with optional amber/blue badge.
pub fn sidebar_item(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    badge: Option<(&str, Color32, Color32)>,
    p: Palette,
) -> egui::Response {
    let desired = egui::vec2(ui.available_width(), 34.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let hovered = resp.hovered();

    let fill = if active {
        p.blue
    } else if hovered {
        p.raised
    } else {
        Color32::TRANSPARENT
    };
    let fg = if active { p.blue_fg } else { p.text };

    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(7), fill);
    }

    let font = if active {
        FontId::new(13.5, FontFamily::Name(DISPLAY_FONT.into()))
    } else {
        FontId::new(13.5, FontFamily::Proportional)
    };
    painter.text(
        egui::pos2(rect.left() + 12.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );

    if let Some((btext, bg, bfg)) = badge {
        let galley = painter.layout_no_wrap(
            btext.to_string(),
            FontId::new(11.0, FontFamily::Proportional),
            bfg,
        );
        let pad_x = 7.0;
        let bw = galley.size().x + pad_x * 2.0;
        let bh = 18.0;
        let brect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - bw - 8.0, rect.center().y - bh * 0.5),
            egui::vec2(bw, bh),
        );
        painter.rect_filled(brect, CornerRadius::same(9), bg);
        painter.galley(
            egui::pos2(brect.left() + pad_x, brect.center().y - galley.size().y * 0.5),
            galley,
            bfg,
        );
    }

    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Underline sub-tab bar matching `App.svelte`'s `.tabs` (e.g., Channels | Zones | Range Presets).
pub fn sub_tab_button(ui: &mut egui::Ui, label: &str, active: bool, p: Palette) -> bool {
    let font = FontId::new(13.5, FontFamily::Proportional);
    let color = if active { p.text } else { p.sub };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, color);
    let desired = egui::vec2(galley.size().x + 22.0, 34.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let hovered = resp.hovered();

    let text_color = if active || hovered { p.text } else { p.sub };
    let painter = ui.painter();
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::new(13.5, FontFamily::Proportional),
        text_color,
    );
    if active {
        painter.line_segment(
            [
                egui::pos2(rect.left() + 4.0, rect.bottom() - 1.0),
                egui::pos2(rect.right() - 4.0, rect.bottom() - 1.0),
            ],
            Stroke::new(2.5_f32, p.blue),
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}
