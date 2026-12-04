//! The radio's 240 x 320 screen redrawn from the UI readback (LINK-19) with the firmware's own drawing code:
//! `ferrite_ui`'s fonts, theme colours and widgets (status bar, home's cards, chips, S-meter, list rows, hint
//! bar, popups and toasts), laid out with home's geometry (ferrite-app `screens/home.rs`, HOME-11). A screen the
//! radio sends as drawn (LINK-19.5 `t` items) is placed item by item, as the radio drew it.
//!
//! The result is RGB565, the panel's own format; [`to_rgba`] turns it into an egui texture.

use ferrite_console_core::ui::{Item, Ui as RadioUi};
use ferrite_core::freq::Freq10;
use ferrite_core::msg::GpsState;
use ferrite_ui::assets::*;
use ferrite_ui::fb::FrameBuffer;
use ferrite_ui::font4::Font4;
use ferrite_ui::gfx::{Align, Gfx, AMBER, BG, BLUE, DIM, FREQ, GREEN, LINE, RED, SUB, SURFACE, TEXT};
use ferrite_ui::panel::{H, W};
use ferrite_ui::text::Buf;
use ferrite_ui::theme;
use ferrite_ui::widgets::{self as w, st, StatusBar, HINT_Y, SBAR_H};
use serde_json::{Map, Value};

/// Home's watch layout (HOME-11): the cards' top, the large and compact heights, the gap, the chips' row.
const CARD_TOP: i32 = 25;
const CARD_BIG: i32 = 124;
const CARD_SMALL: i32 = 67;
const CARD_GAP: i32 = 6;
const CHIP_Y: i32 = 82;

/// The Colour theme's white (Xenon), as Console's own palette draws that theme.
const XENON: u8 = 6;

/// LINK-19.5's font ids, in uistate.rs `font_id`'s order.
fn font(id: u8) -> &'static Font4 {
    match id {
        1 => &UI_12B,
        2 => &UI_15B,
        3 => &NAME_22,
        4 => &NAME_26,
        5 => &DIG_17,
        6 => &DIG_26,
        7 => &DIG_28,
        8 => &DIG_46,
        9 => &WORD_40,
        _ => &UI_12,
    }
}

fn s<'a>(m: &'a Map<String, Value>, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or("")
}

fn n(m: &Map<String, Value>, k: &str) -> i64 {
    match m.get(k) {
        Some(Value::Number(x)) => x.as_i64().unwrap_or(0),
        Some(Value::String(t)) => t.parse().unwrap_or(0),
        _ => 0,
    }
}

/// "146.52000" (MHz, five decimals) as the firmware's 10 Hz units.
fn freq10(t: &str) -> Option<Freq10> {
    let mhz: f64 = t.trim().parse().ok()?;
    (mhz > 0.0).then(|| (mhz * 100_000.0).round() as Freq10)
}

/// The radio's theme from its `state` line (`theme=`, LINK-19.8); dark when it doesn't say.
pub fn radio_theme(ui: &RadioUi) -> u8 {
    let t = n(&ui.state, "theme");
    if (0..=theme::COLOR as i64).contains(&t) {
        t as u8
    } else {
        theme::DARK
    }
}

/// Draws the readback as the radio's screen: 240 x 320 RGB565, row by row.
pub fn render(ui: &RadioUi) -> Vec<u16> {
    let (was, was_colour) = (theme::get(), theme::color());
    let mut fb = FrameBuffer::new();

    if !ui.items.is_empty() {
        // The radio's own pixels' colours are already themed: draw them as they came (dark maps none of them).
        theme::set(theme::DARK);
        theme::set_color(XENON);
        // the screen's own background under its theme, for the items' `-` backgrounds
        theme::set(radio_theme(ui));
        let own_bg = theme::map_bg(BG);
        fb.fill(0, 0, W, H, BG);
        status_bar(&mut fb, ui);
        theme::set(theme::DARK);
        items(&mut fb, &ui.items, own_bg);
        theme::set(radio_theme(ui));
        overlays(&mut fb, ui);
    } else {
        theme::set(radio_theme(ui));
        theme::set_color(XENON);
        fb.fill(0, 0, W, H, BG);
        status_bar(&mut fb, ui);
        if !ui.cards.is_empty() {
            let active = ui
                .cards
                .iter()
                .position(|c| n(c, "active") == 1)
                .or_else(|| {
                    let a = ui.state.get("active").and_then(Value::as_str).unwrap_or("A");
                    ui.cards.iter().position(|c| s(c, "slot") == a)
                })
                .unwrap_or(0);
            for (i, c) in ui.cards.iter().take(3).enumerate() {
                card(&mut fb, ui, c, i as u8, active as u8);
            }
        } else {
            body_lines(&mut fb, ui);
        }
        overlays(&mut fb, ui);
    }

    theme::set(was);
    theme::set_color(was_colour);
    fb.px
}

/// RGB565 to RGBA8, scaled up `k` times (nearest), for a texture or a PNG.
pub fn to_rgba(px: &[u16], k: usize, dim: bool) -> Vec<u8> {
    let (w, h) = (W as usize, H as usize);
    let k = k.max(1);
    let mut out = vec![0u8; w * k * h * k * 4];
    for y in 0..h * k {
        for x in 0..w * k {
            let c = px[(y / k) * w + x / k];
            let (mut r, mut g, mut b) = (
                (((c >> 11) & 31) * 255 / 31) as u8,
                (((c >> 5) & 63) * 255 / 63) as u8,
                ((c & 31) * 255 / 31) as u8,
            );
            if dim {
                // the backlight off (DISP-15.1): what the LCD still shows in room light
                (r, g, b) = (r / 6, g / 6, b / 6);
            }
            let o = (y * w * k + x) * 4;
            out[o..o + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    out
}

fn status_bar(fb: &mut FrameBuffer, ui: &RadioUi) {
    let b = &ui.bar;
    let home = ui.screen.as_ref().is_none_or(|sc| sc.id == "Home");
    let mut name = Buf::<10>::new();
    if !home {
        if let Some(sc) = &ui.screen {
            name.set(if sc.title.is_empty() { sc.name.as_bytes() } else { sc.title.as_bytes() });
        }
    }
    let clock = s(b, "clock").split_once(':').and_then(|(h, m)| {
        let (h, m): (u16, u16) = (h.trim().parse().ok()?, m.trim_end_matches(['Z', 'a', 'p']).parse().ok()?);
        Some(h * 60 + m)
    });
    let pct = n(b, "battery").clamp(0, 100);
    let gps = match s(b, "gps") {
        "fix" => GpsState::Fix,
        "off" | "" => GpsState::Off,
        _ => GpsState::Searching,
    };
    let mut call = Buf::<6>::new();
    let c = s(b, "call").as_bytes();
    call.set(&c[..c.len().min(6)]);
    let bar = StatusBar {
        name,
        locked: n(b, "lock") != 0,
        scan: n(b, "scan") != 0,
        watch: n(b, "watch").clamp(0, 3) as u8,
        inbox: n(b, "inbox").clamp(0, 99) as u8,
        alert: n(b, "alert") != 0,
        clock,
        utc: n(b, "utc") == 1,
        call,
        gps,
        bt_on: n(b, "bt_on") != 0,
        bt: n(b, "bt") != 0,
        battery: ((pct + 24) / 25).clamp(1, 4) as u8,
        battery_low: n(b, "low") != 0,
        battery_tier: if pct > 80 { 0 } else if pct > 30 { 1 } else { 2 },
        battery_cutoff: n(b, "cutoff") != 0,
        dry: n(b, "dry") != 0,
        ..StatusBar::default()
    };
    bar.draw(fb, None);
}

/// A screen sent as drawn (LINK-19.5): fills, icons and texts at the radio's own coordinates.
fn items(fb: &mut FrameBuffer, items: &[Item], own_bg: u16) {
    for it in items {
        match *it {
            Item::Rect { x, y, w, h, c } => fb.fill(x, y, w.max(1), h.max(1), c),
            Item::Icon { x, y, w, h, c } => {
                let r = (w.min(h) / 2).max(1);
                fb.fill_r(x, y, w.max(1), h.max(1), r, c);
            }
            Item::Text { x, y, w: tw, h, font: id, fg, bg, ref s } => {
                let f = font(id);
                let bg = bg.unwrap_or(own_bg);
                let (asc, lh) = (f.ascent as i32, f.line_h as i32);
                // The box is the rows the radio painted: a digit font's ends a row under its baseline (w::freq);
                // a text's starts at its line box's top unless a field clipped it.
                let base = if (5..=8).contains(&id) {
                    y + h - 1
                } else if h >= lh {
                    y + asc
                } else {
                    y + asc - (lh - h) / 2
                };
                let text = s.as_bytes();
                let cut = w::fit(text, f, tw + 2);
                fb.text4_rows(x, base, cut, f, fg, bg, y, y + h);
            }
        }
    }
}

/// Toasts, popups, the quick menu and the hint bar: over whatever the body drew.
fn overlays(fb: &mut FrameBuffer, ui: &RadioUi) {
    if let Some(t) = &ui.toast {
        w::toast(fb, t.head.as_bytes(), t.body.as_bytes(), false);
    } else if ui.items.is_empty() || !ui.hints.is_empty() {
        let pairs: Vec<(&str, &str)> = ui.hints.iter().map(|(k, v)| (k.as_str(), v.as_str())).take(w::HINT_MAX).collect();
        if !pairs.is_empty() {
            w::hint_bar(fb, &pairs);
        }
    }
    if !ui.qmenu.is_empty() {
        let rows = ui.qmenu.len().min(10) as i32;
        let (x, y, bw, bh) = (14, 46, 212, rows * 20 + 8);
        fb.fill_r(x, y, bw, bh, 4, LINE);
        fb.fill_r(x + 1, y + 1, bw - 2, bh - 2, 3, SURFACE);
        for (i, q) in ui.qmenu.iter().take(10).enumerate() {
            let by = y + 4 + i as i32 * 20;
            let base = by + 14;
            let key = q.first().map(String::as_str).unwrap_or("");
            let name = q.get(1).map(String::as_str).unwrap_or("");
            let val = q.get(2).map(String::as_str).unwrap_or("");
            w::field(fb, x + 8, 18, by, by + 18, base, key.as_bytes(), &st(&UI_12B, TEXT, SURFACE, Align::Left));
            w::field(fb, x + 28, 110, by, by + 18, base, name.as_bytes(), &st(&UI_12, TEXT, SURFACE, Align::Left));
            w::field(fb, x + 138, bw - 146, by, by + 18, base, val.as_bytes(), &st(&UI_12, SUB, SURFACE, Align::Right));
        }
    }
    if let Some(p) = &ui.popup {
        w::popup(fb, p.head.as_bytes(), p.body.as_bytes());
    }
}

/// A screen without cards or drawn items: its rows (MENU-12), frequency entry, other lines and help.
fn body_lines(fb: &mut FrameBuffer, ui: &RadioUi) {
    let mut y = SBAR_H + 1;
    if let Some(e) = ui.other.iter().find(|l| l.kind == "entry") {
        let slot = e.str("slot").unwrap_or("A");
        let si = slot.bytes().next().map_or(0, |b| b.saturating_sub(b'A').min(2));
        w::badge(fb, 8, y + 4, si, true, BG);
        w::field(fb, 28, 204, y + 2, y + 20, y + 15, e.str("what").unwrap_or("").as_bytes(), &st(&UI_12, SUB, BG, Align::Left));
        let digits = e.args.first().map(String::as_str).unwrap_or("");
        let (big, small) = match digits.find('.') {
            Some(p) if digits.len() > p + 4 => digits.split_at(p + 4),
            _ => (digits, ""),
        };
        let x = 8 + fb.text4(8, y + 72, big.as_bytes(), &DIG_46, TEXT, BG);
        let x = x + 4 + fb.text4(x + 4, y + 72, small.as_bytes(), &DIG_28, SUB, BG);
        fb.fill(x + 4, y + 70, 16, 4, BLUE);
        y += 86;
        fb.fill(0, y, W, 1, LINE);
        y += 2;
    }
    const ROW: i32 = 25;
    if !ui.rows.is_empty() {
        let room = ((HINT_Y - y - if ui.help.is_some() { 60 } else { 0 }) / ROW).max(1) as usize;
        let sel = ui.sel.unwrap_or(0);
        let start = sel.saturating_sub(room - 1).min(ui.rows.len().saturating_sub(room));
        for r in ui.rows.iter().skip(start).take(room) {
            let row = w::Row {
                num: r.num.filter(|&k| k > 0).map(|k| (k % 10) as u8),
                name: r.name.as_bytes(),
                value: r.value.as_bytes(),
                dot: r.dot,
                selected: r.sel,
                grey: r.grey,
            };
            w::list_row(fb, y, ROW, &row, w::Cue::default(), true);
            y += ROW;
        }
    }
    for l in ui.other.iter().filter(|l| !matches!(l.kind.as_str(), "state" | "audio" | "entry")) {
        if y + 17 > HINT_Y - 2 {
            break;
        }
        let mut t = l.kind.clone();
        for a in &l.args {
            t.push(' ');
            t.push_str(a);
        }
        w::field(fb, 8, 224, y, y + 17, y + 13, t.as_bytes(), &st(&UI_12, SUB, BG, Align::Left));
        y += 17;
    }
    if let Some(h) = &ui.help {
        let top = (HINT_Y - 64).max(y + 2);
        fb.fill_r(6, top, 228, HINT_Y - top - 4, 3, SURFACE);
        w::wrap(fb, 12, 216, top + 3, HINT_Y - 6, top + 16, 16, h.body.as_bytes(), &UI_12, TEXT, SURFACE);
    }
    if y == SBAR_H + 1 && ui.help.is_none() {
        let name = ui.screen.as_ref().map(|sc| sc.name.as_str()).unwrap_or("");
        fb.text4_aligned(120, 160, Align::Center, name.as_bytes(), &UI_15B, SUB, BG);
    }
}

/// Text colour for a card's state word (HOME-5).
fn state_colour(state: &str) -> u16 {
    match state {
        "TX" => RED,
        "heard" => AMBER,
        _ if state.starts_with("RX") || state == "MON" || state == "WFM" => GREEN,
        _ => SUB,
    }
}

/// One of home's three cards, at its place in the watch layout (HOME-11).
fn card(fb: &mut FrameBuffer, ui: &RadioUi, c: &Map<String, Value>, slot: u8, active: u8) {
    let h_of = |i: u8| if i == active { CARD_BIG } else { CARD_SMALL };
    let y = CARD_TOP + (0..slot).map(|i| h_of(i) + CARD_GAP).sum::<i32>();
    let h = h_of(slot);
    let big = slot == active;
    let state = s(c, "state");
    let state = if state.is_empty() { "idle" } else { state };
    let rx = state.starts_with("RX");
    let border = if state == "TX" { RED } else if big { BLUE } else if rx { GREEN } else { LINE };
    for (cx, cy) in [(6, y), (231, y), (6, y + h - 3), (231, y + h - 3)] {
        fb.fill(cx, cy, 3, 3, BG);
    }
    fb.fill_r(6, y, 228, h, 3, SURFACE);
    w::card_border(fb, 6, y, 228, h, border, big, BG);

    // Header: the slot's letter, what it is on, the state at the right (HOME-4, HOME-5).
    let (hy, hb) = if big { (y + 7, y + 20) } else { (y + 5, y + 18) };
    w::badge(fb, 14, hy + 1, slot, big, BG);
    let hint = s(c, "hint");
    let st_text = if hint.is_empty() { state } else { hint };
    let sc = state_colour(state);
    let tagged = matches!(state, "RX" | "TX" | "MON" | "WFM");
    let right_w = if st_text == "idle" && big {
        0
    } else if tagged {
        w::tag(fb, 226, y + if big { 7 } else { 4 }, st_text.as_bytes(), sc, SURFACE)
    } else {
        let tw = ferrite_ui::gfx::text4_width(st_text.as_bytes(), &UI_12);
        w::field(fb, 226 - tw, tw, hy, hy + 17, hb, st_text.as_bytes(), &st(&UI_12, sc, SURFACE, Align::Right));
        tw
    };
    let hw = (226 - 8 - right_w - 34).max(if c.get("kind").and_then(Value::as_str) == Some("aprs") { 0 } else { 100 });
    let head = s(c, "head");
    if s(c, "kind") == "aprs" {
        let (word, rest) = head.split_once(" \u{b7}").map_or((head, ""), |(a, b)| (a, b));
        let ww = ferrite_ui::gfx::text4_width(word.as_bytes(), &UI_12B).min(hw);
        w::field(fb, 34, ww, hy, hy + 17, hb, w::fit(word.as_bytes(), &UI_12B, ww), &st(&UI_12B, ferrite_ui::gfx::VIOLET, SURFACE, Align::Left));
        let rest = format!(" \u{b7}{rest}");
        let rest = if rest.len() > 3 { rest } else { String::new() };
        w::field(fb, 34 + ww, (hw - ww).max(0), hy, hy + 17, hb, w::fit(rest.as_bytes(), &UI_12, hw - ww), &st(&UI_12, SUB, SURFACE, Align::Left));
    } else {
        w::field(fb, 34, hw, hy, hy + 17, hb, w::fit(head.as_bytes(), &UI_12, hw), &st(&UI_12, SUB, SURFACE, Align::Left));
    }

    let f = freq10(s(c, "freq"));
    let name = s(c, "name");
    match s(c, "kind") {
        "aprs" => aprs_card(fb, ui, c, y, big, f),
        "broadcast" => {
            let mhz = s(c, "freq").parse::<f64>().unwrap_or(0.0);
            let t = format!("{mhz:.1}");
            let (font, base) = if big { (&DIG_46, y + 67) } else { (&DIG_26, y + 45) };
            let x = 15 + fb.text4(15, base, t.as_bytes(), font, FREQ, SURFACE);
            fb.text4(x + 6, base, b"MHz", &UI_12, SUB, SURFACE);
            let rds = ui
                .bcast
                .get(s(c, "slot"))
                .and_then(Value::as_object)
                .map(|b| s(b, "rds").to_string())
                .unwrap_or_default();
            let ry = if big { y + 82 } else { y + 49 };
            let rds = if rds.is_empty() { "No RDS".to_string() } else { rds };
            w::field(fb, 15, 211, ry, ry + 16, ry + 13, rds.as_bytes(), &st(&UI_12, SUB, SURFACE, Align::Left));
        }
        "off" => {
            w::field(fb, 15, 211, y + 27, y + 46, y + 42, b"Off", &st(&UI_15B, DIM, SURFACE, Align::Left));
        }
        _ if big => {
            if let Some(f) = f {
                if name.is_empty() {
                    w::freq(fb, 15, 226, y + 67, f, &DIG_46, &DIG_28, FREQ, SUB, SURFACE);
                } else {
                    let nb = name.as_bytes();
                    let (nf, base) =
                        if ferrite_ui::gfx::text4_width(nb, &NAME_26) <= 211 { (&NAME_26, y + 54) } else { (&NAME_22, y + 52) };
                    w::field(fb, 15, 211, y + 29, y + 60, base, w::fit(nb, nf, 211), &st(nf, TEXT, SURFACE, Align::Left));
                    w::freq(fb, 15, 226, y + 75, f, &DIG_17, &DIG_17, SUB, SUB, SURFACE);
                }
            }
            // Chips in fixed slots (HOME-4): mode, tone, shift, power pinned right; a scan shows its last hit.
            let cy = y + CHIP_Y;
            let last = s(c, "lasthit");
            if last.is_empty() {
                w::chip_slot(fb, w::SLOT_MODE, cy, s(c, "mode").as_bytes(), TEXT, LINE, SURFACE);
                w::chip_slot(fb, w::SLOT_TONE, cy, s(c, "tone").as_bytes(), TEXT, LINE, SURFACE);
                w::chip_slot(fb, w::SLOT_SHIFT, cy, if s(c, "shift") == "-" { b"".as_slice() } else { s(c, "shift").as_bytes() }, TEXT, LINE, SURFACE);
            } else {
                w::chip_slot(fb, w::SLOT_MODE, cy, s(c, "mode").as_bytes(), TEXT, LINE, SURFACE);
                let t = format!("last {last}");
                w::chip_slot(fb, (w::SLOT_TONE.0, w::SLOT_SHIFT.0 + w::SLOT_SHIFT.1 - w::SLOT_TONE.0), cy, t.as_bytes(), TEXT, LINE, SURFACE);
            }
            let power = s(c, "power");
            let pc = if power == "No TX" { AMBER } else { TEXT };
            w::chip_slot(fb, w::SLOT_POWER, cy, power.as_bytes(), pc, LINE, SURFACE);
            // S-meter: 20 segments (HOME-6), green while the squelch is open, the S unit at the right.
            let lit = n(c, "meter").clamp(0, w::METER_SEGS as i64) as u8;
            let on = if n(c, "rx") == 1 || rx { GREEN } else { DIM };
            w::meter_peak(fb, 14, y + 109, None, (lit, 0), on, SURFACE);
            w::field(fb, 212, 21, y + 103, y + 120, y + 117, s(c, "s").as_bytes(), &st(&UI_12B, TEXT, SURFACE, Align::Right));
        }
        _ => {
            // Left: the name or the frequency; right: the frequency small (named) or the scan's hits.
            let hits = n(c, "hits");
            let right = if hits > 0 {
                format!("{hits} hits")
            } else if !name.is_empty() {
                f.map(|f| w::freq3(f).as_bytes().to_vec()).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
            } else if n(c, "rx") == 1 {
                s(c, "s").to_string()
            } else {
                String::new()
            };
            let (x, rc) = if name.is_empty() { (130, if hits == 0 && n(c, "rx") == 1 { GREEN } else { TEXT }) } else { (170, SUB) };
            if name.is_empty() {
                if let Some(f) = f {
                    w::freq(fb, 15, 130, y + 45, f, &DIG_26, &DIG_17, FREQ, SUB, SURFACE);
                }
            } else {
                let nb = name.as_bytes();
                let nf = if ferrite_ui::gfx::text4_width(nb, &NAME_22) <= 150 { &NAME_22 } else { &UI_15B };
                w::field(fb, 15, 150, y + 25, y + 49, y + 44, w::fit(nb, nf, 150), &st(nf, TEXT, SURFACE, Align::Left));
            }
            w::field(fb, x, 226 - x, y + 29, y + 47, y + 45, right.as_bytes(), &st(&UI_12, rc, SURFACE, Align::Right));
            // The value line in fixed columns (HOME-4): mode, tone, shift; a scan's mode and last hit.
            let last = s(c, "lasthit");
            let cols: [(String, i32, i32); 3] = if !last.is_empty() {
                [(s(c, "mode").into(), 15, 36), (format!("last {last}"), 51, 175), (String::new(), 226, 0)]
            } else {
                let shift = s(c, "shift");
                let shift = if shift == "-" { "" } else { shift };
                [(s(c, "mode").into(), 15, 36), (s(c, "tone").into(), 51, 56), (shift.into(), 107, 119)]
            };
            for (t, cx, cw) in cols {
                if cw > 0 && !t.is_empty() {
                    w::field(fb, cx, cw, y + 51, y + 65, y + 61, w::fit(t.as_bytes(), &UI_12, cw), &st(&UI_12, SUB, SURFACE, Align::Left));
                }
            }
        }
    }
}

/// The APRS card (APRS-17): the frequency with the counts beside it, then the stations or the beacon's line.
fn aprs_card(fb: &mut FrameBuffer, ui: &RadioUi, c: &Map<String, Value>, y: i32, big: bool, f: Option<Freq10>) {
    let card = ui.other.iter().find(|l| l.kind == "aprs_card").map(|l| &l.kv);
    let kiss = s(c, "holder") == "kiss";
    let counts = if kiss {
        s(c, "port").to_string()
    } else if s(c, "holder") == "beacon" {
        s(c, "next").to_string()
    } else if c.contains_key("hour") {
        format!("{} heard \u{b7} {} /hr", n(c, "heard"), n(c, "hour"))
    } else {
        format!("{} heard", n(c, "heard"))
    };
    if let Some(f) = f {
        let end = w::freq(fb, 15, if big { 120 } else { 130 }, y + 45, f, &DIG_26, &DIG_17, FREQ, SUB, SURFACE);
        let x = end.max(15) + 6;
        w::field(fb, x, (226 - x).max(0), y + 29, y + 47, y + 45, w::fit(counts.as_bytes(), &UI_12, 226 - x), &st(&UI_12, TEXT, SURFACE, Align::Right));
    }
    let mut lines: Vec<(String, u16)> = Vec::new();
    if let Some(k) = card {
        for key in ["r1", "r2", "r3"] {
            let v = s(k, key);
            if !v.is_empty() {
                let mut p = v.split('|');
                let (call, age, right) = (p.next().unwrap_or(""), p.next().unwrap_or(""), p.next().unwrap_or(""));
                lines.push((format!("{call} {age}  {right}"), TEXT));
            }
        }
        if n(k, "unread") > 0 {
            lines.insert(1.min(lines.len()), (format!("\u{2709} {} new from {}", n(k, "unread"), s(k, "from")), ferrite_ui::gfx::VIOLET));
        }
        let fate = s(k, "fate");
        if !fate.is_empty() {
            lines.push((fate.to_string(), SUB));
        }
        let bottom = s(k, "bottom");
        if !bottom.is_empty() {
            lines.push((format!("{bottom}   {}", s(c, "power")), SUB));
        }
    } else {
        let last = s(c, "last");
        lines.push((if last.is_empty() { "Nothing heard yet".into() } else { format!("Last {last}") }, SUB));
        lines.push((format!("{}   {}", s(c, "beacon"), s(c, "power")), SUB));
    }
    if lines.is_empty() {
        lines.push(("Nothing heard yet".into(), SUB));
    }
    let room = if big { 4 } else { 1 };
    for (i, (t, col)) in lines.iter().take(room).enumerate() {
        let ly = y + 49 + i as i32 * 17;
        w::field(fb, 15, 211, ly, ly + 16, ly + 13, w::fit(t.as_bytes(), &UI_12, 211), &st(&UI_12, *col, SURFACE, Align::Left));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_console_core::ui::parse;

    const HOME: &str = concat!(
        "screen Home \"Home\" title=\"\"\n",
        "state frame=12 ago=40 dark=0 locked=0 active=A keyed=- remote=0 mode=off fm=0 theme=0\n",
        "bar lock=0 scan=0 watch=3 inbox=2 alert=0 gps=fix bt_on=1 bt=1 battery=80 low=0 cutoff=0 dry=0 clock=14:32 utc=0 call=\"\"\n",
        "card A active=1 head=\"VFO \u{b7} VHF\" state=\"RX\" freq=146.52000 name=\"\" mode=\"FM\" tone=\"T 88.5\" shift=\"-600k\" power=\"High\" s=\"S9\" meter=17 rx=1 scan=0 kind=slot\n",
        "card B active=0 head=\"CH 12 \u{b7} Club\" state=\"idle\" freq=446.47500 name=\"Club rpt\" mode=\"NFM\" tone=\"\" shift=\"\" power=\"No TX\" s=\"S0\" meter=0 rx=0 scan=0 kind=slot\n",
        "card C active=0 head=\"FM\" state=\"idle\" freq=98.10000 name=\"\" s=\"S0\" meter=0 rx=0 scan=0 kind=broadcast\n",
        "bcast C \"RADIO 1\" stereo=1 dbuv=48 snr=24\n",
        "hints \"MENU\" \"Quick\" \"#\" \"Status\"\n",
    );

    fn at(px: &[u16], x: i32, y: i32) -> u16 {
        px[(y * W + x) as usize]
    }

    #[test]
    fn home_draws_cards_meter_and_hints() {
        let ui = parse(HOME);
        let px = render(&ui);
        assert_eq!(px.len(), (W * H) as usize);
        // the active card's border is blue at its top edge, and its S-meter's first segment lit green
        assert_eq!(at(&px, 120, CARD_TOP), BLUE);
        assert_eq!(at(&px, 17, CARD_TOP + 112), GREEN);
        // the 46 px digits put ink in the big card's frequency row
        assert!((20..200).any(|x| at(&px, x, CARD_TOP + 50) == TEXT));
        // the hint bar's rule
        assert!((0..W).any(|x| at(&px, x, HINT_Y) != BG));
        // nothing left of the theme switch
        assert_eq!(theme::get(), theme::DARK);
    }

    #[test]
    fn daylight_theme_has_a_light_background() {
        let ui = parse(&HOME.replace("theme=0", "theme=1"));
        let px = render(&ui);
        let c = at(&px, 2, 160);
        assert!(((c >> 11) & 31) > 20, "daylight background: {c:04x}");
    }

    #[test]
    fn drawn_items_and_frequency_parse() {
        let ui = parse("screen Group \"Settings\" title=\"Scan\"\nt 6,30,228,20,1e2b 14,32,40,17,0,e73c,-,\"Band\"\n");
        let px = render(&ui);
        assert_eq!(at(&px, 100, 40), 0x1e2b);
        assert_eq!(freq10("146.52000"), Some(14_652_000));
        assert_eq!(freq10(""), None);
        let rgba = to_rgba(&px, 2, false);
        assert_eq!(rgba.len(), 480 * 640 * 4);
    }
}
