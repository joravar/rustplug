//! Pure-Rust editor state for Channels, Zones, Range Presets, and Radio Settings.
//!
//! Kept free of `egui` types so every edit, arrangement, CHIRP import/export,
//! undo/redo step, and 4,000-channel table row build is directly unit-testable.

use std::collections::{BTreeMap, BTreeSet};

use ferrite_console_core::arrange;
use ferrite_console_core::channels::{parse_mhz, ChanView, ZoneView, MAX_CHANNELS};
use ferrite_console_core::chirp;
use ferrite_console_core::plan::Set;
use ferrite_console_core::presets::{self, PresetView, MAX_PRESETS};
use ferrite_console_core::radioside::MAX_ZONES;
use ferrite_console_core::settings::{self, Extras};
use rustplug_codeplug::diff_summary;
use serde::{Deserialize, Serialize};

const MAX_UNDO: usize = 100;
const DEFAULT_NEW_RX_10HZ: u32 = 14_652_000; // 146.52000 MHz (2m national calling)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoneFilter {
    All,
    Unzoned,
    Index(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BandFilter {
    All,
    Vhf2m,
    Vhf125m,
    Uhf70cm,
    Airband,
    GmrsFrs,
    MarineNoaa,
    HfOther,
}

impl BandFilter {
    pub const ALL: [BandFilter; 8] = [
        Self::All,
        Self::Vhf2m,
        Self::Vhf125m,
        Self::Uhf70cm,
        Self::Airband,
        Self::GmrsFrs,
        Self::MarineNoaa,
        Self::HfOther,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All bands",
            Self::Vhf2m => "2m (144–148)",
            Self::Vhf125m => "1.25m (222–225)",
            Self::Uhf70cm => "70cm (420–450)",
            Self::Airband => "Airband (108–137)",
            Self::GmrsFrs => "GMRS/FRS (462–467)",
            Self::MarineNoaa => "Marine/NOAA (156–163)",
            Self::HfOther => "HF / Other",
        }
    }

    pub fn matches_10hz(self, rx: u32) -> bool {
        match self {
            Self::All => true,
            Self::Vhf2m => (14_400_000..=14_800_000).contains(&rx),
            Self::Vhf125m => (22_200_000..=22_500_000).contains(&rx),
            Self::Uhf70cm => (42_000_000..=45_000_000).contains(&rx),
            Self::Airband => (10_800_000..=13_700_000).contains(&rx),
            Self::GmrsFrs => (46_250_000..=46_775_000).contains(&rx),
            Self::MarineNoaa => (15_600_000..=16_300_000).contains(&rx),
            Self::HfOther => {
                !Self::Vhf2m.matches_10hz(rx)
                    && !Self::Vhf125m.matches_10hz(rx)
                    && !Self::Uhf70cm.matches_10hz(rx)
                    && !Self::Airband.matches_10hz(rx)
                    && !Self::GmrsFrs.matches_10hz(rx)
                    && !Self::MarineNoaa.matches_10hz(rx)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxFilter {
    All,
    TxEnabled,
    RxOnly,
}

impl TxFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "TX + RX",
            Self::TxEnabled => "TX enabled",
            Self::RxOnly => "RX only",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChannelFilter {
    pub search: String,
    pub zone: ZoneFilter,
    pub band: BandFilter,
    pub tx: TxFilter,
    pub show_empty: bool,
}

impl Default for ChannelFilter {
    fn default() -> Self {
        Self {
            search: String::new(),
            zone: ZoneFilter::All,
            band: BandFilter::All,
            tx: TxFilter::All,
            show_empty: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableRow {
    /// Index into `EditorState::table.channels`.
    Channel(usize),
    /// Empty slot(s) from `start..=end` (inclusive).
    Gap(u16, u16),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorSnapshot {
    pub table: Set,
    pub home: Option<u16>,
    pub presets: Vec<PresetView>,
}

/// Serializable draft saved via `eframe::Storage` so unwritten edits survive restarts/reloads.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PersistedDraft {
    pub table: Set,
    pub home: Option<u16>,
    pub presets: Vec<PresetView>,
}

#[derive(Clone, Debug)]
pub struct ChirpImportSummary {
    pub added_or_updated: usize,
    pub skipped: usize,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct EditorState {
    pub base: Set,
    pub table: Set,
    pub base_home: Option<u16>,
    pub home: Option<u16>,
    pub base_presets: Vec<PresetView>,
    pub presets: Vec<PresetView>,
    pub base_settings: Option<(Vec<u8>, Extras)>,
    pub settings: Option<(Vec<u8>, Extras)>,
    undo: Vec<EditorSnapshot>,
    redo: Vec<EditorSnapshot>,
}

impl EditorState {
    pub fn load_from_radio(
        &mut self,
        set: Set,
        presets: Option<Vec<PresetView>>,
        settings_rec: Option<(Vec<u8>, Extras)>,
    ) {
        let home = settings_rec.as_ref().and_then(|(r, _)| settings::home_channel(r));
        self.base = set.clone();
        self.table = set;
        self.base_home = home;
        self.home = home;
        if let Some(p) = presets {
            self.base_presets = p.clone();
            self.presets = p;
        }
        if let Some(s) = settings_rec {
            self.base_settings = Some(s.clone());
            self.settings = Some(s);
        }
        self.undo.clear();
        self.redo.clear();
    }

    pub fn load_draft(&mut self, draft: PersistedDraft) {
        if !draft.table.channels.is_empty() || !draft.table.zones.is_empty() || !draft.presets.is_empty() {
            self.table = draft.table;
            self.home = draft.home;
            self.presets = draft.presets;
        }
    }

    pub fn to_draft(&self) -> PersistedDraft {
        PersistedDraft {
            table: self.table.clone(),
            home: self.home,
            presets: self.presets.clone(),
        }
    }

    fn snapshot(&self) -> EditorSnapshot {
        EditorSnapshot {
            table: self.table.clone(),
            home: self.home,
            presets: self.presets.clone(),
        }
    }

    pub fn push_undo(&mut self) {
        let snap = self.snapshot();
        if self.undo.last() == Some(&snap) {
            return;
        }
        if self.undo.len() >= MAX_UNDO {
            self.undo.remove(0);
        }
        self.undo.push(snap);
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo.pop() else { return false };
        self.redo.push(self.snapshot());
        self.table = prev.table;
        self.home = prev.home;
        self.presets = prev.presets;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(self.snapshot());
        self.table = next.table;
        self.home = next.home;
        self.presets = next.presets;
        true
    }

    pub fn pending_channel_count(&self) -> usize {
        let d = diff_summary(&self.base, &self.table);
        let z_diff = usize::from(self.base.zones != self.table.zones);
        d.added + d.modified + d.removed + z_diff
    }

    pub fn pending_preset_count(&self) -> usize {
        let p = presets::plan(&self.base_presets, &self.presets);
        p.ops.len() + p.skips.len()
    }

    pub fn pending_settings_count(&self) -> usize {
        match (&self.base_settings, &self.settings) {
            (Some((br, be)), Some((wr, we))) => settings::diff(br, be, wr, we).len(),
            _ => 0,
        }
    }

    /// Find the first unused channel number `1..=MAX_CHANNELS`.
    pub fn first_free_channel(&self) -> Option<u16> {
        let used: BTreeSet<u16> = self.table.channels.iter().map(|c| c.number).collect();
        (1..=MAX_CHANNELS).find(|n| !used.contains(n))
    }

    /// Add a new channel at `at` (inserting/shifting if occupied) or the first free slot.
    pub fn add_channel(&mut self, at: Option<u16>, zone: Option<u16>) -> Result<u16, String> {
        let target = match at {
            Some(n) => n,
            None => self
                .first_free_channel()
                .ok_or_else(|| format!("All {MAX_CHANNELS} channel slots are full."))?,
        };
        let mut ch = ChanView::new(target, DEFAULT_NEW_RX_10HZ);
        ch.name = format!("CH {target}");
        ch.zone = zone;

        let arr = arrange::insert(&self.table, self.home, target, &ch)?;
        self.push_undo();
        self.table = arr.set;
        self.home = arr.home;
        Ok(arr.added.unwrap_or(target))
    }

    /// Duplicate an existing channel directly after it (shifting later channels if needed).
    pub fn duplicate_channel(&mut self, num: u16) -> Result<u16, String> {
        let orig = self
            .table
            .channels
            .iter()
            .find(|c| c.number == num)
            .cloned()
            .ok_or_else(|| format!("Channel #{num} not found."))?;
        let target = if num < MAX_CHANNELS {
            num + 1
        } else {
            self.first_free_channel()
                .ok_or_else(|| format!("All {MAX_CHANNELS} channel slots are full."))?
        };
        let mut copy = orig;
        copy.number = target;
        let arr = arrange::insert(&self.table, self.home, target, &copy)?;
        self.push_undo();
        self.table = arr.set;
        self.home = arr.home;
        Ok(arr.added.unwrap_or(target))
    }

    /// Delete all channels whose numbers are in `nums`.
    pub fn delete_channels(&mut self, nums: &BTreeSet<u16>) -> usize {
        if nums.is_empty() {
            return 0;
        }
        let before = self.table.channels.len();
        if !self.table.channels.iter().any(|c| nums.contains(&c.number)) {
            return 0;
        }
        self.push_undo();
        self.table.channels.retain(|c| !nums.contains(&c.number));
        if self.home.is_some_and(|h| nums.contains(&h)) {
            self.home = None;
        }
        for z in &mut self.table.zones {
            if z.pri1.is_some_and(|p| nums.contains(&p)) {
                z.pri1 = None;
            }
            if z.pri2.is_some_and(|p| nums.contains(&p)) {
                z.pri2 = None;
            }
        }
        before - self.table.channels.len()
    }

    /// Move a set of selected channels to contiguous numbers starting at `start`.
    pub fn move_selected_to(&mut self, nums: &BTreeSet<u16>, start: u16) -> Result<usize, String> {
        let picked: Vec<u16> = nums.iter().copied().collect();
        if picked.is_empty() {
            return Ok(0);
        }
        let arr = arrange::move_block(&self.table, self.home, &picked, start)?;
        self.push_undo();
        self.table = arr.set;
        self.home = arr.home;
        Ok(arr.moved.len())
    }

    /// Move a single channel up (`delta = -1`) or down (`delta = +1`) by one slot/neighbor.
    pub fn nudge_channel(&mut self, num: u16, delta: i32) -> Result<u16, String> {
        let idx = self
            .table
            .channels
            .iter()
            .position(|c| c.number == num)
            .ok_or_else(|| format!("Channel #{num} not found."))?;
        let target = if delta < 0 {
            if idx > 0 {
                self.table.channels[idx - 1].number
            } else if num > 1 {
                num - 1
            } else {
                return Ok(num);
            }
        } else if idx + 1 < self.table.channels.len() {
            self.table.channels[idx + 1].number
        } else if num < MAX_CHANNELS {
            num + 1
        } else {
            return Ok(num);
        };
        let arr = arrange::move_block(&self.table, self.home, &[num], target)?;
        self.push_undo();
        self.table = arr.set;
        self.home = arr.home;
        Ok(target)
    }

    /// Renumber every channel sequentially from `start`.
    pub fn renumber_all(&mut self, start: u16) -> Result<usize, String> {
        let arr = arrange::renumber(&self.table, self.home, start)?;
        if arr.moved.is_empty() {
            return Ok(0);
        }
        self.push_undo();
        self.table = arr.set;
        self.home = arr.home;
        Ok(arr.moved.len())
    }

    /// Apply a closure across all selected channels as a single Undo step.
    pub fn bulk_edit(&mut self, nums: &BTreeSet<u16>, mut edit: impl FnMut(&mut ChanView)) -> usize {
        if nums.is_empty() {
            return 0;
        }
        self.push_undo();
        let mut count = 0usize;
        for ch in &mut self.table.channels {
            if nums.contains(&ch.number) {
                edit(ch);
                count += 1;
            }
        }
        count
    }

    /// Add a new zone at the end.
    pub fn add_zone(&mut self, name: &str) -> Result<u16, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("Zone name cannot be empty.".into());
        }
        if self.table.zones.len() >= MAX_ZONES {
            return Err(format!("Maximum of {MAX_ZONES} zones reached."));
        }
        self.push_undo();
        let num = (self.table.zones.len() + 1) as u16;
        self.table.zones.push(ZoneView::new(num, trimmed));
        Ok(num)
    }

    /// Delete zone at 0-based `idx`, unassigning its channels and shifting higher zone indices down.
    pub fn delete_zone(&mut self, idx: usize) -> Result<(), String> {
        if idx >= self.table.zones.len() {
            return Err("Zone index out of bounds.".into());
        }
        self.push_undo();
        self.table.zones.remove(idx);
        for (i, z) in self.table.zones.iter_mut().enumerate() {
            z.number = (i + 1) as u16;
        }
        let del = idx as u16;
        for ch in &mut self.table.channels {
            match ch.zone {
                Some(z) if z == del => ch.zone = None,
                Some(z) if z > del => ch.zone = Some(z - 1),
                _ => {}
            }
        }
        Ok(())
    }

    /// Move zone at 0-based `idx` up (`delta = -1`) or down (`delta = +1`), keeping channels attached.
    pub fn reorder_zone(&mut self, idx: usize, delta: isize) -> Result<usize, String> {
        let target = idx as isize + delta;
        if idx >= self.table.zones.len() || target < 0 || target as usize >= self.table.zones.len() {
            return Ok(idx);
        }
        let target = target as usize;
        self.push_undo();
        self.table.zones.swap(idx, target);
        for (i, z) in self.table.zones.iter_mut().enumerate() {
            z.number = (i + 1) as u16;
        }
        let (a, b) = (idx as u16, target as u16);
        for ch in &mut self.table.channels {
            if ch.zone == Some(a) {
                ch.zone = Some(b);
            } else if ch.zone == Some(b) {
                ch.zone = Some(a);
            }
        }
        Ok(target)
    }

    pub fn add_preset(&mut self, name: &str) -> Result<usize, String> {
        if self.presets.len() >= MAX_PRESETS {
            return Err(format!("Maximum of {MAX_PRESETS} range presets reached."));
        }
        self.push_undo();
        let num = (self.presets.len() + 1) as u8;
        let label = if name.trim().is_empty() {
            format!("Range {num}")
        } else {
            name.trim().to_string()
        };
        self.presets.push(PresetView::new(num, &label));
        Ok(self.presets.len() - 1)
    }

    pub fn delete_preset(&mut self, idx: usize) {
        if idx >= self.presets.len() {
            return;
        }
        self.push_undo();
        self.presets.remove(idx);
        for (i, p) in self.presets.iter_mut().enumerate() {
            p.number = (i + 1) as u8;
        }
    }

    pub fn export_chirp(&self) -> chirp::Export {
        chirp::export_report(&self.table.channels, &self.table.zones)
    }

    /// Merge CHIRP CSV channels by channel number (updating matching numbers, adding new ones).
    pub fn import_chirp_merge(&mut self, csv: &str) -> Result<ChirpImportSummary, String> {
        let imp = chirp::import(csv, &self.table.zones)?;
        self.push_undo();
        let mut by_num: BTreeMap<u16, ChanView> = self
            .table
            .channels
            .iter()
            .cloned()
            .map(|c| (c.number, c))
            .collect();
        let count = imp.channels.len();
        for mut ch in imp.channels {
            if let Some(existing) = by_num.get(&ch.number) {
                if ch.zone.is_none() {
                    ch.zone = existing.zone;
                }
                if ch.pos.is_none() {
                    ch.pos = existing.pos;
                }
                ch.end_tone = existing.end_tone.clone();
                ch.tail = existing.tail.clone();
                ch.keep = existing.keep;
            }
            by_num.insert(ch.number, ch);
        }
        self.table.channels = by_num.into_values().collect();
        Ok(ChirpImportSummary {
            added_or_updated: count,
            skipped: imp.skipped,
            notes: imp.notes,
        })
    }

    /// Replace all channels with the CHIRP CSV contents.
    pub fn import_chirp_replace(&mut self, csv: &str) -> Result<ChirpImportSummary, String> {
        let imp = chirp::import(csv, &self.table.zones)?;
        self.push_undo();
        let count = imp.channels.len();
        self.table.channels = imp.channels;
        self.table.channels.sort_by_key(|c| c.number);
        Ok(ChirpImportSummary {
            added_or_updated: count,
            skipped: imp.skipped,
            notes: imp.notes,
        })
    }

    /// Append CHIRP CSV channels into free slots inside a brand-new zone.
    pub fn import_chirp_new_zone(&mut self, csv: &str, zone_name: &str) -> Result<ChirpImportSummary, String> {
        let imp = chirp::import(csv, &self.table.zones)?;
        let placed = chirp::into_new_zone(&imp.channels, &self.table, zone_name);
        if !placed.room.is_empty() {
            return Err(placed.room);
        }
        if !placed.name_error.is_empty() {
            return Err(placed.name_error);
        }
        self.push_undo();
        let added = placed.channels.len();
        self.table.zones.extend(placed.zones);
        self.table.channels.extend(placed.channels);
        self.table.channels.sort_by_key(|c| c.number);
        Ok(ChirpImportSummary {
            added_or_updated: added,
            skipped: imp.skipped,
            notes: imp.notes,
        })
    }

    /// Build the virtualized row list (channels + optional collapsible empty-slot gap rows).
    pub fn build_rows(&self, filter: &ChannelFilter) -> Vec<TableRow> {
        let q = filter.search.trim().to_ascii_lowercase();
        let matching: Vec<usize> = self
            .table
            .channels
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                let zone_ok = match filter.zone {
                    ZoneFilter::All => true,
                    ZoneFilter::Unzoned => c.zone.is_none(),
                    ZoneFilter::Index(i) => c.zone == Some(i),
                };
                if !zone_ok {
                    return false;
                }
                let tx_ok = match filter.tx {
                    TxFilter::All => true,
                    TxFilter::TxEnabled => !c.rx_only,
                    TxFilter::RxOnly => c.rx_only,
                };
                if !tx_ok {
                    return false;
                }
                if filter.band != BandFilter::All {
                    let Some(rx) = parse_mhz(&c.rx) else { return false };
                    if !filter.band.matches_10hz(rx) {
                        return false;
                    }
                }
                if q.is_empty() {
                    return true;
                }
                c.name.to_ascii_lowercase().contains(&q)
                    || c.rx.contains(&q)
                    || c.number.to_string() == q
                    || c.mode.to_ascii_lowercase().contains(&q)
                    || c.tx_tone.to_ascii_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect();

        // Empty-slot rows only make sense when viewing the full unfiltered table.
        let show_gaps = filter.show_empty
            && filter.zone == ZoneFilter::All
            && filter.band == BandFilter::All
            && filter.tx == TxFilter::All
            && q.is_empty();

        if !show_gaps {
            return matching.into_iter().map(TableRow::Channel).collect();
        }

        let mut rows = Vec::with_capacity(matching.len() + 32);
        let push_gap = |rows: &mut Vec<TableRow>, a: u16, b: u16| {
            if b - a < 5 {
                for n in a..=b {
                    rows.push(TableRow::Gap(n, n));
                }
            } else {
                rows.push(TableRow::Gap(a, b));
            }
        };

        let mut next = 1u16;
        for idx in matching {
            let num = self.table.channels[idx].number;
            if num > next {
                push_gap(&mut rows, next, num - 1);
            }
            rows.push(TableRow::Channel(idx));
            next = num.saturating_add(1);
        }
        if next <= MAX_CHANNELS {
            rows.push(TableRow::Gap(next, next));
        }
        rows
    }

    /// Add entries from the Channel Library (`FixedSet`s, Near-Me Airports/Repeaters/Sites, or Crossband)
    /// into `self.table` with full undo support.
    pub fn add_library_items(
        &mut self,
        items: &[ferrite_console_core::library::Item],
        split_overfull: bool,
    ) -> ferrite_console_core::library::Added {
        let added = ferrite_console_core::library::add(items, &self.table, split_overfull);
        if !added.channels.is_empty() || !added.zones.is_empty() {
            self.push_undo();
            self.table.zones.extend(added.zones.clone());
            self.table.channels.extend(added.channels.clone());
            self.table.channels.sort_by_key(|c| c.number);
        }
        added
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_console_core::demo::demo_set;

    #[test]
    fn undo_redo_and_arrange_work_cleanly() {
        let mut ed = EditorState::default();
        ed.load_from_radio(demo_set(), None, None);
        let orig_len = ed.table.channels.len();

        let added = ed.add_channel(Some(1), None).expect("insert at #1");
        assert_eq!(added, 1);
        assert_eq!(ed.table.channels.len(), orig_len + 1);
        assert!(ed.can_undo());

        assert!(ed.undo());
        assert_eq!(ed.table.channels.len(), orig_len);
        assert!(ed.can_redo());

        assert!(ed.redo());
        assert_eq!(ed.table.channels.len(), orig_len + 1);

        let moved = ed.renumber_all(1).expect("renumber");
        assert_eq!(ed.table.channels[0].number, 1);
        let _ = moved;
    }

    #[test]
    fn chirp_roundtrip_and_new_zone_import() {
        let mut ed = EditorState::default();
        ed.load_from_radio(demo_set(), None, None);
        let exported = ed.export_chirp();
        assert!(exported.text.contains("Location,Name,Frequency"));

        let prev_zones = ed.table.zones.len();
        let sum = ed
            .import_chirp_new_zone(&exported.text, "CHIRP COPY")
            .expect("import into new zone");
        assert!(sum.added_or_updated > 0);
        assert_eq!(ed.table.zones.len(), prev_zones + 1);
    }

    #[test]
    fn stress_test_4000_channels_filter_and_bulk_edit() {
        let mut ed = EditorState::default();
        let mut set = Set::default();
        set.zones.push(ZoneView::new(1, "2m"));
        set.zones.push(ZoneView::new(2, "70cm"));

        for n in 1..=MAX_CHANNELS {
            let rx = if n % 2 == 0 {
                14_400_000 + (n as u32) * 100
            } else {
                44_000_000 + (n as u32) * 100
            };
            let mut ch = ChanView::new(n, rx);
            ch.name = format!("CH-{n:04}");
            ch.zone = Some(if n % 2 == 0 { 0 } else { 1 });
            set.channels.push(ch);
        }
        ed.load_from_radio(set, None, None);

        let rows_all = ed.build_rows(&ChannelFilter::default());
        assert_eq!(rows_all.len(), 4000);

        let rows_2m = ed.build_rows(&ChannelFilter {
            band: BandFilter::Vhf2m,
            ..Default::default()
        });
        assert_eq!(rows_2m.len(), 2000);

        // Bulk edit 500 channels + undo
        let picked: BTreeSet<u16> = (1..=500).collect();
        let changed = ed.bulk_edit(&picked, |c| c.rx_only = true);
        assert_eq!(changed, 500);
        assert!(ed.table.channels[0].rx_only);
        assert!(ed.undo());
        assert!(!ed.table.channels[0].rx_only);
    }
}
