//! Firmware built into a release (as Ferrite Console bundles its `public/firmware/`): Ferrite's update file, the
//! First-Time Install reader and the Back-to-Stock restorer, so Update and Install need no separate download.
//!
//! A release build embeds them with `--features bundled-firmware` and `RUSTPLUG_FIRMWARE_DIR` naming the folder that
//! holds `ferrite-tx.ffw`, `ferrite-reader.btf` and `ferrite-restorer.btf` (`rustplug-fw build tx|reader|restorer`);
//! `RUSTPLUG_FIRMWARE_VERSION` names the Ferrite release they were built from. A development build has none.

/// One embedded image: its file name and bytes.
#[derive(Clone, Copy)]
pub struct Bundled {
    pub name: &'static str,
    pub bytes: &'static [u8],
}

#[cfg(feature = "bundled-firmware")]
macro_rules! fw {
    ($f:literal) => {
        Some(Bundled { name: $f, bytes: include_bytes!(concat!(env!("RUSTPLUG_FIRMWARE_DIR"), "/", $f)) })
    };
}

#[cfg(not(feature = "bundled-firmware"))]
macro_rules! fw {
    ($f:literal) => {
        None
    };
}

/// Ferrite's update file (transmit build): MCU image and SPI parts.
pub const FERRITE: Option<Bundled> = fw!("ferrite-tx.ffw");
/// First-Time Install's read-only whole-chip backup reader.
pub const READER: Option<Bundled> = fw!("ferrite-reader.btf");
/// Back to Stock without Ferrite running: the SPI flash restorer image.
pub const RESTORER: Option<Bundled> = fw!("ferrite-restorer.btf");

/// The Ferrite release the bundled images were built from ("0.9.10"), or "" when not said.
pub fn version() -> &'static str {
    option_env!("RUSTPLUG_FIRMWARE_VERSION").unwrap_or("").trim_start_matches('v')
}

/// "Ferrite 0.9.10" or "Ferrite", for buttons and notes.
pub fn label() -> String {
    match version() {
        "" => "Ferrite".into(),
        v => format!("Ferrite {v}"),
    }
}
