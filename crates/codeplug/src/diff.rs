//! Slot-based and Semantic RF codeplug diffing & selective cherry-pick merge engine.

use std::collections::{BTreeMap, BTreeSet};

use ferrite_console_core::channels::{ChanView, ZoneView, MAX_CHANNELS};
use ferrite_console_core::plan::Set;
use ferrite_console_core::radioside::MAX_ZONES;

use crate::CodeplugError;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchMode {
    /// Match channels by channel slot number (`1..=4000`).
    #[default]
    BySlot,
    /// Match channels semantically by `(rx, duplex, offset, mode, tx_tone, rx_tone)`
    /// so renumbered codeplugs diff cleanly without false churn.
    SemanticRf,
}

impl MatchMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::BySlot => "Match by Slot #",
            Self::SemanticRf => "Match Semantically (RF + Tone + Mode)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    OnlyCurrent,
    OnlyIncoming,
    Modified,
    /// In SemanticRf mode: identical channel fields, only slot number differs.
    RenumberedOnly,
    Identical,
}

impl DiffKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::OnlyCurrent => "Current only",
            Self::OnlyIncoming => "Incoming only",
            Self::Modified => "Modified",
            Self::RenumberedOnly => "Moved slot",
            Self::Identical => "Same",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeDecision {
    KeepCurrent,
    TakeIncoming,
    /// Place incoming channel into the next free slot without overwriting an existing channel.
    AppendFree,
}

impl MergeDecision {
    pub fn label(self) -> &'static str {
        match self {
            Self::KeepCurrent => "Keep",
            Self::TakeIncoming => "Take",
            Self::AppendFree => "Append",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChannelDiffRow {
    pub id: usize,
    pub kind: DiffKind,
    pub current: Option<ChanView>,
    pub incoming: Option<ChanView>,
    pub current_zone_name: Option<String>,
    pub incoming_zone_name: Option<String>,
    pub changed_fields: Vec<String>,
    pub decision: MergeDecision,
}

#[derive(Clone, Debug, Default)]
pub struct CodeplugDiff {
    pub mode: MatchMode,
    pub rows: Vec<ChannelDiffRow>,
    pub only_current: usize,
    pub only_incoming: usize,
    pub modified: usize,
    pub renumbered: usize,
    pub identical: usize,
}

#[derive(Clone, Debug, Default)]
pub struct MergeReport {
    pub taken: usize,
    pub appended: usize,
    pub zones_created: usize,
}

type RfKey = (String, String, String, String, String, String);

fn rf_key(c: &ChanView) -> RfKey {
    (
        c.rx.trim().to_string(),
        c.duplex.trim().to_string(),
        c.offset.trim().to_string(),
        c.mode.trim().to_ascii_uppercase(),
        c.tx_tone.trim().to_ascii_lowercase(),
        c.rx_tone.trim().to_ascii_lowercase(),
    )
}

fn zone_name_of(set: &Set, z: Option<u16>) -> Option<String> {
    z.and_then(|i| set.zones.get(i as usize)).map(|z| z.name.clone())
}

fn diff_fields(a: &ChanView, a_zone: Option<&str>, b: &ChanView, b_zone: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    if a.name != b.name {
        out.push("name".into());
    }
    if a.rx != b.rx {
        out.push("rx".into());
    }
    if a.duplex != b.duplex || a.offset != b.offset {
        out.push("tx/shift".into());
    }
    if a.mode != b.mode {
        out.push("mode".into());
    }
    if a.tx_tone != b.tx_tone || a.rx_tone != b.rx_tone {
        out.push("tones".into());
    }
    if a.power != b.power {
        out.push("power".into());
    }
    if a.step != b.step || a.squelch != b.squelch {
        out.push("step/sq".into());
    }
    if a_zone != b_zone {
        out.push("zone".into());
    }
    if a.rx_only != b.rx_only
        || a.skip != b.skip
        || a.priority != b.priority
        || a.busy != b.busy
        || a.reverse != b.reverse
        || a.aprs != b.aprs
        || a.hidden != b.hidden
    {
        out.push("flags".into());
    }
    if a.pos != b.pos {
        out.push("position".into());
    }
    out
}

/// Compare two `Set`s (`current` vs `incoming`) using either Slot # or Semantic RF matching.
pub fn compare_sets(current: &Set, incoming: &Set, mode: MatchMode) -> CodeplugDiff {
    let mut diff = CodeplugDiff { mode, ..Default::default() };
    let mut next_id = 0usize;

    match mode {
        MatchMode::BySlot => {
            let cur_map: BTreeMap<u16, &ChanView> =
                current.channels.iter().map(|c| (c.number, c)).collect();
            let inc_map: BTreeMap<u16, &ChanView> =
                incoming.channels.iter().map(|c| (c.number, c)).collect();
            let all_nums: BTreeSet<u16> = cur_map.keys().chain(inc_map.keys()).copied().collect();

            for num in all_nums {
                let c = cur_map.get(&num).copied();
                let i = inc_map.get(&num).copied();
                let cz = c.and_then(|x| zone_name_of(current, x.zone));
                let iz = i.and_then(|x| zone_name_of(incoming, x.zone));

                let (kind, changed_fields, decision) = match (c, i) {
                    (Some(a), Some(b)) => {
                        let fields = diff_fields(a, cz.as_deref(), b, iz.as_deref());
                        if fields.is_empty() {
                            diff.identical += 1;
                            (DiffKind::Identical, fields, MergeDecision::KeepCurrent)
                        } else {
                            diff.modified += 1;
                            (DiffKind::Modified, fields, MergeDecision::KeepCurrent)
                        }
                    }
                    (Some(_), None) => {
                        diff.only_current += 1;
                        (DiffKind::OnlyCurrent, Vec::new(), MergeDecision::KeepCurrent)
                    }
                    (None, Some(_)) => {
                        diff.only_incoming += 1;
                        (DiffKind::OnlyIncoming, Vec::new(), MergeDecision::KeepCurrent)
                    }
                    (None, None) => continue,
                };

                diff.rows.push(ChannelDiffRow {
                    id: next_id,
                    kind,
                    current: c.cloned(),
                    incoming: i.cloned(),
                    current_zone_name: cz,
                    incoming_zone_name: iz,
                    changed_fields,
                    decision,
                });
                next_id += 1;
            }
        }
        MatchMode::SemanticRf => {
            let mut inc_by_rf: BTreeMap<RfKey, Vec<&ChanView>> = BTreeMap::new();
            for ch in &incoming.channels {
                inc_by_rf.entry(rf_key(ch)).or_default().push(ch);
            }

            for cur in &current.channels {
                let cz = zone_name_of(current, cur.zone);
                let matched = inc_by_rf
                    .get_mut(&rf_key(cur))
                    .and_then(|list| (!list.is_empty()).then(|| list.remove(0)));

                if let Some(inc) = matched {
                    let iz = zone_name_of(incoming, inc.zone);
                    let fields = diff_fields(cur, cz.as_deref(), inc, iz.as_deref());
                    let kind = if !fields.is_empty() {
                        diff.modified += 1;
                        DiffKind::Modified
                    } else if cur.number != inc.number {
                        diff.renumbered += 1;
                        DiffKind::RenumberedOnly
                    } else {
                        diff.identical += 1;
                        DiffKind::Identical
                    };
                    diff.rows.push(ChannelDiffRow {
                        id: next_id,
                        kind,
                        current: Some(cur.clone()),
                        incoming: Some(inc.clone()),
                        current_zone_name: cz,
                        incoming_zone_name: iz,
                        changed_fields: fields,
                        decision: MergeDecision::KeepCurrent,
                    });
                } else {
                    diff.only_current += 1;
                    diff.rows.push(ChannelDiffRow {
                        id: next_id,
                        kind: DiffKind::OnlyCurrent,
                        current: Some(cur.clone()),
                        incoming: None,
                        current_zone_name: cz,
                        incoming_zone_name: None,
                        changed_fields: Vec::new(),
                        decision: MergeDecision::KeepCurrent,
                    });
                }
                next_id += 1;
            }

            // Remaining unmatched incoming channels
            let mut leftover: Vec<&ChanView> = inc_by_rf.into_values().flatten().collect();
            leftover.sort_by_key(|c| c.number);
            for inc in leftover {
                let iz = zone_name_of(incoming, inc.zone);
                diff.only_incoming += 1;
                diff.rows.push(ChannelDiffRow {
                    id: next_id,
                    kind: DiffKind::OnlyIncoming,
                    current: None,
                    incoming: Some(inc.clone()),
                    current_zone_name: None,
                    incoming_zone_name: iz,
                    changed_fields: Vec::new(),
                    decision: MergeDecision::KeepCurrent,
                });
                next_id += 1;
            }
        }
    }

    diff
}

/// Find or create a zone by name (case-insensitive) inside `out.zones`.
fn ensure_zone(
    out: &mut Set,
    name: Option<&str>,
    incoming: &Set,
    incoming_zone_idx: Option<u16>,
    created_count: &mut usize,
) -> Result<Option<u16>, CodeplugError> {
    let Some(name) = name.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    if let Some(pos) = out.zones.iter().position(|z| z.name.eq_ignore_ascii_case(name)) {
        return Ok(Some(pos as u16));
    }
    if out.zones.len() >= MAX_ZONES {
        return Err(CodeplugError::Capacity(format!(
            "cannot create zone {name:?}: radio already has {MAX_ZONES} zones"
        )));
    }
    let num = (out.zones.len() + 1) as u16;
    let mut new_z = incoming_zone_idx
        .and_then(|zi| incoming.zones.get(zi as usize))
        .cloned()
        .unwrap_or_else(|| ZoneView::new(num, name));
    new_z.number = num;
    new_z.pri1 = None;
    new_z.pri2 = None;
    out.zones.push(new_z);
    *created_count += 1;
    Ok(Some((out.zones.len() - 1) as u16))
}

fn next_free_slot(used: &BTreeSet<u16>, prefer_after: u16) -> Option<u16> {
    (prefer_after..=MAX_CHANNELS)
        .chain(1..prefer_after)
        .find(|n| !used.contains(n))
}

/// Apply per-row `MergeDecision`s onto `current`, returning the merged `Set` and summary report.
pub fn apply_selective_merge(
    current: &Set,
    incoming: &Set,
    rows: &[ChannelDiffRow],
) -> Result<(Set, MergeReport), CodeplugError> {
    let mut out = current.clone();
    let mut by_num: BTreeMap<u16, ChanView> =
        out.channels.iter().cloned().map(|c| (c.number, c)).collect();
    let mut report = MergeReport::default();

    // Pass 1: TakeIncoming (replaces matching current slot, or writes at incoming slot).
    for row in rows {
        if row.decision != MergeDecision::TakeIncoming {
            continue;
        }
        let Some(mut inc) = row.incoming.clone() else {
            continue;
        };
        let target_num = row.current.as_ref().map(|c| c.number).unwrap_or(inc.number);
        inc.number = target_num;
        let orig_zi = inc.zone;
        inc.zone = ensure_zone(
            &mut out,
            row.incoming_zone_name.as_deref(),
            incoming,
            orig_zi,
            &mut report.zones_created,
        )?;
        by_num.insert(target_num, inc);
        report.taken += 1;
    }

    // Pass 2: AppendFree (places incoming channel into next free slot without overwriting anything).
    let mut used: BTreeSet<u16> = by_num.keys().copied().collect();
    let mut cursor = used.last().copied().unwrap_or(0).saturating_add(1).min(MAX_CHANNELS);

    for row in rows {
        if row.decision != MergeDecision::AppendFree {
            continue;
        }
        let Some(mut inc) = row.incoming.clone() else {
            continue;
        };
        let slot = next_free_slot(&used, cursor)
            .ok_or_else(|| CodeplugError::Capacity(format!("all {MAX_CHANNELS} channel slots are full")))?;
        used.insert(slot);
        cursor = slot.saturating_add(1).min(MAX_CHANNELS);
        inc.number = slot;
        let orig_zi = inc.zone;
        inc.zone = ensure_zone(
            &mut out,
            row.incoming_zone_name.as_deref(),
            incoming,
            orig_zi,
            &mut report.zones_created,
        )?;
        by_num.insert(slot, inc);
        report.appended += 1;
    }

    out.channels = by_num.into_values().collect();
    Ok((out, report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_console_core::demo::demo_set;

    #[test]
    fn semantic_diff_detects_renumbered_channel_and_selective_append() {
        let base = demo_set();
        let mut incoming = base.clone();

        // Shift every channel up by 100 slots and rename channel #1's copy + add a brand new channel.
        for c in &mut incoming.channels {
            c.number += 100;
        }
        incoming.channels[0].name = "RENAMED RPT".into();
        let mut extra = incoming.channels[0].clone();
        extra.number = 500;
        extra.rx = "446.00000".into();
        extra.duplex = String::new();
        extra.offset = String::new();
        extra.name = "70CM SIMPLEX".into();
        incoming.channels.push(extra);

        let mut d = compare_sets(&base, &incoming, MatchMode::SemanticRf);
        assert_eq!(d.modified, 1);
        assert_eq!(d.only_incoming, 1);
        assert!(d.renumbered >= base.channels.len() - 1);

        // Append the new channel to free slots and take the modified one into its current slot.
        for row in &mut d.rows {
            if row.kind == DiffKind::OnlyIncoming {
                row.decision = MergeDecision::AppendFree;
            } else if row.kind == DiffKind::Modified {
                row.decision = MergeDecision::TakeIncoming;
            }
        }
        let (merged, report) = apply_selective_merge(&base, &incoming, &d.rows).expect("merge");
        assert_eq!(report.taken, 1);
        assert_eq!(report.appended, 1);
        assert_eq!(merged.channels.len(), base.channels.len() + 1);
        assert_eq!(merged.channels[0].name, "RENAMED RPT");
        assert!(merged.channels.iter().any(|c| c.name == "70CM SIMPLEX"));
    }
}
