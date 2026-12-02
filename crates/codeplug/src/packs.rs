//! Modular Zone Packs: extract any zone + its channels into a reusable portable bundle,
//! save/load as JSON, and install into any codeplug's free slots with `ZONE_CAP` safety.

use std::collections::BTreeSet;

use ferrite_console_core::channels::{ChanView, ZoneView, MAX_CHANNELS, ZONE_CAP};
use ferrite_console_core::plan::Set;
use ferrite_console_core::radioside::MAX_ZONES;
use serde::{Deserialize, Serialize};

use crate::CodeplugError;

pub const PACK_FORMAT: &str = "rustplug-zone-pack";
pub const PACK_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZonePack {
    pub format: String,
    pub version: u32,
    pub name: String,
    pub description: String,
    pub zone: ZoneView,
    pub channels: Vec<ChanView>,
}

/// Extract zone at 0-based `zone_idx` and all its member channels into a standalone `ZonePack`.
pub fn extract_zone_pack(set: &Set, zone_idx: usize, description: &str) -> Result<ZonePack, CodeplugError> {
    let z = set
        .zones
        .get(zone_idx)
        .ok_or_else(|| CodeplugError::InvalidArchive("zone index out of bounds".into()))?;

    let mut channels: Vec<ChanView> = set
        .channels
        .iter()
        .filter(|c| c.zone == Some(zone_idx as u16))
        .cloned()
        .collect();
    if channels.is_empty() {
        return Err(CodeplugError::InvalidArchive(format!(
            "zone {:?} has no channels to pack",
            z.name
        )));
    }
    // Normalize relative numbering 1..=N and strip old zone index.
    for (i, c) in channels.iter_mut().enumerate() {
        c.number = (i + 1) as u16;
        c.zone = None;
    }

    let mut zone = z.clone();
    zone.number = 1;
    zone.pri1 = None;
    zone.pri2 = None;

    Ok(ZonePack {
        format: PACK_FORMAT.into(),
        version: PACK_VERSION,
        name: zone.name.clone(),
        description: description.trim().to_string(),
        zone,
        channels,
    })
}

/// Install a `ZonePack` into `target`, creating a new zone (or reusing a matching one with room)
/// and placing its channels into the first contiguous free run (falling back to free gaps).
pub fn install_zone_pack(target: &Set, pack: &ZonePack) -> Result<(Set, usize), CodeplugError> {
    let n = pack.channels.len();
    if n == 0 {
        return Ok((target.clone(), 0));
    }
    if n > ZONE_CAP {
        return Err(CodeplugError::Capacity(format!(
            "pack {:?} has {n} channels (radio maximum per zone is {ZONE_CAP})",
            pack.name
        )));
    }

    let used: BTreeSet<u16> = target.channels.iter().map(|c| c.number).collect();
    let free: Vec<u16> = (1..=MAX_CHANNELS).filter(|k| !used.contains(k)).collect();
    if free.len() < n {
        return Err(CodeplugError::Capacity(format!(
            "pack needs {n} free slots, but only {} remain",
            free.len()
        )));
    }

    // Prefer a contiguous free run after the highest existing channel; else first contiguous run; else gaps.
    let highest = used.last().copied().unwrap_or(0);
    let slots = find_contiguous(&free, n, highest.saturating_add(1))
        .or_else(|| find_contiguous(&free, n, 1))
        .unwrap_or_else(|| free[..n].to_vec());

    let mut out = target.clone();
    if out.zones.len() >= MAX_ZONES {
        return Err(CodeplugError::Capacity(format!(
            "cannot add zone for pack {:?}: radio already has {MAX_ZONES} zones",
            pack.name
        )));
    }

    // Pick unique zone name if one already exists with the same name.
    let mut zname = pack.zone.name.clone();
    if out.zones.iter().any(|z| z.name.eq_ignore_ascii_case(&zname)) {
        for suffix in 2..=99 {
            let cand = format!("{} {}", truncate_str(&pack.zone.name, 13), suffix);
            if !out.zones.iter().any(|z| z.name.eq_ignore_ascii_case(&cand)) {
                zname = cand;
                break;
            }
        }
    }

    let zone_idx = out.zones.len() as u16;
    let mut new_z = pack.zone.clone();
    new_z.number = zone_idx + 1;
    new_z.name = zname;
    new_z.pri1 = None;
    new_z.pri2 = None;
    out.zones.push(new_z);

    for (orig, slot) in pack.channels.iter().zip(slots) {
        let mut ch = orig.clone();
        ch.number = slot;
        ch.zone = Some(zone_idx);
        out.channels.push(ch);
    }
    out.channels.sort_by_key(|c| c.number);

    Ok((out, n))
}

fn find_contiguous(free: &[u16], len: usize, min_start: u16) -> Option<Vec<u16>> {
    if len == 0 || free.len() < len {
        return None;
    }
    let mut run_start = 0usize;
    for i in 0..free.len() {
        if i > 0 && free[i] != free[i - 1] + 1 {
            run_start = i;
        }
        if free[run_start] < min_start {
            if free[i] >= min_start {
                run_start = i;
            } else {
                continue;
            }
        }
        if i - run_start + 1 >= len {
            return Some(free[run_start..run_start + len].to_vec());
        }
    }
    None
}

fn truncate_str(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub fn pack_to_json(pack: &ZonePack) -> Result<String, CodeplugError> {
    serde_json::to_string_pretty(pack)
        .map_err(|e| CodeplugError::InvalidArchive(format!("pack json: {e}")))
}

pub fn pack_from_json(text: &str) -> Result<ZonePack, CodeplugError> {
    let p: ZonePack = serde_json::from_str(text)
        .map_err(|e| CodeplugError::InvalidArchive(format!("bad zone pack JSON: {e}")))?;
    if p.format != PACK_FORMAT {
        return Err(CodeplugError::InvalidArchive(format!(
            "unexpected pack format {:?} (expected {PACK_FORMAT:?})",
            p.format
        )));
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_console_core::demo::demo_set;

    #[test]
    fn extract_serialize_and_install_zone_pack() {
        let base = demo_set();
        let pack = extract_zone_pack(&base, 0, "Sample home repeaters").expect("extract pack");
        let json = pack_to_json(&pack).expect("pack json");
        let parsed = pack_from_json(&json).expect("parse pack");
        assert_eq!(parsed.channels.len(), pack.channels.len());

        let (installed, count) = install_zone_pack(&base, &parsed).expect("install pack");
        assert_eq!(count, pack.channels.len());
        assert_eq!(installed.channels.len(), base.channels.len() + count);
        assert_eq!(installed.zones.len(), base.zones.len() + 1);
    }
}
