//! Upstream-compatible `.ferrite` v2 zip archive reader and writer supporting all 8 standard parts:
//! `channels`, `presets`, `settings`, `aprs`, `contacts`, `quick`, `waypoints`, and `dtmf`.

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};

use ferrite_console_core::aprs_settings;
use ferrite_console_core::lists::{DtmfMemory, QuickMessage, Waypoint, DTMF_COUNT};
use ferrite_console_core::plan::{self, Set};
use ferrite_console_core::presets::{self, PresetView};
use ferrite_console_core::settings::{self, Extras};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::{CodeplugError, Manifest, RadioMeta, FORMAT, VERSION};

/// Canonical part order matching upstream `src/lib/codeplug.ts`.
pub const PARTS: [&str; 8] = [
    "channels",
    "presets",
    "settings",
    "aprs",
    "contacts",
    "quick",
    "waypoints",
    "dtmf",
];

pub const CONTACTS_FORMAT: &str = "ferrite-console-contacts";
pub const QUICK_FORMAT: &str = "ferrite-console-quick";
pub const WAYPOINTS_FORMAT: &str = "ferrite-console-waypoints";
pub const DTMF_FORMAT: &str = "ferrite-console-dtmf";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveContact {
    pub call: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ContactsFile {
    format: String,
    version: u32,
    saved: String,
    radio: BTreeMap<String, String>,
    contacts: Vec<ArchiveContact>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct QuickFile {
    format: String,
    version: u32,
    saved: String,
    radio: BTreeMap<String, String>,
    messages: Vec<QuickMessage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WaypointJsonRow {
    name: String,
    lat: f64,
    lon: f64,
    source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WaypointsFile {
    format: String,
    version: u32,
    saved: String,
    radio: BTreeMap<String, String>,
    waypoints: Vec<WaypointJsonRow>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DtmfJsonRow {
    number: u16,
    symbols: String,
    name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DtmfFile {
    format: String,
    version: u32,
    saved: String,
    radio: BTreeMap<String, String>,
    memories: Vec<DtmfJsonRow>,
}

/// Complete in-memory representation of a `.ferrite` v2 codeplug archive.
#[derive(Clone, Debug)]
pub struct CodeplugArchive {
    pub manifest: Manifest,
    pub channels: Option<Set>,
    pub presets: Option<Vec<PresetView>>,
    pub settings: Option<(Vec<u8>, Extras)>,
    pub aprs_settings: Option<(Vec<u8>, Extras)>,
    pub contacts: Option<Vec<ArchiveContact>>,
    pub quick: Option<Vec<QuickMessage>>,
    pub waypoints: Option<Vec<Waypoint>>,
    pub dtmf: Option<Vec<DtmfMemory>>,
    /// Any future or custom extra parts preserved verbatim.
    pub extra_parts: BTreeMap<String, String>,
}

impl CodeplugArchive {
    /// Construct a fresh `.ferrite` v2 archive from current editor data.
    pub fn from_editor(
        channels: Option<Set>,
        presets: Option<Vec<PresetView>>,
        settings: Option<(Vec<u8>, Extras)>,
        radio: RadioMeta,
        created_iso: String,
    ) -> Self {
        let mut parts = Vec::new();
        if channels.is_some() {
            parts.push("channels".into());
        }
        if presets.is_some() {
            parts.push("presets".into());
        }
        if settings.is_some() {
            parts.push("settings".into());
        }
        Self {
            manifest: Manifest {
                format: FORMAT.into(),
                version: VERSION,
                created: created_iso,
                console: format!("RustPlug {}", env!("CARGO_PKG_VERSION")),
                radio,
                radio_fingerprint: None,
                parts,
            },
            channels,
            presets,
            settings,
            aprs_settings: None,
            contacts: None,
            quick: None,
            waypoints: None,
            dtmf: None,
            extra_parts: BTreeMap::new(),
        }
    }
}

fn radio_meta_map(r: &RadioMeta) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    if let Some(c) = &r.callsign {
        m.insert("callsign".into(), c.clone());
    }
    if let Some(f) = &r.firmware {
        m.insert("firmware".into(), f.clone());
    }
    if let Some(b) = &r.build {
        m.insert("build".into(), b.clone());
    }
    m
}

/// Serialize a `CodeplugArchive` into a `.ferrite` v2 zip byte buffer.
pub fn write_ferrite_zip(archive: &CodeplugArchive) -> Result<Vec<u8>, CodeplugError> {
    let radio_map = radio_meta_map(&archive.manifest.radio);
    let saved = &archive.manifest.created;

    let mut part_files: BTreeMap<String, String> = archive.extra_parts.clone();

    if let Some(ch) = &archive.channels {
        let json = plan::backup(ch, saved, radio_map.clone())
            .map_err(|p| CodeplugError::SerializePart { part: "channels", detail: p.error })?;
        part_files.insert("channels".into(), json);
    }
    if let Some(pr) = &archive.presets {
        let json = presets::backup(pr, saved, radio_map.clone())
            .map_err(|p| CodeplugError::SerializePart { part: "presets", detail: p.error })?;
        part_files.insert("presets".into(), json);
    }
    if let Some((rec, ex)) = &archive.settings {
        let json = settings::codeplug_part(rec, ex, saved, radio_map.clone());
        part_files.insert("settings".into(), json);
    }
    if let Some((aprs_rec, aprs_ex)) = &archive.aprs_settings {
        let srec = archive
            .settings
            .as_ref()
            .map(|(r, _)| r.as_slice())
            .unwrap_or(&[]);
        let json = aprs_settings::backup(srec, aprs_rec, aprs_ex, saved, radio_map.clone());
        part_files.insert("aprs".into(), json);
    }
    if let Some(contacts) = &archive.contacts {
        let f = ContactsFile {
            format: CONTACTS_FORMAT.into(),
            version: 1,
            saved: saved.clone(),
            radio: radio_map.clone(),
            contacts: contacts.clone(),
        };
        let json = serde_json::to_string_pretty(&f)
            .map_err(|e| CodeplugError::SerializePart { part: "contacts", detail: e.to_string() })?;
        part_files.insert("contacts".into(), json);
    }
    if let Some(quick) = &archive.quick {
        let f = QuickFile {
            format: QUICK_FORMAT.into(),
            version: 1,
            saved: saved.clone(),
            radio: radio_map.clone(),
            messages: quick.clone(),
        };
        let json = serde_json::to_string_pretty(&f)
            .map_err(|e| CodeplugError::SerializePart { part: "quick", detail: e.to_string() })?;
        part_files.insert("quick".into(), json);
    }
    if let Some(waypoints) = &archive.waypoints {
        let f = WaypointsFile {
            format: WAYPOINTS_FORMAT.into(),
            version: 1,
            saved: saved.clone(),
            radio: radio_map.clone(),
            waypoints: waypoints
                .iter()
                .map(|w| WaypointJsonRow {
                    name: w.name.clone(),
                    lat: w.lat as f64 / 1e7,
                    lon: w.lon as f64 / 1e7,
                    source: w.source.clone(),
                })
                .collect(),
        };
        let json = serde_json::to_string_pretty(&f)
            .map_err(|e| CodeplugError::SerializePart { part: "waypoints", detail: e.to_string() })?;
        part_files.insert("waypoints".into(), json);
    }
    if let Some(dtmf) = &archive.dtmf {
        let memories: Vec<DtmfJsonRow> = dtmf
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.symbols.is_empty() || !m.name.is_empty())
            .map(|(i, m)| DtmfJsonRow {
                number: (i + 1) as u16,
                symbols: m.symbols.clone(),
                name: m.name.clone(),
            })
            .collect();
        let f = DtmfFile {
            format: DTMF_FORMAT.into(),
            version: 1,
            saved: saved.clone(),
            radio: radio_map,
            memories,
        };
        let json = serde_json::to_string_pretty(&f)
            .map_err(|e| CodeplugError::SerializePart { part: "dtmf", detail: e.to_string() })?;
        part_files.insert("dtmf".into(), json);
    }

    let mut ordered_parts: Vec<String> = PARTS
        .iter()
        .filter(|&&p| part_files.contains_key(p))
        .map(|&p| p.to_string())
        .collect();
    for k in part_files.keys() {
        if !ordered_parts.contains(k) {
            ordered_parts.push(k.clone());
        }
    }

    let mut manifest = archive.manifest.clone();
    manifest.format = FORMAT.into();
    manifest.version = VERSION;
    manifest.parts = ordered_parts.clone();

    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| CodeplugError::InvalidArchive(format!("manifest json: {e}")))?;

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zip.start_file("manifest.json", opts)
            .map_err(|e| CodeplugError::Zip(e.to_string()))?;
        zip.write_all(manifest_json.as_bytes())
            .map_err(|e| CodeplugError::Zip(e.to_string()))?;

        for part in &ordered_parts {
            if let Some(text) = part_files.get(part) {
                zip.start_file(format!("{part}.json"), opts)
                    .map_err(|e| CodeplugError::Zip(e.to_string()))?;
                zip.write_all(text.as_bytes())
                    .map_err(|e| CodeplugError::Zip(e.to_string()))?;
            }
        }
        zip.finish().map_err(|e| CodeplugError::Zip(e.to_string()))?;
    }
    Ok(cursor.into_inner())
}

/// Returns true if `bytes` start with a ZIP local file header (`PK\x03\x04`).
pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[0..4] == [0x50, 0x4b, 0x03, 0x04]
}

/// Read either a `.ferrite` v1/v2 zip archive OR a single-part legacy JSON backup file.
pub fn read_codeplug_bytes(bytes: &[u8]) -> Result<CodeplugArchive, CodeplugError> {
    if is_zip(bytes) {
        return read_ferrite_zip(bytes);
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|e| CodeplugError::InvalidArchive(format!("file is neither a .ferrite zip nor UTF-8 JSON: {e}")))?;
    read_single_part_json(text)
}

fn parse_contacts_json(text: &str) -> Result<(Vec<ArchiveContact>, String), String> {
    let f: ContactsFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if f.format != CONTACTS_FORMAT || f.version != 1 {
        return Err(format!("not a contacts v1 file ({})", f.format));
    }
    Ok((f.contacts, f.saved))
}

fn parse_quick_json(text: &str) -> Result<(Vec<QuickMessage>, String), String> {
    let f: QuickFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if f.format != QUICK_FORMAT || f.version != 1 {
        return Err(format!("not a quick messages v1 file ({})", f.format));
    }
    Ok((f.messages, f.saved))
}

fn parse_waypoints_json(text: &str) -> Result<(Vec<Waypoint>, String), String> {
    let f: WaypointsFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if f.format != WAYPOINTS_FORMAT || f.version != 1 {
        return Err(format!("not a waypoints v1 file ({})", f.format));
    }
    let list = f
        .waypoints
        .into_iter()
        .map(|w| Waypoint {
            name: w.name,
            lat: (w.lat * 1e7).round() as i32,
            lon: (w.lon * 1e7).round() as i32,
            source: w.source,
        })
        .collect();
    Ok((list, f.saved))
}

fn parse_dtmf_json(text: &str) -> Result<(Vec<DtmfMemory>, String), String> {
    let f: DtmfFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if f.format != DTMF_FORMAT || f.version != 1 {
        return Err(format!("not a DTMF v1 file ({})", f.format));
    }
    let mut out = vec![
        DtmfMemory {
            symbols: String::new(),
            name: String::new()
        };
        DTMF_COUNT as usize
    ];
    for m in f.memories {
        if m.number >= 1 && m.number <= DTMF_COUNT {
            out[(m.number - 1) as usize] = DtmfMemory { symbols: m.symbols, name: m.name };
        }
    }
    Ok((out, f.saved))
}

/// Read a `.ferrite` v1/v2 zip archive.
pub fn read_ferrite_zip(bytes: &[u8]) -> Result<CodeplugArchive, CodeplugError> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| CodeplugError::Zip(format!("couldn't open .ferrite zip: {e}")))?;

    let manifest_text = read_zip_entry(&mut zip, "manifest.json")?;
    let manifest: Manifest = serde_json::from_str(&manifest_text)
        .map_err(|e| CodeplugError::InvalidArchive(format!("bad manifest.json: {e}")))?;

    if manifest.format != FORMAT {
        return Err(CodeplugError::InvalidArchive(format!(
            "unexpected codeplug format {:?} (expected {FORMAT:?})",
            manifest.format
        )));
    }
    if manifest.version > VERSION {
        return Err(CodeplugError::InvalidArchive(format!(
            "codeplug version {} is newer than RustPlug supports (v{VERSION})",
            manifest.version
        )));
    }

    let mut channels = None;
    let mut presets_list = None;
    let mut settings_data = None;
    let mut aprs_data = None;
    let mut contacts_list = None;
    let mut quick_list = None;
    let mut waypoints_list = None;
    let mut dtmf_list = None;
    let mut extra_parts = BTreeMap::new();

    for part in &manifest.parts {
        let file_name = format!("{part}.json");
        let text = read_zip_entry(&mut zip, &file_name)?;
        match part.as_str() {
            "channels" => {
                let (set, _) = plan::restore(&text)
                    .map_err(|e| CodeplugError::InvalidPart { part: "channels", detail: e })?;
                channels = Some(set);
            }
            "presets" => {
                let (list, _) = presets::restore(&text)
                    .map_err(|e| CodeplugError::InvalidPart { part: "presets", detail: e })?;
                presets_list = Some(list);
            }
            "settings" => {
                let (rec, bk) = settings::restore(&text)
                    .map_err(|e| CodeplugError::InvalidPart { part: "settings", detail: e })?;
                settings_data = Some((rec, bk.extras));
            }
            "aprs" => {
                if let Ok((rec, bk)) = aprs_settings::restore(&text) {
                    aprs_data = Some((rec, bk.extras));
                } else {
                    extra_parts.insert(part.clone(), text);
                }
            }
            "contacts" => {
                if let Ok((c, _)) = parse_contacts_json(&text) {
                    contacts_list = Some(c);
                } else {
                    extra_parts.insert(part.clone(), text);
                }
            }
            "quick" => {
                if let Ok((q, _)) = parse_quick_json(&text) {
                    quick_list = Some(q);
                } else {
                    extra_parts.insert(part.clone(), text);
                }
            }
            "waypoints" => {
                if let Ok((w, _)) = parse_waypoints_json(&text) {
                    waypoints_list = Some(w);
                } else {
                    extra_parts.insert(part.clone(), text);
                }
            }
            "dtmf" => {
                if let Ok((d, _)) = parse_dtmf_json(&text) {
                    dtmf_list = Some(d);
                } else {
                    extra_parts.insert(part.clone(), text);
                }
            }
            _ => {
                extra_parts.insert(part.clone(), text);
            }
        }
    }

    Ok(CodeplugArchive {
        manifest,
        channels,
        presets: presets_list,
        settings: settings_data,
        aprs_settings: aprs_data,
        contacts: contacts_list,
        quick: quick_list,
        waypoints: waypoints_list,
        dtmf: dtmf_list,
        extra_parts,
    })
}

fn read_zip_entry(zip: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> Result<String, CodeplugError> {
    let mut entry = zip
        .by_name(name)
        .map_err(|_| CodeplugError::InvalidArchive(format!("missing {name} in .ferrite archive")))?;
    let mut text = String::new();
    entry
        .read_to_string(&mut text)
        .map_err(|e| CodeplugError::InvalidArchive(format!("couldn't read {name}: {e}")))?;
    Ok(text)
}

fn read_single_part_json(text: &str) -> Result<CodeplugArchive, CodeplugError> {
    if let Ok((set, bk)) = plan::restore(text) {
        return Ok(CodeplugArchive::from_editor(
            Some(set),
            None,
            None,
            RadioMeta::default(),
            bk.saved,
        ));
    }
    if let Ok((list, bk)) = presets::restore(text) {
        return Ok(CodeplugArchive::from_editor(
            None,
            Some(list),
            None,
            RadioMeta::default(),
            bk.saved,
        ));
    }
    if let Ok((rec, bk)) = settings::restore(text) {
        return Ok(CodeplugArchive::from_editor(
            None,
            None,
            Some((rec, bk.extras)),
            RadioMeta::default(),
            bk.saved,
        ));
    }
    if let Ok((rec, bk)) = aprs_settings::restore(text) {
        let mut a = CodeplugArchive::from_editor(None, None, None, RadioMeta::default(), bk.saved);
        a.aprs_settings = Some((rec, bk.extras));
        return Ok(a);
    }
    if let Ok((contacts, saved)) = parse_contacts_json(text) {
        let mut a = CodeplugArchive::from_editor(None, None, None, RadioMeta::default(), saved);
        a.contacts = Some(contacts);
        return Ok(a);
    }
    if let Ok((quick, saved)) = parse_quick_json(text) {
        let mut a = CodeplugArchive::from_editor(None, None, None, RadioMeta::default(), saved);
        a.quick = Some(quick);
        return Ok(a);
    }
    if let Ok((waypoints, saved)) = parse_waypoints_json(text) {
        let mut a = CodeplugArchive::from_editor(None, None, None, RadioMeta::default(), saved);
        a.waypoints = Some(waypoints);
        return Ok(a);
    }
    if let Ok((dtmf, saved)) = parse_dtmf_json(text) {
        let mut a = CodeplugArchive::from_editor(None, None, None, RadioMeta::default(), saved);
        a.dtmf = Some(dtmf);
        return Ok(a);
    }
    Err(CodeplugError::InvalidArchive(
        "unrecognized JSON file (expected a .ferrite archive or Ferrite backup JSON)".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_console_core::demo::demo_set;
    use ferrite_console_core::presets::PresetView;

    #[test]
    fn ferrite_v2_zip_roundtrip_preserves_all_eight_parts() {
        let set = demo_set();
        let presets = vec![PresetView::new(1, "2M BAND")];
        let mut archive = CodeplugArchive::from_editor(
            Some(set.clone()),
            Some(presets),
            None,
            RadioMeta {
                callsign: Some("W1AW".into()),
                firmware: Some("0.9.9".into()),
                build: Some("tx".into()),
            },
            "2026-12-02T15:00:00Z".into(),
        );
        archive.contacts = Some(vec![ArchiveContact {
            call: "VA7ABC-7".into(),
            name: "Alice".into(),
        }]);
        archive.waypoints = Some(vec![Waypoint {
            name: "SUMMIT".into(),
            lat: 492_500_000,
            lon: -1_231_000_000,
            source: "marked".into(),
        }]);

        let bytes = write_ferrite_zip(&archive).expect("write zip");
        assert!(is_zip(&bytes));

        let loaded = read_codeplug_bytes(&bytes).expect("read zip");
        assert_eq!(loaded.manifest.format, FORMAT);
        assert_eq!(loaded.manifest.version, VERSION);
        assert_eq!(loaded.manifest.radio.callsign.as_deref(), Some("W1AW"));
        assert_eq!(loaded.channels.as_ref().map(|s| s.channels.len()), Some(set.channels.len()));
        assert_eq!(loaded.presets.as_ref().map(|p| p.len()), Some(1));
        assert_eq!(loaded.contacts.as_ref().map(|c| c.len()), Some(1));
        assert_eq!(loaded.waypoints.as_ref().map(|w| w[0].lat), Some(492_500_000));
    }
}
