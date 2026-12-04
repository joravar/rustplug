//! Pure-Rust codeplug linter and safe auto-fix engine for RustPlug.
//!
//! Audits channels, zones, home channel, and range presets for:
//! - Firmware record validity (`ChanView::channel`, `presets::check`)
//! - Receive-only service TX guardrails (Airband, NOAA Weather, FM Broadcast) & Airband AM check
//! - Exact RF duplicates & duplicate channel names on different frequencies
//! - Name normalization (Ferrite's 16-char allowed ASCII symbol set)
//! - Regional ITU band-plan repeater offset & missing TX tone checks
//! - Zone capacity (`ZONE_CAP` = 256), empty zones, and orphaned priority/home references
//!
//! Every `FixAction` is pure and deterministic so the caller can push an Undo snapshot first.

use std::collections::{BTreeMap, BTreeSet};

use ferrite_console_core::channels::{map_name, name_char, parse_mhz, ZONE_CAP};
use ferrite_console_core::plan::Set;
use ferrite_console_core::presets::{self, PresetView};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Region {
    /// North & South America (2m: 144–148 ±600 kHz, 1.25m: 222–225 −1.6 MHz, 70cm: 420–450 ±5 MHz).
    #[default]
    Region2Americas,
    /// Europe & Africa (2m: 144–146 −600 kHz, 70cm: 430–440 −7.6 / −1.6 MHz).
    Region1EuropeAfrica,
    /// Asia-Pacific (2m: 144–148 ±600 kHz, 70cm: 430–440 ±5 / ±7.6 MHz).
    Region3AsiaPacific,
}

impl Region {
    pub const ALL: [Region; 3] = [
        Self::Region2Americas,
        Self::Region1EuropeAfrica,
        Self::Region3AsiaPacific,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Region2Americas => "ITU Region 2 (Americas)",
            Self::Region1EuropeAfrica => "ITU Region 1 (Europe / Africa)",
            Self::Region3AsiaPacific => "ITU Region 3 (Asia-Pacific)",
        }
    }

    /// Map Ferrite's `INFO.region` byte to an ITU region. The byte is the radio's stored region
    /// (`ferrite_core::txplan::Region::ALL` index + 1, Console's `radioRegion`): 0 not set, 1 US, 2 Canada,
    /// 3 UK, 4 Europe, 5 Australia, 6 New Zealand, 7 Japan, 8 Other. Not set or Other stays Region 2.
    pub fn from_radio_byte(b: u8) -> Self {
        match b {
            3 | 4 => Self::Region1EuropeAfrica,
            5..=7 => Self::Region3AsiaPacific,
            _ => Self::Region2Americas,
        }
    }

    /// Returns `(band_name, allowed_offsets_in_10hz)` if `rx_10hz` lies in a standard VHF/UHF amateur band.
    fn amateur_band_offsets(self, rx_10hz: u32) -> Option<(&'static str, &'static [u32])> {
        match self {
            Self::Region2Americas => {
                if (14_400_000..=14_800_000).contains(&rx_10hz) {
                    Some(("2m", &[60_000])) // 600 kHz
                } else if (22_200_000..=22_500_000).contains(&rx_10hz) {
                    Some(("1.25m", &[160_000])) // 1.6 MHz
                } else if (42_000_000..=45_000_000).contains(&rx_10hz) {
                    Some(("70cm", &[500_000])) // 5.0 MHz
                } else {
                    None
                }
            }
            Self::Region1EuropeAfrica => {
                if (14_400_000..=14_600_000).contains(&rx_10hz) {
                    Some(("2m", &[60_000])) // 600 kHz
                } else if (43_000_000..=44_000_000).contains(&rx_10hz) {
                    Some(("70cm", &[760_000, 160_000, 940_000])) // 7.6 / 1.6 / 9.4 MHz
                } else {
                    None
                }
            }
            Self::Region3AsiaPacific => {
                if (14_400_000..=14_800_000).contains(&rx_10hz) {
                    Some(("2m", &[60_000])) // 600 kHz
                } else if (43_000_000..=44_000_000).contains(&rx_10hz) {
                    Some(("70cm", &[500_000, 760_000, 700_000])) // 5.0 / 7.6 / 7.0 MHz
                } else {
                    None
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
            Self::Info => "Info",
        }
    }
}

/// Deterministic, undoable fix attached to a `LintIssue`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FixAction {
    /// Disable transmit (`rx_only = true`) on a channel.
    SetRxOnly(u16),
    /// Change channel modulation mode (e.g., Airband -> `"AM"`).
    SetMode { channel: u16, mode: String },
    /// Normalize channel name to Ferrite's allowed 16-char symbol set.
    NormalizeName { channel: u16, name: String },
    /// Delete a duplicate channel by number.
    DeleteChannel(u16),
    /// Delete an empty zone by 0-based index.
    DeleteZone(usize),
    /// Clear an orphaned priority slot (1 or 2) on a zone.
    ClearZonePriority { zone_idx: usize, slot: u8 },
    /// Clear an orphaned radio home channel.
    ClearHome,
}

impl FixAction {
    pub fn label(&self) -> String {
        match self {
            Self::SetRxOnly(_) => "Set RX Only".into(),
            Self::SetMode { mode, .. } => format!("Set {mode}"),
            Self::NormalizeName { .. } => "Normalize name".into(),
            Self::DeleteChannel(n) => format!("Delete #{n}"),
            Self::DeleteZone(_) => "Delete empty zone".into(),
            Self::ClearZonePriority { slot, .. } => format!("Clear Pri {slot}"),
            Self::ClearHome => "Clear Home".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintIssue {
    pub severity: Severity,
    pub code: &'static str,
    pub channel: Option<u16>,
    /// 1-based zone number when applicable.
    pub zone: Option<u16>,
    /// 1-based preset number when applicable.
    pub preset: Option<u8>,
    pub message: String,
    pub fix: Option<FixAction>,
    /// True for non-destructive hygiene/safety fixes safe to run in "Fix All Safe".
    pub safe_for_batch: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LintConfig {
    pub region: Region,
}

/// Convenience entry point using default Region 2 settings and no home/presets.
pub fn lint_set(set: &Set) -> Vec<LintIssue> {
    lint_all(set, None, &[], LintConfig::default())
}

/// Full codeplug audit covering channels, zones, home channel, and range presets.
pub fn lint_all(
    set: &Set,
    home: Option<u16>,
    presets_list: &[PresetView],
    cfg: LintConfig,
) -> Vec<LintIssue> {
    let mut issues = Vec::new();
    let existing_nums: BTreeSet<u16> = set.channels.iter().map(|c| c.number).collect();

    // 1. Per-channel record validity, service guardrails, naming, and amateur band-plan checks.
    for c in &set.channels {
        // 1a. Real Ferrite record parser validation
        if let Err(err) = c.channel() {
            issues.push(LintIssue {
                severity: Severity::Error,
                code: "INVALID_RECORD",
                channel: Some(c.number),
                zone: c.zone.map(|z| z + 1),
                preset: None,
                message: format!("Channel #{} ({}): {err}", c.number, c.name),
                fix: None,
                safe_for_batch: false,
            });
        }

        // 1b. Name hygiene (disallowed symbols, trailing spaces, or >16 chars)
        let trimmed_end = c.name.trim_end();
        let needs_map = !trimmed_end.chars().all(name_char);
        let too_long = trimmed_end.len() > 16;
        let trailing_ws = c.name.len() != trimmed_end.len();
        if needs_map || too_long || trailing_ws {
            let mut clean = map_name(trimmed_end);
            clean.truncate(16);
            issues.push(LintIssue {
                severity: Severity::Info,
                code: "NAME_NEEDS_NORM",
                channel: Some(c.number),
                zone: c.zone.map(|z| z + 1),
                preset: None,
                message: format!(
                    "Channel #{} name {:?} will be normalized to {:?} on the radio",
                    c.number, c.name, clean
                ),
                fix: Some(FixAction::NormalizeName { channel: c.number, name: clean }),
                safe_for_batch: true,
            });
        }

        if let Some(rx_10hz) = parse_mhz(&c.rx) {
            let is_fm_bcast = (8_750_000..10_800_000).contains(&rx_10hz);
            let is_airband = (10_800_000..=13_700_000).contains(&rx_10hz);
            let is_noaa = (16_240_000..=16_255_000).contains(&rx_10hz);

            // 1c. Receive-only services left TX-enabled
            if !c.rx_only && (is_airband || is_noaa || is_fm_bcast) {
                let svc = if is_airband {
                    "Airband"
                } else if is_noaa {
                    "NOAA Weather"
                } else {
                    "FM Broadcast"
                };
                issues.push(LintIssue {
                    severity: Severity::Error,
                    code: "TX_RX_ONLY_SVC",
                    channel: Some(c.number),
                    zone: c.zone.map(|z| z + 1),
                    preset: None,
                    message: format!("Channel #{} ({}) is in {svc} but TX is enabled", c.number, c.name),
                    fix: Some(FixAction::SetRxOnly(c.number)),
                    safe_for_batch: true,
                });
            }

            // 1d. Airband channels not using AM / NAM
            if is_airband && !matches!(c.mode.as_str(), "AM" | "NAM") {
                issues.push(LintIssue {
                    severity: Severity::Warning,
                    code: "AIRBAND_NOT_AM",
                    channel: Some(c.number),
                    zone: c.zone.map(|z| z + 1),
                    preset: None,
                    message: format!(
                        "Channel #{} ({}) is in Airband ({} MHz) using {} instead of AM",
                        c.number, c.name, c.rx, c.mode
                    ),
                    fix: Some(FixAction::SetMode { channel: c.number, mode: "AM".into() }),
                    safe_for_batch: true,
                });
            }

            // 1e. Amateur repeater checks (offset & missing TX tone)
            let is_shift = c.duplex == "+" || c.duplex == "-";
            if is_shift && !c.rx_only {
                if let Some((band, std_offsets)) = cfg.region.amateur_band_offsets(rx_10hz) {
                    if matches!(c.mode.as_str(), "FM" | "NFM")
                        && (c.tx_tone.is_empty() || c.tx_tone.eq_ignore_ascii_case("off"))
                    {
                        issues.push(LintIssue {
                            severity: Severity::Warning,
                            code: "RPT_NO_TONE",
                            channel: Some(c.number),
                            zone: c.zone.map(|z| z + 1),
                            preset: None,
                            message: format!(
                                "Repeater channel #{} ({}, {band}) has {}{} shift but TX tone is off",
                                c.number, c.name, c.duplex, c.offset
                            ),
                            fix: None,
                            safe_for_batch: false,
                        });
                    }
                    if let Some(off_10hz) = parse_mhz(&c.offset) {
                        if off_10hz > 0 && !std_offsets.contains(&off_10hz) {
                            issues.push(LintIssue {
                                severity: Severity::Warning,
                                code: "RPT_UNUSUAL_OFFSET",
                                channel: Some(c.number),
                                zone: c.zone.map(|z| z + 1),
                                preset: None,
                                message: format!(
                                    "Channel #{} ({}) has non-standard {band} offset {}{} MHz for {}",
                                    c.number,
                                    c.name,
                                    c.duplex,
                                    c.offset,
                                    cfg.region.label()
                                ),
                                fix: None,
                                safe_for_batch: false,
                            });
                        }
                    }
                }
            }
        }
    }

    // 2. Exact RF duplicates (same RX, duplex, offset, mode, tx_tone, rx_tone).
    type RfKey = (String, String, String, String, String, String);
    let mut seen_rf: BTreeMap<RfKey, Vec<u16>> = BTreeMap::new();
    for c in &set.channels {
        let key = (
            c.rx.clone(),
            c.duplex.clone(),
            c.offset.clone(),
            c.mode.clone(),
            c.tx_tone.clone(),
            c.rx_tone.clone(),
        );
        seen_rf.entry(key).or_default().push(c.number);
    }
    for nums in seen_rf.into_values() {
        if nums.len() > 1 {
            let list = nums.iter().map(|n| format!("#{n}")).collect::<Vec<_>>().join(", ");
            for &dup_num in &nums[1..] {
                issues.push(LintIssue {
                    severity: Severity::Warning,
                    code: "DUP_RF",
                    channel: Some(dup_num),
                    zone: None,
                    preset: None,
                    message: format!("Duplicate frequency/tone/mode shared by channels {list}"),
                    fix: Some(FixAction::DeleteChannel(dup_num)),
                    safe_for_batch: false,
                });
            }
        }
    }

    // 3. Duplicate channel names pointing to different RX frequencies.
    let mut by_name: BTreeMap<String, Vec<(u16, String)>> = BTreeMap::new();
    for c in &set.channels {
        let key = c.name.trim().to_ascii_lowercase();
        if !key.is_empty() {
            by_name.entry(key).or_default().push((c.number, c.rx.clone()));
        }
    }
    for entries in by_name.into_values() {
        let distinct_rx: BTreeSet<&str> = entries.iter().map(|(_, rx)| rx.as_str()).collect();
        if distinct_rx.len() > 1 {
            let first = entries[0].0;
            let list = entries
                .iter()
                .map(|(n, rx)| format!("#{n} ({rx})"))
                .collect::<Vec<_>>()
                .join(", ");
            issues.push(LintIssue {
                severity: Severity::Info,
                code: "NAME_CONFLICT",
                channel: Some(first),
                zone: None,
                preset: None,
                message: format!("Same channel name used on different frequencies: {list}"),
                fix: None,
                safe_for_batch: false,
            });
        }
    }

    // 4. Zone capacity, empty zones, and orphaned priority channels.
    for (idx, z) in set.zones.iter().enumerate() {
        let count = set.channels.iter().filter(|c| c.zone == Some(idx as u16)).count();
        if count == 0 {
            issues.push(LintIssue {
                severity: Severity::Info,
                code: "EMPTY_ZONE",
                channel: None,
                zone: Some(z.number),
                preset: None,
                message: format!("Zone {} ({}) has no channels assigned", z.number, z.name),
                fix: Some(FixAction::DeleteZone(idx)),
                safe_for_batch: false,
            });
        } else if count > ZONE_CAP {
            issues.push(LintIssue {
                severity: Severity::Error,
                code: "ZONE_OVER_CAP",
                channel: None,
                zone: Some(z.number),
                preset: None,
                message: format!(
                    "Zone {} ({}) has {count} channels (radio maximum is {ZONE_CAP})",
                    z.number, z.name
                ),
                fix: None,
                safe_for_batch: false,
            });
        } else if count >= 230 {
            issues.push(LintIssue {
                severity: Severity::Info,
                code: "ZONE_NEAR_CAP",
                channel: None,
                zone: Some(z.number),
                preset: None,
                message: format!("Zone {} ({}) is at {count}/{ZONE_CAP} channels", z.number, z.name),
                fix: None,
                safe_for_batch: false,
            });
        }

        if let Some(p1) = z.pri1 {
            if !existing_nums.contains(&p1) {
                issues.push(LintIssue {
                    severity: Severity::Warning,
                    code: "ORPHAN_PRIORITY",
                    channel: None,
                    zone: Some(z.number),
                    preset: None,
                    message: format!("Zone {} ({}) Priority 1 references missing channel #{p1}", z.number, z.name),
                    fix: Some(FixAction::ClearZonePriority { zone_idx: idx, slot: 1 }),
                    safe_for_batch: true,
                });
            }
        }
        if let Some(p2) = z.pri2 {
            if !existing_nums.contains(&p2) {
                issues.push(LintIssue {
                    severity: Severity::Warning,
                    code: "ORPHAN_PRIORITY",
                    channel: None,
                    zone: Some(z.number),
                    preset: None,
                    message: format!("Zone {} ({}) Priority 2 references missing channel #{p2}", z.number, z.name),
                    fix: Some(FixAction::ClearZonePriority { zone_idx: idx, slot: 2 }),
                    safe_for_batch: true,
                });
            }
        }
    }

    // 5. Orphaned home channel.
    if let Some(h) = home {
        if !existing_nums.contains(&h) {
            issues.push(LintIssue {
                severity: Severity::Warning,
                code: "ORPHAN_HOME",
                channel: None,
                zone: None,
                preset: None,
                message: format!("Radio home channel #{h} does not exist in the channel table"),
                fix: Some(FixAction::ClearHome),
                safe_for_batch: true,
            });
        }
    }

    // 6. Range preset validation.
    for p in presets_list {
        if let Some(err) = presets::check(p) {
            issues.push(LintIssue {
                severity: Severity::Error,
                code: "INVALID_PRESET",
                channel: None,
                zone: None,
                preset: Some(p.number),
                message: format!("Range preset #{} ({}): {err}", p.number, p.name),
                fix: None,
                safe_for_batch: false,
            });
        }
    }

    // Sort highest severity first, then by channel/zone number.
    issues.sort_by_key(|i| (i.severity, i.channel.unwrap_or(u16::MAX), i.zone.unwrap_or(u16::MAX)));
    issues
}

/// Apply one `FixAction` to `(set, home)`. Returns true if state changed.
pub fn apply_fix(set: &mut Set, home: &mut Option<u16>, action: &FixAction) -> bool {
    match action {
        FixAction::SetRxOnly(num) => {
            if let Some(c) = set.channels.iter_mut().find(|c| c.number == *num) {
                if !c.rx_only {
                    c.rx_only = true;
                    return true;
                }
            }
            false
        }
        FixAction::SetMode { channel, mode } => {
            if let Some(c) = set.channels.iter_mut().find(|c| c.number == *channel) {
                if c.mode != *mode {
                    c.mode = mode.clone();
                    return true;
                }
            }
            false
        }
        FixAction::NormalizeName { channel, name } => {
            if let Some(c) = set.channels.iter_mut().find(|c| c.number == *channel) {
                if c.name != *name {
                    c.name = name.clone();
                    return true;
                }
            }
            false
        }
        FixAction::DeleteChannel(num) => {
            let before = set.channels.len();
            set.channels.retain(|c| c.number != *num);
            if *home == Some(*num) {
                *home = None;
            }
            for z in &mut set.zones {
                if z.pri1 == Some(*num) {
                    z.pri1 = None;
                }
                if z.pri2 == Some(*num) {
                    z.pri2 = None;
                }
            }
            set.channels.len() != before
        }
        FixAction::DeleteZone(idx) => {
            if *idx >= set.zones.len() {
                return false;
            }
            set.zones.remove(*idx);
            for (i, z) in set.zones.iter_mut().enumerate() {
                z.number = (i + 1) as u16;
            }
            let del = *idx as u16;
            for ch in &mut set.channels {
                match ch.zone {
                    Some(z) if z == del => ch.zone = None,
                    Some(z) if z > del => ch.zone = Some(z - 1),
                    _ => {}
                }
            }
            true
        }
        FixAction::ClearZonePriority { zone_idx, slot } => {
            let Some(z) = set.zones.get_mut(*zone_idx) else { return false };
            match slot {
                1 if z.pri1.is_some() => {
                    z.pri1 = None;
                    true
                }
                2 if z.pri2.is_some() => {
                    z.pri2 = None;
                    true
                }
                _ => false,
            }
        }
        FixAction::ClearHome => {
            if home.is_some() {
                *home = None;
                true
            } else {
                false
            }
        }
    }
}

/// Apply all non-destructive (`safe_for_batch`) fixes in one pass. Returns number of fixes applied.
pub fn apply_all_safe_fixes(set: &mut Set, home: &mut Option<u16>, cfg: LintConfig) -> usize {
    let issues = lint_all(set, *home, &[], cfg);
    let mut applied = 0usize;
    for issue in &issues {
        if issue.safe_for_batch {
            if let Some(fix) = &issue.fix {
                if apply_fix(set, home, fix) {
                    applied += 1;
                }
            }
        }
    }
    applied
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_console_core::channels::{ChanView, ZoneView};
    use ferrite_console_core::demo::demo_set;

    /// The radio's region byte is `txplan::Region::ALL`'s index + 1: Canada (2) is Region 2, not Asia-Pacific.
    #[test]
    fn radio_region_byte_maps_to_itu_region() {
        let want = [
            (0, Region::Region2Americas),
            (1, Region::Region2Americas),
            (2, Region::Region2Americas),
            (3, Region::Region1EuropeAfrica),
            (4, Region::Region1EuropeAfrica),
            (5, Region::Region3AsiaPacific),
            (6, Region::Region3AsiaPacific),
            (7, Region::Region3AsiaPacific),
            (8, Region::Region2Americas),
        ];
        for (b, r) in want {
            assert_eq!(Region::from_radio_byte(b), r, "byte {b}");
        }
    }

    #[test]
    fn catches_and_fixes_airband_tx_mode_and_name() {
        let mut set = Set::default();
        let mut ch = ChanView::new(1, 12_150_000); // 121.50000 MHz Airband
        ch.name = "GUARD@TOWER  ".into();
        ch.mode = "FM".into();
        ch.rx_only = false;
        set.channels.push(ch);

        let issues = lint_all(&set, Some(999), &[], LintConfig::default());
        assert!(issues.iter().any(|i| i.code == "TX_RX_ONLY_SVC"));
        assert!(issues.iter().any(|i| i.code == "AIRBAND_NOT_AM"));
        assert!(issues.iter().any(|i| i.code == "NAME_NEEDS_NORM"));
        assert!(issues.iter().any(|i| i.code == "ORPHAN_HOME"));

        let mut home = Some(999);
        let n = apply_all_safe_fixes(&mut set, &mut home, LintConfig::default());
        assert_eq!(n, 4);
        assert!(set.channels[0].rx_only);
        assert_eq!(set.channels[0].mode, "AM");
        assert_eq!(set.channels[0].name, "GUARD-TOWER");
        assert_eq!(home, None);

        let after = lint_all(&set, home, &[], LintConfig::default());
        assert!(after.is_empty(), "expected 0 issues after safe batch fix, got: {after:?}");
    }

    #[test]
    fn regional_repeater_offset_and_missing_tone_checks() {
        let mut set = Set::default();
        // 70cm repeater with 5.0 MHz offset (valid in Region 2, unusual in Region 1) and no TX tone
        let mut rpt = ChanView::new(10, 44_400_000); // 444.000 MHz
        rpt.name = "UHF RPT".into();
        rpt.duplex = "+".into();
        rpt.offset = "5.00000".into();
        rpt.tx_tone = "off".into();
        set.channels.push(rpt);

        let r2 = lint_all(&set, None, &[], LintConfig { region: Region::Region2Americas });
        assert!(r2.iter().any(|i| i.code == "RPT_NO_TONE"));
        assert!(!r2.iter().any(|i| i.code == "RPT_UNUSUAL_OFFSET"));

        // 438.5 MHz with 5.0 MHz offset is non-standard in ITU Region 1 (7.6 / 1.6 MHz)
        set.channels[0].rx = "438.50000".into();
        let r1 = lint_all(&set, None, &[], LintConfig { region: Region::Region1EuropeAfrica });
        assert!(r1.iter().any(|i| i.code == "RPT_UNUSUAL_OFFSET"));
    }

    #[test]
    fn catches_duplicates_and_orphan_zone_priority() {
        let mut set = demo_set();
        let mut dup = set.channels[0].clone();
        dup.number = 3998;
        set.channels.push(dup);

        set.zones.push(ZoneView::new((set.zones.len() + 1) as u16, "EMPTY"));
        set.zones[0].pri1 = Some(3500);

        let issues = lint_all(&set, None, &[], LintConfig::default());
        assert!(issues.iter().any(|i| i.code == "DUP_RF" && i.channel == Some(3998)));
        assert!(issues.iter().any(|i| i.code == "EMPTY_ZONE"));
        assert!(issues.iter().any(|i| i.code == "ORPHAN_PRIORITY"));

        // Safe batch fix clears orphan priority but does NOT destructively delete duplicates/zones.
        let mut home = None;
        apply_all_safe_fixes(&mut set, &mut home, LintConfig::default());
        assert_eq!(set.zones[0].pri1, None);
        assert!(set.channels.iter().any(|c| c.number == 3998));

        // Individual fix deletes the duplicate channel cleanly.
        assert!(apply_fix(&mut set, &mut home, &FixAction::DeleteChannel(3998)));
        assert!(!set.channels.iter().any(|c| c.number == 3998));
    }
}
