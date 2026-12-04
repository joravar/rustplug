//! Station graphs (Ferrite Console decision 397): the radio keeps only each heard station's latest values (APRS-4),
//! so RustPlug keeps what it sees while connected (a read or a live event): per station a sample when something
//! changed, up to 3 days and 300 samples. Persisted with the app's storage. Mirrors Console's `history.svelte.ts`.

use std::collections::BTreeMap;

use ferrite_console_core::aprs::{self, Station};
use serde::{Deserialize, Serialize};

pub const KEEP_MS: f64 = 3.0 * 86_400_000.0;
pub const PER_STATION: usize = 300;

/// One reading, all metric (km/h, m, °C, %, hPa, mm). `t` is Unix ms.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub t: f64,
    pub speed: Option<f64>,
    pub alt: Option<f64>,
    pub temp: Option<f64>,
    pub wind: Option<f64>,
    pub gust: Option<f64>,
    pub hum: Option<f64>,
    pub hpa: Option<f64>,
    pub rain: Option<f64>,
}

impl Sample {
    fn same_values(&self, o: &Sample) -> bool {
        Sample { t: 0.0, ..*self } == Sample { t: 0.0, ..*o }
    }
}

/// The measures a graph can show: key, title, and which conversion its unit takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measure {
    Speed,
    Alt,
    Temp,
    Wind,
    Gust,
    Hum,
    Hpa,
    Rain,
}

impl Measure {
    pub const ALL: [Measure; 8] =
        [Measure::Speed, Measure::Alt, Measure::Temp, Measure::Wind, Measure::Gust, Measure::Hum, Measure::Hpa, Measure::Rain];

    pub fn title(self) -> &'static str {
        match self {
            Measure::Speed => "Speed",
            Measure::Alt => "Altitude",
            Measure::Temp => "Temperature",
            Measure::Wind => "Wind",
            Measure::Gust => "Gusts",
            Measure::Hum => "Humidity",
            Measure::Hpa => "Pressure",
            Measure::Rain => "Rain, last hour",
        }
    }

    pub fn get(self, s: &Sample) -> Option<f64> {
        match self {
            Measure::Speed => s.speed,
            Measure::Alt => s.alt,
            Measure::Temp => s.temp,
            Measure::Wind => s.wind,
            Measure::Gust => s.gust,
            Measure::Hum => s.hum,
            Measure::Hpa => s.hpa,
            Measure::Rain => s.rain,
        }
    }

    /// The value in the radio's units (MENU 0 6 4), as the radio shows it.
    pub fn convert(self, v: f64, units: u8) -> (f64, &'static str) {
        use crate::units::*;
        match self {
            Measure::Speed | Measure::Wind | Measure::Gust => speed_in(v, units),
            Measure::Alt => alt_in(v, units),
            Measure::Temp => temp_in(v, units),
            Measure::Rain => rain_in(v, units),
            Measure::Hum => (v, "%"),
            Measure::Hpa => (v, "hPa"),
        }
    }

    pub fn digits(self) -> usize {
        match self {
            Measure::Speed | Measure::Alt | Measure::Hum => 0,
            _ => 1,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct History {
    /// Per callsign (upper case), oldest first.
    pub by_call: BTreeMap<String, Vec<Sample>>,
    #[serde(skip)]
    pub dirty: bool,
}

impl History {
    /// A station as read or heard at `at` (Unix ms).
    pub fn record(&mut self, s: &Station, at: f64) {
        let looks_wx = s.symbol == 3 || {
            let b = s.comment.as_bytes();
            b.len() >= 7 && b[..3].iter().all(u8::is_ascii_digit) && b[3] == b'/' && b[4..7].iter().all(u8::is_ascii_digit)
        };
        let w = if looks_wx { aprs::wx(&s.comment) } else { None };
        let f = |v: Option<f32>| v.map(f64::from);
        let x = Sample {
            t: at,
            speed: s.speed.map(f64::from),
            alt: s.alt_m.map(f64::from),
            temp: w.and_then(|w| f(w.temp_c)),
            wind: w.and_then(|w| f(w.wind_kmh)),
            gust: w.and_then(|w| f(w.gust_kmh)),
            hum: w.and_then(|w| w.hum.map(f64::from)),
            hpa: w.and_then(|w| f(w.hpa)),
            rain: w.and_then(|w| f(w.rain_mm)),
        };
        if x.speed.is_none() && x.alt.is_none() && w.is_none() {
            return; // nothing to graph
        }
        let list = self.by_call.entry(s.call.to_ascii_uppercase()).or_default();
        if let Some(last) = list.last() {
            // the same report read again (a refresh) or nothing new: not another point
            if (last.t - x.t).abs() < 30_000.0 || (last.same_values(&x) && x.t - last.t < 600_000.0) {
                return;
            }
        }
        let cut = x.t - KEEP_MS;
        list.retain(|p| p.t >= cut && p.t < x.t);
        list.push(x);
        if list.len() > PER_STATION {
            let extra = list.len() - PER_STATION;
            list.drain(..extra);
        }
        self.dirty = true;
    }

    /// Record every station of a heard list read at `now` (Unix ms), each at its own age.
    pub fn record_all(&mut self, heard: &[Station], now: f64) {
        for s in heard {
            // INBOX-6.1: an unknown age (stored before a restart without GPS time) is not recorded
            if s.ago_s != u32::MAX {
                self.record(s, now - s.ago_s as f64 * 1000.0);
            }
        }
    }

    pub fn of(&self, call: &str) -> &[Sample] {
        self.by_call.get(&call.to_ascii_uppercase()).map_or(&[], Vec::as_slice)
    }

    /// Drop samples older than [`KEEP_MS`] before saving.
    pub fn prune(&mut self, now: f64) {
        let cut = now - KEEP_MS;
        self.by_call.retain(|_, l| {
            l.retain(|p| p.t >= cut);
            !l.is_empty()
        });
    }

    pub fn forget(&mut self) {
        self.by_call.clear();
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(call: &str, speed: Option<u16>, comment: &str, symbol: u8) -> Station {
        Station {
            call: call.into(),
            symbol,
            symbol_name: String::new(),
            ago_s: 0,
            times: 1,
            lat: None,
            lon: None,
            course: None,
            speed,
            alt_m: None,
            path: String::new(),
            comment: comment.into(),
        }
    }

    #[test]
    fn records_changes_and_dedups() {
        let mut h = History::default();
        h.record(&st("n0call", Some(50), "", 0), 1_000_000.0);
        h.record(&st("N0CALL", Some(50), "", 0), 1_010_000.0); // within 30 s: a refresh
        h.record(&st("N0CALL", Some(50), "", 0), 1_100_000.0); // same values within 10 min
        h.record(&st("N0CALL", Some(60), "", 0), 1_200_000.0);
        assert_eq!(h.of("n0call").len(), 2);
        h.record(&st("NOTHING", None, "hello", 0), 1_000_000.0);
        assert!(h.of("NOTHING").is_empty(), "nothing to graph");
    }

    #[test]
    fn keeps_three_days_and_caps() {
        let mut h = History::default();
        for i in 0..400 {
            h.record(&st("K1", Some(i as u16), "", 0), i as f64 * 60_000.0);
        }
        assert_eq!(h.of("K1").len(), PER_STATION);
        h.record(&st("K1", Some(1), "", 0), 10.0 * 86_400_000.0);
        assert_eq!(h.of("K1").len(), 1, "older than 3 days dropped");
    }

    #[test]
    fn weather_comment_parsed() {
        let mut h = History::default();
        h.record(&st("WX1", None, "090/005g010t068r001h55b10132", 3), 1_000_000.0);
        let s = h.of("WX1")[0];
        assert!(s.temp.is_some(), "{s:?}");
        assert_eq!(s.hum, Some(55.0));
        assert_eq!(Measure::Temp.convert(20.0, crate::units::IMPERIAL), (68.0, "°F"));
    }
}
