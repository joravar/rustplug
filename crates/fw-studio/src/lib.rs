//! # rustplug-fw-studio
//!
//! Pure-Rust RT-950 Pro firmware studio:
//! - Pixel-exact RT-950 Pro firmware simulator (`simcore::SimCore`, `face::Face`, `parts`)
//! - Pure-Rust `.btf` & `.ffw` firmware packager, SPI parts generator (`FTXT`, `FLGO`, `FVTP`,
//!   `FDIC`, `FAIR` `airlines.bin`), Si4732 SSB patch extractor/bundler, and ARM Cortex-M4F
//!   (`thumbv7em-none-eabihf`) build pipeline (`packager`)
//! - SSTV 320x256 RGB565 image processing, PNG encoder, 12 kHz PCM WAV encoder, and `fdumpz`
//!   raw-DEFLATE decoder (`media`)

#[allow(clippy::all, dead_code, unused_imports)]
#[path = "../../../upstream/ferrite/sim/src/face.rs"]
pub mod face;

#[allow(clippy::all, dead_code, unused_imports)]
#[path = "../../../upstream/ferrite/sim/src/fake.rs"]
pub mod fake;

#[allow(clippy::all, dead_code, unused_imports)]
#[path = "../../../upstream/ferrite/sim/src/fakegps.rs"]
pub mod fakegps;

#[allow(clippy::all, dead_code, unused_imports)]
#[path = "../../../upstream/ferrite/sim/src/parts.rs"]
pub mod parts;

#[allow(clippy::all, dead_code, unused_imports)]
#[path = "../../../upstream/ferrite/sim/src/simcore.rs"]
pub mod simcore;

pub mod media;
pub mod packager;

/// Thread-safe mutex wrapper around `SimCore`.
///
/// `SimCore` owns its `Box<Store>` exclusively (`App`'s internal `SatData` pointer points into
/// that owned `Box<Store>` and never escapes), and `std::sync::Mutex` serializes every access.
pub struct SharedSim(std::sync::Mutex<simcore::SimCore>);

// SAFETY: `SimCore` contains no thread-local pointers and its internal `SatData` trait reference
// points exclusively into its own heap-pinned `Box<Store>`; `Mutex` guarantees exclusive access.
unsafe impl Send for SharedSim {}
unsafe impl Sync for SharedSim {}

impl SharedSim {
    pub fn new(core: simcore::SimCore) -> Self {
        Self(std::sync::Mutex::new(core))
    }

    pub fn lock(&self) -> std::sync::LockResult<std::sync::MutexGuard<'_, simcore::SimCore>> {
        self.0.lock()
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn save_rgb(px: &[u32], w: usize, h: usize, path: &std::path::Path) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(png_bytes) = media::encode_rgb_u32_png(px, w as u32, h as u32) {
        let _ = std::fs::write(path, png_bytes);
    }
}

pub use media::{
    crop_image_to_sstv_rgb565, decode_sstv_header, encode_rgba_png, encode_rgb_u32_png,
    encode_sstv_header, encode_wav_i16_mono, inflate_fdumpz_raw, rgb565_to_rgba, sstv_write_plan,
    SstvHeader, SstvSlot, SstvWriteOp, SSTV_BASE, SSTV_H, SSTV_HEADER_LEN, SSTV_PIXELS_AT,
    SSTV_RECEIVING, SSTV_SLOTS, SSTV_SLOT_SIZE, SSTV_W,
};
pub use packager::{
    bundle_ssb_into_ffw, extract_build_id, generate_spi_parts, inspect_btf, inspect_ffw,
    make_synthetic_dev_ffw, pack_btf, pack_ffw, BuildArtifact, FirmwareFlavour, GeneratedPart,
};
