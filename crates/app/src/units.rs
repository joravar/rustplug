//! Distances, speeds and the weather in the radio's Units (MENU 0 6 4: 0 metric, 1 imperial, 2 nautical), as the
//! radio shows them (GPS-16, GPS-16.1, APRS-23). Mirrors Ferrite Console 0.9.10's `units.ts` (console#155).

/// Radio unit system codes, as stored in the settings record.
pub const METRIC: u8 = 0;
pub const IMPERIAL: u8 = 1;
pub const NAUTICAL: u8 = 2;

/// The radio's units from its settings record (MENU 0 6 4); metric when no record has been read yet.
pub fn of_settings(rec: &[u8]) -> u8 {
    if rec.is_empty() {
        METRIC
    } else {
        ferrite_console_core::settings::units(rec)
    }
}

/// A distance given in km, as text in the radio's units: one decimal under 10, whole numbers above.
pub fn dist_text(km: f64, units: u8) -> String {
    let (v, u) = match units {
        IMPERIAL => (km / 1.609344, "mi"),
        NAUTICAL => (km / 1.852, "nmi"),
        _ => (km, "km"),
    };
    if v < 10.0 {
        format!("{v:.1} {u}")
    } else {
        format!("{} {u}", v.round() as i64)
    }
}

/// A speed in km/h, in the radio's units.
pub fn speed_in(kmh: f64, units: u8) -> (f64, &'static str) {
    match units {
        IMPERIAL => (kmh / 1.609344, "mph"),
        NAUTICAL => (kmh / 1.852, "kn"),
        _ => (kmh, "km/h"),
    }
}

/// An altitude in metres: feet in imperial (nautical keeps metres, as the radio does).
pub fn alt_in(m: f64, units: u8) -> (f64, &'static str) {
    if units == IMPERIAL {
        (m * 3.28084, "ft")
    } else {
        (m, "m")
    }
}

/// A temperature in °C: °F in imperial.
pub fn temp_in(c: f64, units: u8) -> (f64, &'static str) {
    if units == IMPERIAL {
        (c * 9.0 / 5.0 + 32.0, "°F")
    } else {
        (c, "°C")
    }
}

/// Rain in mm: inches in imperial.
pub fn rain_in(mm: f64, units: u8) -> (f64, &'static str) {
    if units == IMPERIAL {
        (mm / 25.4, "in")
    } else {
        (mm, "mm")
    }
}

/// Great-circle km and the initial bearing in degrees from `a` to `b` (both `(lat, lon)` in degrees).
pub fn distance(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    const R: f64 = 6371.0;
    let (f1, f2, dl) = (a.0.to_radians(), b.0.to_radians(), (b.1 - a.1).to_radians());
    let h = ((f2 - f1) / 2.0).sin().powi(2) + f1.cos() * f2.cos() * (dl / 2.0).sin().powi(2);
    let km = 2.0 * R * h.sqrt().min(1.0).asin();
    let y = dl.sin() * f2.cos();
    let x = f1.cos() * f2.sin() - f1.sin() * f2.cos() * dl.cos();
    (km, (y.atan2(x).to_degrees() + 360.0) % 360.0)
}

/// An 8-point compass word for a bearing in degrees.
pub fn compass(deg: f64) -> &'static str {
    ["N", "NE", "E", "SE", "S", "SW", "W", "NW"][((deg / 45.0).round() as usize) % 8]
}

/// "12 km NE" from `me` to `to`, in the radio's units.
pub fn dist_bearing(me: (f64, f64), to: (f64, f64), units: u8) -> String {
    let (km, deg) = distance(me, to);
    format!("{} {}", dist_text(km, units), compass(deg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dist_text_matches_console() {
        assert_eq!(dist_text(5.0, METRIC), "5.0 km");
        assert_eq!(dist_text(42.4, METRIC), "42 km");
        assert_eq!(dist_text(16.09344, IMPERIAL), "10 mi");
        assert_eq!(dist_text(1.852, NAUTICAL), "1.0 nmi");
    }

    #[test]
    fn conversions() {
        assert_eq!(speed_in(100.0, METRIC), (100.0, "km/h"));
        assert!((speed_in(160.9344, IMPERIAL).0 - 100.0).abs() < 1e-9);
        assert_eq!(speed_in(18.52, NAUTICAL).1, "kn");
        assert!((alt_in(1000.0, IMPERIAL).0 - 3280.84).abs() < 1e-6);
        assert_eq!(alt_in(1000.0, NAUTICAL), (1000.0, "m"));
        assert_eq!(temp_in(100.0, IMPERIAL), (212.0, "°F"));
        assert_eq!(rain_in(25.4, IMPERIAL), (1.0, "in"));
    }

    #[test]
    fn distance_and_bearing() {
        // One degree of latitude due north is ~111.2 km.
        let (km, deg) = distance((45.0, -75.0), (46.0, -75.0));
        assert!((km - 111.19).abs() < 0.1, "{km}");
        assert_eq!(compass(deg), "N");
        let (_, east) = distance((0.0, 0.0), (0.0, 1.0));
        assert_eq!(compass(east), "E");
        assert_eq!(compass(359.0), "N");
    }
}
