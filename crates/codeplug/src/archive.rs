//! Upstream-compatible `.ferrite` v2 zip archive reader and writer.
//!
//! Uses `ferrite-console-core`'s own `plan::{backup, restore}`, `presets::{backup, restore}`,
//! and `settings::{codeplug_part, restore}` so archives round-trip seamlessly with upstream
//! Ferrite Console while preserving any additional parts (`aprs`, `contacts`, `quick`, `waypoints`, `dtmf`).

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};

use ferrite_console_core::plan::{self, Set};
use ferrite_console_core::presets::{self, PresetView};
use ferrite_console_core::settings::{self, Extras};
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

/// In-memory representation of a `.ferrite` v2 codeplug archive.
#[derive(Clone, Debug)]
pub struct CodeplugArchive {
    pub manifest: Manifest,
    pub channels: Option<Set>,
    pub presets: Option<Vec<PresetView>>,
    pub settings: Option<(Vec<u8>, Extras)>,
    /// Any other parts carried in the archive (`aprs`, `contacts`, `quick`, `waypoints`, `dtmf`),
    /// stored as raw JSON text so round-trips never lose them.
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
        let json = settings::codeplug_part(rec, ex, saved, radio_map);
        part_files.insert("settings".into(), json);
    }

    // Build ordered parts list following upstream PARTS order, then any unknown extra parts.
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
    fn ferrite_v2_zip_roundtrip_preserves_all_parts() {
        let set = demo_set();
        let presets = vec![PresetView::new(1, "2M BAND")];
        let mut archive = CodeplugArchive::from_editor(
            Some(set.clone()),
            Some(presets.clone()),
            None,
            RadioMeta {
                callsign: Some("W1AW".into()),
                firmware: Some("0.9.9".into()),
                build: Some("tx".into()),
            },
            "2026-12-02T15:00:00Z".into(),
        );
        archive
            .extra_parts
            .insert("contacts".into(), r#"{"format":"ferrite-console-contacts","version":1}"#.into());

        let bytes = write_ferrite_zip(&archive).expect("write zip");
        assert!(is_zip(&bytes));

        let loaded = read_codeplug_bytes(&bytes).expect("read zip");
        assert_eq!(loaded.manifest.format, FORMAT);
        assert_eq!(loaded.manifest.version, VERSION);
        assert_eq!(loaded.manifest.radio.callsign.as_deref(), Some("W1AW"));
        assert_eq!(loaded.channels.as_ref().map(|s| s.channels.len()), Some(set.channels.len()));
        assert_eq!(loaded.presets.as_ref().map(|p| p.len()), Some(1));
        assert!(loaded.extra_parts.contains_key("contacts"));
    }
}
