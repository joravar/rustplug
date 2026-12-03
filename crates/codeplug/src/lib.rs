//! Pure-Rust `.ferrite` v2 codeplug container, semantic/slot diff & selective merge engine,
//! and modular Zone Packs.

pub mod archive;
pub mod catalog;
pub mod diff;
pub mod packs;

use ferrite_console_core::plan::Set;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use archive::{
    is_zip, read_codeplug_bytes, read_ferrite_zip, write_ferrite_zip, ArchiveContact,
    CodeplugArchive,
};
pub use catalog::{
    bundled_library_packs, bundled_near_sites, bundled_satellites, decode_columnar_tile,
    parse_repeater_csv, query_sites_near, DecodedSite, LibraryPack, BUNDLED_SATS_JSON,
};
pub use diff::{
    apply_selective_merge, compare_sets, ChannelDiffRow, CodeplugDiff, DiffKind, MatchMode,
    MergeDecision, MergeReport,
};
pub use packs::{extract_zone_pack, install_zone_pack, pack_from_json, pack_to_json, ZonePack};

pub const FORMAT: &str = "ferrite-codeplug";
pub const VERSION: u32 = 2;

#[derive(Debug, Error)]
pub enum CodeplugError {
    #[error("zip archive error: {0}")]
    Zip(String),
    #[error("invalid codeplug archive: {0}")]
    InvalidArchive(String),
    #[error("failed to serialize {part} part: {detail}")]
    SerializePart { part: &'static str, detail: String },
    #[error("failed to parse {part} part: {detail}")]
    InvalidPart { part: &'static str, detail: String },
    #[error("capacity limit: {0}")]
    Capacity(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callsign: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub firmware: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub created: String,
    pub console: String,
    pub radio: RadioMeta,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_fingerprint: Option<String>,
    pub parts: Vec<String>,
}

/// Quick slot-based channel diff summary between `base` and `edited`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffSummary {
    pub added: usize,
    pub removed: usize,
    pub modified: usize,
}

pub fn diff_summary(base: &Set, edited: &Set) -> DiffSummary {
    use std::collections::BTreeMap;

    let old: BTreeMap<u16, _> = base.channels.iter().map(|c| (c.number, c)).collect();
    let new: BTreeMap<u16, _> = edited.channels.iter().map(|c| (c.number, c)).collect();

    let mut summary = DiffSummary::default();
    for (&num, ch) in &new {
        match old.get(&num) {
            None => summary.added += 1,
            Some(prev) if prev != ch => summary.modified += 1,
            _ => {}
        }
    }
    for &num in old.keys() {
        if !new.contains_key(&num) {
            summary.removed += 1;
        }
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_console_core::demo::demo_set;

    #[test]
    fn diff_summary_tracks_add_modify_remove() {
        let base = demo_set();
        let mut edited = base.clone();
        if let Some(first) = edited.channels.first_mut() {
            first.name = "EDITED".into();
        }
        edited.channels.pop();

        let d = diff_summary(&base, &edited);
        assert_eq!(d.added, 0);
        assert_eq!(d.modified, 1);
        assert_eq!(d.removed, 1);
    }
}
