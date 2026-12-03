//! Bundled Channel Library sets (`fixed-channels.json`, `US.json`, `CA.json`, `OTHER.json`),
//! `columnar-1` Near-Me site tile decoder (Airports, Repeaters, FCC, TAFL), RepeaterBook CSV parser,
//! and bundled Amateur Satellite catalog (`sats.json`).

use std::collections::BTreeMap;

use ferrite_console_core::channels::Position;
use ferrite_console_core::library::{
    self, airport_name, airport_type, clean_name, distance_km, FixedSet, Item as LibraryItem, Place,
};
use ferrite_console_core::sats::{self, Parsed as ParsedSats};
use serde::{Deserialize, Serialize};

const FIXED_BASE_JSON: &str =
    include_str!("../../../upstream/console/public/data/fixed-channels.json");
const FIXED_US_JSON: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/sitedata/fixed/US.json");
const FIXED_CA_JSON: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/sitedata/fixed/CA.json");
const FIXED_OTHER_JSON: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/sitedata/fixed/OTHER.json");

pub const BUNDLED_SATS_JSON: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/satellites/sats.json");

const SAMPLE_AIRPORTS_CN: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/sitedata/airports/CN.json");
const SAMPLE_AIRPORTS_FN: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/sitedata/airports/FN.json");
const SAMPLE_REPEATERS_CN: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/sitedata/repeaters/CN.json");
const SAMPLE_FCC_CN88: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/sitedata/fcc/CN88.json");
const SAMPLE_FCC_FN20: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/sitedata/fcc/FN20.json");
const SAMPLE_TAFL_CN89JE: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/sitedata/tafl/CN89je.json");
const SAMPLE_TAFL_CN89KE: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/sitedata/tafl/CN89ke.json");
const SAMPLE_TAFL_FN25: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/sitedata/tafl/FN25.json");
const SAMPLE_REPEATERBOOK_CSV: &str =
    include_str!("../../../upstream/console/tests/e2e/fixtures/repeaterbook-bc.csv");

#[derive(Clone, Debug, Deserialize)]
struct RegionalFixedFile {
    pub region: String,
    pub name: String,
    pub sets: Vec<FixedSet>,
}

/// A categorized fixed channel pack for "Add from Library".
#[derive(Clone, Debug)]
pub struct LibraryPack {
    pub region_code: String,
    pub region_label: String,
    pub set: FixedSet,
}

impl LibraryPack {
    pub fn title(&self) -> &str {
        self.set
            .display_name
            .as_deref()
            .unwrap_or(&self.set.name)
    }

    pub fn default_zone_name(&self) -> String {
        library::clean_zone_name(&self.set.name)
    }
}

/// Load all bundled fixed channel sets across General, United States, Canada, and International/Europe/Aus.
pub fn bundled_library_packs() -> Vec<LibraryPack> {
    let mut out = Vec::new();
    for (raw, fallback_code, fallback_label) in [
        (FIXED_US_JSON, "US", "United States"),
        (FIXED_CA_JSON, "CA", "Canada"),
        (FIXED_OTHER_JSON, "INTL", "International / Europe / Aus"),
    ] {
        if let Ok(rf) = serde_json::from_str::<RegionalFixedFile>(raw) {
            for set in rf.sets {
                out.push(LibraryPack {
                    region_code: rf.region.clone(),
                    region_label: rf.name.clone(),
                    set,
                });
            }
        } else {
            let _ = (fallback_code, fallback_label);
        }
    }
    if let Ok(base_sets) = serde_json::from_str::<Vec<FixedSet>>(FIXED_BASE_JSON) {
        for set in base_sets {
            let dup = out
                .iter()
                .any(|p| p.set.name.eq_ignore_ascii_case(&set.name));
            if !dup {
                out.push(LibraryPack {
                    region_code: "CLASSIC".into(),
                    region_label: "Quick Sets".into(),
                    set,
                });
            }
        }
    }
    out
}

/// Load the bundled amateur FM/APRS satellite catalog (`sats.json`).
pub fn bundled_satellites() -> Result<ParsedSats, String> {
    sats::parse(BUNDLED_SATS_JSON)
}

/// Columnar-1 JSON tile format (`data.ferritefw.dev`: `airports`, `repeaters`, `fcc`, `tafl`).
#[derive(Clone, Debug, Deserialize)]
pub struct ColumnarTileJson {
    pub n: Vec<String>,
    pub c: Vec<usize>,
    pub a: Vec<i64>,
    pub o: Vec<i64>,
    pub f: Vec<i64>,
    #[serde(default)]
    pub m: Option<Vec<u8>>,
    #[serde(default)]
    pub s: Option<Vec<u8>>,
    #[serde(default)]
    pub tn: Option<Vec<String>>,
    #[serde(default)]
    pub t: Option<Vec<i16>>,
    #[serde(default)]
    pub k: Option<Vec<u8>>,
    #[serde(default)]
    pub d: Option<Vec<i64>>,
    #[serde(default)]
    pub pn: Option<Vec<String>>,
    #[serde(default)]
    pub pe: Option<Vec<i16>>,
    #[serde(default)]
    pub pd: Option<Vec<i16>>,
}

pub const SITE_CATEGORIES: [&str; 7] = [
    "Business",
    "Public safety",
    "Transit",
    "Utilities",
    "Marine",
    "Schools",
    "Government",
];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DecodedSite {
    /// `"airports"`, `"repeaters"`, `"fcc"`, `"tafl"`, or `"csv"`.
    pub source: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// Frequency in MHz.
    pub rx_mhz: f64,
    pub tx_mhz: Option<f64>,
    /// `"FM"`, `"NFM"`, `"AM"`, `"NAM"`.
    pub mode: String,
    pub rx_only: bool,
    pub use_type: String,
    pub category: String,
    pub tx_tone: String,
    pub rx_tone: String,
    pub mobile: bool,
}

impl DecodedSite {
    pub fn distance_from(&self, p: Place) -> f64 {
        distance_km(p, Place { lat: self.lat, lon: self.lon })
    }

    pub fn to_library_item(&self, zone_override: &str, repeat_type_in_airport: bool) -> LibraryItem {
        let ch_name = if self.source == "airports" {
            let khz = (self.rx_mhz * 1000.0).round() as u32;
            let ty = airport_type(&self.use_type, khz);
            airport_name(&self.name, &ty, khz, repeat_type_in_airport)
        } else {
            clean_name(&self.name)
        };
        let zone = if zone_override.trim().is_empty() {
            match self.source.as_str() {
                "airports" => "Airports".into(),
                "repeaters" => "Repeaters".into(),
                "fcc" => "FCC Near".into(),
                "tafl" => "TAFL Near".into(),
                _ => "Near Me".into(),
            }
        } else {
            zone_override.trim().to_string()
        };
        LibraryItem {
            name: ch_name,
            rx: self.rx_mhz,
            tx: self.tx_mhz,
            mode: self.mode.clone(),
            power: Some("Low".into()),
            rx_only: self.rx_only,
            zone,
            tone: (!self.tx_tone.is_empty()).then(|| normalize_dcs_tone(&self.tx_tone)),
            rx_tone: (!self.rx_tone.is_empty() && self.rx_tone != self.tx_tone)
                .then(|| normalize_dcs_tone(&self.rx_tone)),
            pos: (self.lat != 0.0 || self.lon != 0.0).then(|| Position {
                lat: (self.lat * 1e7).round() as i32,
                lon: (self.lon * 1e7).round() as i32,
            }),
        }
    }
}

fn normalize_dcs_tone(t: &str) -> String {
    let t = t.trim();
    if t.starts_with(['D', 'd']) && t.len() == 4 {
        format!("{}N", t.to_ascii_uppercase())
    } else {
        t.to_string()
    }
}

/// Decode a `columnar-1` JSON tile (`airports`, `repeaters`, `fcc`, or `tafl`) into `DecodedSite` rows.
pub fn decode_columnar_tile(source: &str, json: &str) -> Result<Vec<DecodedSite>, String> {
    let tile: ColumnarTileJson =
        serde_json::from_str(json).map_err(|e| format!("Invalid columnar tile JSON: {e}"))?;
    let n = tile.c.len();
    if tile.a.len() != n || tile.o.len() != n || tile.f.len() != n {
        return Err("Columnar tile coordinate/frequency column length mismatch".into());
    }

    let types = tile.tn.unwrap_or_default();
    let tones = tile.pn.unwrap_or_default();
    let mut out = Vec::with_capacity(n);
    let (mut acc_a, mut acc_o, mut acc_f) = (0i64, 0i64, 0i64);

    for i in 0..n {
        acc_a += tile.a[i];
        acc_o += tile.o[i];
        acc_f += tile.f[i];
        let lat = acc_a as f64 / 1e5;
        let lon = acc_o as f64 / 1e5;
        // `f` is stored in half-kHz units (`0.5 kHz = 0.0005 MHz`).
        let rx_mhz = acc_f as f64 * 0.0005;
        let offset_half_khz = tile.d.as_ref().and_then(|d| d.get(i)).copied().unwrap_or(0);
        let tx_mhz = if offset_half_khz != 0 {
            Some((acc_f + offset_half_khz) as f64 * 0.0005)
        } else {
            None
        };

        let raw_m = tile.m.as_ref().and_then(|m| m.get(i)).copied().unwrap_or(3);
        // Skip digital-only rows (`m == 2`).
        if raw_m == 2 {
            continue;
        }
        let mode = if source == "airports" || (108.0..=137.0).contains(&rx_mhz) {
            "NAM".to_string()
        } else if raw_m == 0 {
            "NFM".to_string()
        } else {
            "FM".to_string()
        };
        let rx_only = source != "repeaters";
        let name = tile.n.get(tile.c[i]).cloned().unwrap_or_default();
        let use_type = tile
            .t
            .as_ref()
            .and_then(|tv| tv.get(i))
            .copied()
            .filter(|&ti| ti >= 0)
            .and_then(|ti| types.get(ti as usize))
            .cloned()
            .unwrap_or_default();
        let cat_idx = tile.k.as_ref().and_then(|kv| kv.get(i)).copied().unwrap_or(0) as usize;
        let category = SITE_CATEGORIES.get(cat_idx).copied().unwrap_or("Other").to_string();

        let tone_at = |idx_opt: Option<i16>| -> String {
            idx_opt
                .filter(|&ti| ti >= 0)
                .and_then(|ti| tones.get(ti as usize))
                .cloned()
                .unwrap_or_default()
        };
        let tx_tone = tone_at(tile.pe.as_ref().and_then(|v| v.get(i)).copied());
        let rx_tone = tone_at(tile.pd.as_ref().and_then(|v| v.get(i)).copied());
        let mobile = tile.s.as_ref().and_then(|sv| sv.get(i)).copied() == Some(1);

        out.push(DecodedSite {
            source: source.into(),
            name,
            lat,
            lon,
            rx_mhz,
            tx_mhz,
            mode,
            rx_only,
            use_type,
            category,
            tx_tone,
            rx_tone,
            mobile,
        });
    }
    Ok(out)
}

/// Parse a RepeaterBook / HearHam CSV export (with `Output Freq`, `Input Freq`/`Offset`, `PL`/`TSQ`, `Call`, `Lat`, `Long`) into `DecodedSite`s.
pub fn parse_repeater_csv(csv_text: &str) -> Vec<DecodedSite> {
    let mut lines = csv_text.lines().filter(|l| !l.trim().is_empty());
    let Some(header_line) = lines.next() else {
        return Vec::new();
    };
    let headers: Vec<String> = split_csv_row(header_line)
        .into_iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    let col = |names: &[&str]| -> Option<usize> {
        headers
            .iter()
            .position(|h| names.iter().any(|n| h.contains(n)))
    };

    let Some(rx_col) = col(&["output freq", "frequency", "rx"]) else {
        return Vec::new();
    };
    let tx_col = col(&["input freq", "tx freq"]);
    let off_col = col(&["offset"]);
    let call_col = col(&["call", "name"]);
    let city_col = col(&["nearest city", "location", "landmark"]);
    let tone_col = col(&["pl", "uplink tone", "tone", "ctcss"]);
    let rxtone_col = col(&["tsq", "downlink tone"]);
    let lat_col = col(&["lat"]);
    let lon_col = col(&["long", "lon"]);
    let mode_col = col(&["mode", "fm bandwidth"]);

    let mut out = Vec::new();
    for line in lines {
        let fields = split_csv_row(line);
        let get = |idx: Option<usize>| -> String {
            idx.and_then(|i| fields.get(i)).cloned().unwrap_or_default()
        };
        let Ok(rx_mhz) = get(Some(rx_col)).trim().parse::<f64>() else {
            continue;
        };
        if rx_mhz <= 0.0 {
            continue;
        }
        let tx_mhz = tx_col
            .and_then(|c| fields.get(c))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|&v| v > 0.0)
            .or_else(|| {
                let off_s = get(off_col);
                let off_val: f64 = off_s
                    .trim()
                    .trim_start_matches('+')
                    .trim_end_matches("MHz")
                    .trim()
                    .parse()
                    .ok()?;
                (off_val.abs() > 0.0).then_some(rx_mhz + off_val)
            });

        let call = get(call_col);
        let city = get(city_col);
        let label = if !call.trim().is_empty() {
            call.trim().to_string()
        } else {
            city.trim().to_string()
        };
        let lat = get(lat_col).trim().parse::<f64>().unwrap_or(0.0);
        let lon = get(lon_col).trim().parse::<f64>().unwrap_or(0.0);
        let clean_tone = |s: String| -> String {
            let s = s.trim().trim_end_matches("Hz").trim();
            if s.is_empty() || s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("csq") {
                String::new()
            } else {
                s.to_string()
            }
        };
        let tx_tone = clean_tone(get(tone_col));
        let rx_tone = clean_tone(get(rxtone_col));
        let raw_mode = get(mode_col).to_ascii_uppercase();
        let mode = if raw_mode.contains("NFM") || raw_mode.contains("NARROW") {
            "NFM"
        } else {
            "FM"
        };

        out.push(DecodedSite {
            source: "repeaters".into(),
            name: label,
            lat,
            lon,
            rx_mhz,
            tx_mhz,
            mode: mode.into(),
            rx_only: false,
            use_type: city,
            category: "Amateur".into(),
            tx_tone,
            rx_tone,
            mobile: false,
        });
    }
    out
}

fn split_csv_row(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                cur.push('"');
                let _ = chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if c == ',' && !in_quotes {
            out.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    out.push(cur.trim().to_string());
    out
}

/// Load all bundled offline Near-Me sites (Vancouver/Seattle `CN` & Ottawa/Northeast `FN` tiles + sample RepeaterBook).
pub fn bundled_near_sites() -> Vec<DecodedSite> {
    let mut all = Vec::new();
    for (src, raw) in [
        ("airports", SAMPLE_AIRPORTS_CN),
        ("airports", SAMPLE_AIRPORTS_FN),
        ("repeaters", SAMPLE_REPEATERS_CN),
        ("fcc", SAMPLE_FCC_CN88),
        ("fcc", SAMPLE_FCC_FN20),
        ("tafl", SAMPLE_TAFL_CN89JE),
        ("tafl", SAMPLE_TAFL_CN89KE),
        ("tafl", SAMPLE_TAFL_FN25),
    ] {
        if let Ok(rows) = decode_columnar_tile(src, raw) {
            all.extend(rows);
        }
    }
    all.extend(parse_repeater_csv(SAMPLE_REPEATERBOOK_CSV));
    all
}

/// Filter `sites` within `radius_km` of `place`, sorted nearest-first, and compute repeat flags for airport types.
pub fn query_sites_near<'a>(
    sites: &'a [DecodedSite],
    place: Place,
    radius_km: f64,
    source_filter: Option<&str>,
    limit: usize,
) -> Vec<(&'a DecodedSite, f64, bool)> {
    let mut hits: Vec<(&'a DecodedSite, f64)> = sites
        .iter()
        .filter(|s| source_filter.is_none_or(|f| s.source == f))
        .filter_map(|s| {
            if s.lat == 0.0 && s.lon == 0.0 {
                return None;
            }
            let d = s.distance_from(place);
            (d <= radius_km).then_some((s, d))
        })
        .collect();
    hits.sort_by(|a, b| a.1.total_cmp(&b.1));
    hits.truncate(limit);

    // Count (icao, airport_type) occurrences so duplicate tower/ground frequencies include MHz suffix.
    let mut type_counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (s, _) in &hits {
        if s.source == "airports" {
            let khz = (s.rx_mhz * 1000.0).round() as u32;
            let ty = airport_type(&s.use_type, khz);
            *type_counts.entry((s.name.clone(), ty)).or_default() += 1;
        }
    }

    hits.into_iter()
        .map(|(s, dist)| {
            let repeat = if s.source == "airports" {
                let khz = (s.rx_mhz * 1000.0).round() as u32;
                let ty = airport_type(&s.use_type, khz);
                type_counts.get(&(s.name.clone(), ty)).copied().unwrap_or(0) > 1
            } else {
                false
            };
            (s, dist, repeat)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_packs_sats_and_tiles_parse() {
        let packs = bundled_library_packs();
        assert!(packs.len() >= 15, "got {} packs", packs.len());
        let sats = bundled_satellites().expect("parse bundled sats.json");
        assert!(sats.sats.iter().any(|s| s.id == 25544), "ISS present");
        let sites = bundled_near_sites();
        assert!(sites.len() > 25);
        let near_yvr = query_sites_near(&sites, Place { lat: 49.19, lon: -123.18 }, 60.0, None, 100);
        assert!(!near_yvr.is_empty());
    }
}
