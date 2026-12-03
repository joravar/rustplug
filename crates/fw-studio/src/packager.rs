//! Pure-Rust RT-950 Pro firmware packager (`.btf` + SPI parts + `.ffw` + SSB patch) and ARM Cortex-M4F build runner.

use ferrite_console_core::ffw::{
    self, FileEntry, Ffw, Manifest as FfwManifest, BTF_MAX, FORMAT as FFW_FORMAT, MODEL as FFW_MODEL,
};
use ferrite_console_core::firmware::{
    self, Checked, APP_BASE, FERRITE_MARK, MODEL_OFF, MODEL_OFF_BOOT, MODEL_TAG,
};
use ferrite_console_core::install;
use ferrite_core::layout::{AIRLINES, LAYOUT_VERSION};
use ferrite_core::sha256::sha256;
use serde::{Deserialize, Serialize};

use crate::parts;

/// All RT-950 Pro ARM Cortex-M4F (`thumbv7em-none-eabihf`) firmware targets in `upstream/ferrite`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirmwareFlavour {
    /// Normal transmit-capable user firmware (`ferrite-tx.btf` + `ferrite-tx.ffw`).
    Tx,
    /// Receive-only user firmware (`ferrite.btf` + `ferrite.ffw`).
    RxOnly,
    /// Bench transmit firmware with Dry TX on at boot and `LINE_CMDS` (`ferrite-txbench`).
    TxBench,
    /// Bring-up firmware: RAM-only settings, key test on boot, cable log, bench commands (`ferrite-bringup`).
    Bringup,
    /// Read-only SPI flash backup reader image flashed transiently during First-Time Install (`ferrite-reader.btf`).
    Reader,
    /// Back-to-stock SPI flash restorer image when Ferrite is not running (`ferrite-restorer.btf`).
    Restorer,
}

impl FirmwareFlavour {
    pub const ALL: [Self; 6] = [
        Self::Tx,
        Self::RxOnly,
        Self::TxBench,
        Self::Bringup,
        Self::Reader,
        Self::Restorer,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Tx => "Transmit User Build (tx)",
            Self::RxOnly => "Receive-Only User Build (rx)",
            Self::TxBench => "Bench + Dry-TX Build (tx-bench)",
            Self::Bringup => "Hardware Bring-Up Build (bringup)",
            Self::Reader => "Install Backup Reader (ferrite-reader)",
            Self::Restorer => "Back-to-Stock Restorer (ferrite-restorer)",
        }
    }

    pub fn kind_slug(self) -> &'static str {
        match self {
            Self::Tx => "tx",
            Self::RxOnly => "rx",
            Self::TxBench => "txbench",
            Self::Bringup => "bringup",
            Self::Reader => "reader",
            Self::Restorer => "restorer",
        }
    }

    pub fn file_stem(self) -> &'static str {
        match self {
            Self::Tx => "ferrite-tx",
            Self::RxOnly => "ferrite",
            Self::TxBench => "ferrite-txbench",
            Self::Bringup => "ferrite-bringup",
            Self::Reader => "ferrite-reader",
            Self::Restorer => "ferrite-restorer",
        }
    }

    pub fn elf_name(self) -> &'static str {
        match self {
            Self::Reader => "ferrite-reader",
            Self::Restorer => "ferrite-restorer",
            _ => "ferrite",
        }
    }

    pub fn produces_ffw(self) -> bool {
        !matches!(self, Self::Reader | Self::Restorer)
    }

    pub fn cargo_args(self) -> Vec<&'static str> {
        match self {
            Self::RxOnly => vec![
                "build",
                "--release",
                "-p",
                "ferrite",
                "--target",
                "thumbv7em-none-eabihf",
                "-Zbuild-std=core",
                "-Zbuild-std-features=optimize_for_size",
            ],
            Self::Tx => vec![
                "build",
                "--release",
                "-p",
                "ferrite",
                "--target",
                "thumbv7em-none-eabihf",
                "-Zbuild-std=core",
                "-Zbuild-std-features=optimize_for_size",
                "--features",
                "tx",
            ],
            Self::TxBench => vec![
                "build",
                "--release",
                "-p",
                "ferrite",
                "--target",
                "thumbv7em-none-eabihf",
                "-Zbuild-std=core",
                "-Zbuild-std-features=optimize_for_size",
                "--features",
                "tx-bench",
            ],
            Self::Bringup => vec![
                "build",
                "--release",
                "-p",
                "ferrite",
                "--target",
                "thumbv7em-none-eabihf",
                "-Zbuild-std=core",
                "-Zbuild-std-features=optimize_for_size",
                "--features",
                "bringup",
            ],
            Self::Reader => vec![
                "build",
                "--release",
                "-p",
                "ferrite-reader",
                "--target",
                "thumbv7em-none-eabihf",
                "-Zbuild-std=core",
                "-Zbuild-std-features=optimize_for_size",
            ],
            Self::Restorer => vec![
                "build",
                "--release",
                "-p",
                "ferrite-restorer",
                "--target",
                "thumbv7em-none-eabihf",
                "-Zbuild-std=core",
                "-Zbuild-std-features=optimize_for_size",
            ],
        }
    }
}

/// One generated SPI flash part (`text.bin`, `logo.bin`, `vt100.bin`, `words.bin`, `airlines.bin`).
#[derive(Clone, Debug, Serialize)]
pub struct GeneratedPart {
    pub file: String,
    pub magic: String,
    pub addr: u32,
    pub max_len: u64,
    pub body_len: usize,
    pub sha256: String,
    #[serde(skip)]
    pub data: Vec<u8>,
}

/// Output of a firmware build or pack run.
#[derive(Clone, Debug)]
pub struct BuildArtifact {
    pub flavour: FirmwareFlavour,
    pub version: String,
    pub build_id: String,
    pub raw_bin: Vec<u8>,
    pub btf: Vec<u8>,
    pub btf_sha256: String,
    pub btf_check: Checked,
    pub parts: Vec<GeneratedPart>,
    pub ffw: Option<Vec<u8>>,
    pub ffw_sha256: Option<String>,
    pub log: String,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    sha256(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Pack a raw Cortex-M4F `.bin` image into a stock bootloader `.btf` file.
pub fn pack_btf(raw_bin: &[u8]) -> Vec<u8> {
    firmware::pack(raw_bin)
}

/// Inspect and validate a `.btf` firmware image.
pub fn inspect_btf(btf: &[u8]) -> Checked {
    firmware::check_file(btf)
}

/// Inspect and validate a `.ffw` update archive (`dev_unsigned` allows local unsigned builds).
pub fn inspect_ffw(ffw_bytes: &[u8], dev_unsigned: bool) -> Result<Ffw, Vec<String>> {
    ffw::read(ffw_bytes, dev_unsigned)
}

/// Generate all 5 SPI flash parts (`FTXT`, `FLGO`, `FVTP`, `FDIC`, and `FAIR` `airlines.bin`) in pure Rust!
pub fn generate_spi_parts(build_id: &str) -> Result<Vec<GeneratedPart>, String> {
    if build_id.is_empty() || build_id.len() > 16 {
        return Err(format!("build ID {build_id:?} must be 1..=16 ASCII bytes"));
    }
    let mut out = Vec::new();
    for (k, body) in parts::bodies() {
        let data = parts::file(&k, build_id, &body);
        if data.len() > k.slot.len() {
            return Err(format!(
                "{}: {} bytes exceeds SPI slot of {} bytes",
                k.file,
                data.len(),
                k.slot.len()
            ));
        }
        let sha = sha256_hex(&data);
        out.push(GeneratedPart {
            file: k.file.to_string(),
            magic: String::from_utf8_lossy(&k.magic).into_owned(),
            addr: k.slot.start,
            max_len: k.slot.len() as u64,
            body_len: body.len(),
            sha256: sha,
            data,
        });
    }

    // Airline lookup table (ACARS-6): build-independent FAIR header.
    let air = parts::airlines();
    let slot = AIRLINES;
    let sha = sha256_hex(&air);
    out.push(GeneratedPart {
        file: ferrite_core::airlines::FILE.to_string(),
        magic: "FAIR".into(),
        addr: slot.start,
        max_len: slot.len() as u64,
        body_len: air.len().saturating_sub(16),
        sha256: sha,
        data: air,
    });

    Ok(out)
}

/// Extract a commit build ID from a raw `.bin` firmware image, falling back to `ferrite_core::BUILD`.
pub fn extract_build_id(raw_bin: &[u8], commit_hint: Option<&str>) -> String {
    if let Some(h) = commit_hint.filter(|s| !s.trim().is_empty()) {
        let base = h.trim();
        let dirty = format!("{base}+");
        for cand in [dirty.as_str(), base] {
            if raw_bin.windows(cand.len()).any(|w| w == cand.as_bytes()) {
                return cand.to_string();
            }
        }
    }
    let core_bid = ferrite_core::BUILD;
    if !core_bid.is_empty() && raw_bin.windows(core_bid.len()).any(|w| w == core_bid.as_bytes()) {
        return core_bid.to_string();
    }
    if !core_bid.is_empty() {
        core_bid.chars().take(16).collect()
    } else {
        "rustplug0".into()
    }
}

/// Pack a checked `.btf` + pure-Rust SPI parts into a stored `.ffw` update archive (`ferrite-update-1`).
pub fn pack_ffw(
    btf: &[u8],
    build_id: &str,
    version: &str,
    kind: &str,
    minisig: Option<&str>,
) -> Result<Vec<u8>, String> {
    let chk = firmware::check_file(btf);
    if !chk.problems.is_empty() {
        return Err(format!("Refusing to pack invalid .btf: {}", chk.problems.join("; ")));
    }
    let spi_parts = generate_spi_parts(build_id)?;

    let mut files = vec![FileEntry {
        file: "firmware.btf".into(),
        target: "mcu".into(),
        size: btf.len() as u64,
        sha256: sha256_hex(btf),
        addr: None,
        max: BTF_MAX,
    }];
    for p in &spi_parts {
        files.push(FileEntry {
            file: format!("spi/{}", p.file),
            target: "spi".into(),
            size: p.data.len() as u64,
            sha256: p.sha256.clone(),
            addr: Some(p.addr),
            max: p.max_len,
        });
    }

    let manifest = FfwManifest {
        format: FFW_FORMAT.into(),
        build: build_id.into(),
        version: version.into(),
        model: FFW_MODEL.into(),
        kind: kind.into(),
        layout: LAYOUT_VERSION,
        files,
    };

    let mut manifest_bytes =
        serde_json::to_vec_pretty(&manifest).map_err(|e| format!("manifest json: {e}"))?;
    manifest_bytes.push(b'\n');

    let mut entries: Vec<(String, Vec<u8>)> = vec![("manifest.json".into(), manifest_bytes)];
    if let Some(sig) = minisig {
        entries.push(("manifest.minisig".into(), sig.as_bytes().to_vec()));
    }
    entries.push(("firmware.btf".into(), btf.to_vec()));
    for p in spi_parts {
        entries.push((format!("spi/{}", p.file), p.data));
    }

    let borrowed: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(name, data)| (name.as_str(), data.as_slice()))
        .collect();
    let zipped = ffw::zip(&borrowed);

    // Self-verify using ferrite-console-core's own installer check!
    ffw::read(&zipped, minisig.is_none()).map_err(|errs| errs.join("; "))?;
    Ok(zipped)
}

/// Extract Si4732 SSB patch from a stock `.BTF` (or raw patch) and bundle it into an existing `.ffw` (producing an unsigned local `.ffw`).
pub fn bundle_ssb_into_ffw(ffw_bytes: &[u8], stock_btf: &[u8]) -> Result<(Vec<u8>, String), String> {
    let parsed = ffw::read(ffw_bytes, true).map_err(|errs| errs.join("; "))?;
    let patch = install::ssb_extract(stock_btf, true)
        .or_else(|| install::ssb_extract(stock_btf, false))
        .ok_or_else(|| "No Si473x SSB patch records found in the chosen stock firmware file.".to_string())?;
    let info = install::ssb_describe(&patch);
    let img = firmware::unpack(&parsed.btf)?;
    let (bundled_img, at) = install::ssb_bundle(&img.0, &patch);
    let errs = firmware::check_image(&bundled_img, firmware::APP_MAX);
    if !errs.is_empty() {
        return Err(errs.join("; "));
    }
    let new_btf = firmware::pack(&bundled_img);
    let out_ffw = pack_ffw(
        &new_btf,
        &parsed.manifest.build,
        &parsed.manifest.version,
        &parsed.manifest.kind,
        None,
    )?;
    let note = format!(
        "Bundled {} SSB patch ({} records, {} B, SHA-256 {}…) at {:#010x}.",
        if info.known { "verified stock" } else { "custom" },
        info.records,
        info.len,
        &info.sha256[..12.min(info.sha256.len())],
        APP_BASE + at as u32
    );
    Ok((out_ffw, note))
}

/// Construct a valid, self-verified development `.ffw` containing real SPI parts (`FTXT`, `FLGO`, `FVTP`, `FDIC`, `FAIR`)
/// and a structurally valid Cortex-M4F test vector header (for testing `.ffw` inspection, dry-run checks, and simulator parts!).
/// Note: Only real ARM Cortex-M4F ELF builds should be flashed to physical hardware!
pub fn make_synthetic_dev_ffw(build_id: &str, version: &str, kind: &str) -> Result<Vec<u8>, String> {
    let mut img = vec![0xFFu8; 4096];
    img[0..4].copy_from_slice(&0x2001_8000u32.to_le_bytes());
    img[4..8].copy_from_slice(&(APP_BASE + 0x201).to_le_bytes());
    img[MODEL_OFF..MODEL_OFF + 12].copy_from_slice(MODEL_TAG);
    img[MODEL_OFF_BOOT..MODEL_OFF_BOOT + 12].copy_from_slice(MODEL_TAG);
    let ver_tag = format!("v{}", version.trim_start_matches('v'));
    let mut cursor = 0x900usize;
    img[cursor..cursor + FERRITE_MARK.len()].copy_from_slice(FERRITE_MARK);
    cursor += FERRITE_MARK.len() + 4;
    img[cursor..cursor + ver_tag.len()].copy_from_slice(ver_tag.as_bytes());
    cursor += ver_tag.len() + 4;
    img[cursor..cursor + build_id.len()].copy_from_slice(build_id.as_bytes());
    let btf = pack_btf(&img);
    pack_ffw(&btf, build_id, version.trim_start_matches('v'), kind, None)
}

/// Compile a real ARM Cortex-M4F (`thumbv7em-none-eabihf`) firmware target from `upstream/ferrite` on native host,
/// convert ELF -> `.bin` (pure-Rust ELF PT_LOAD extractor, no external `llvm-objcopy` required!), pack `.btf`,
/// and generate + verify `.ffw`!
#[cfg(not(target_arch = "wasm32"))]
pub fn build_arm_firmware(
    flavour: FirmwareFlavour,
    ferrite_workspace: &std::path::Path,
) -> Result<BuildArtifact, String> {
    use std::process::Command;

    if !ferrite_workspace.join("Cargo.toml").exists() {
        return Err(format!(
            "Upstream firmware workspace not found at {}",
            ferrite_workspace.display()
        ));
    }

    let mut cmd = Command::new("cargo");
    cmd.current_dir(ferrite_workspace)
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("RUSTC")
        .env_remove("RUSTDOC")
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR");
    for arg in flavour.cargo_args() {
        cmd.arg(arg);
    }

    let out = cmd
        .output()
        .map_err(|e| format!("Failed to invoke cargo for ARM firmware build: {e}"))?;
    let mut log = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.stderr.is_empty() {
        log.push_str(&String::from_utf8_lossy(&out.stderr));
    }
    if !out.status.success() {
        return Err(format!(
            "ARM Cortex-M4F build ({}) exited with {}:\n{log}\n\nTip: ensure nightly Rust with `rust-src` and target `thumbv7em-none-eabihf` are installed (in WSL: `cd upstream/ferrite && tools/setup.sh`).",
            flavour.label(),
            out.status
        ));
    }

    let elf_path = ferrite_workspace
        .join("target")
        .join("thumbv7em-none-eabihf")
        .join("release")
        .join(flavour.elf_name());
    let elf_bytes = std::fs::read(&elf_path)
        .map_err(|e| format!("Built ELF not found at {}: {e}", elf_path.display()))?;

    let raw_bin = elf32_to_flat_bin(&elf_bytes)?;
    let btf = pack_btf(&raw_bin);
    let btf_sha256 = sha256_hex(&btf);
    let btf_check = if flavour.produces_ffw() {
        inspect_btf(&btf)
    } else {
        let errs = firmware::check_image(&raw_bin, firmware::BOOT_MAX);
        Checked {
            file_len: btf.len(),
            blocks: btf.len().div_ceil(firmware::BLOCK),
            image_len: raw_bin.len(),
            ferrite: false,
            version: firmware::version(&raw_bin),
            crc32: format!("{:08X}", firmware::crc32(&raw_bin)),
            describe: firmware::describe(&raw_bin),
            problems: errs,
        }
    };
    if !btf_check.problems.is_empty() {
        return Err(format!(
            "Built image failed bootloader safety checks: {}",
            btf_check.problems.join("; ")
        ));
    }

    let version = btf_check
        .version
        .clone()
        .map(|v| v.trim_start_matches('v').to_string())
        .unwrap_or_else(|| ferrite_core::VERSION.trim_start_matches('v').to_string());
    let git_hint = Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .current_dir(ferrite_workspace)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let build_id = extract_build_id(&raw_bin, git_hint.as_deref());

    let (parts, ffw, ffw_sha256) = if flavour.produces_ffw() {
        let p = generate_spi_parts(&build_id)?;
        let ffw_bytes = pack_ffw(&btf, &build_id, &version, flavour.kind_slug(), None)?;
        let sha = sha256_hex(&ffw_bytes);
        (p, Some(ffw_bytes), Some(sha))
    } else {
        (Vec::new(), None, None)
    };

    Ok(BuildArtifact {
        flavour,
        version,
        build_id,
        raw_bin,
        btf,
        btf_sha256,
        btf_check,
        parts,
        ffw,
        ffw_sha256,
        log,
    })
}

/// Pure-Rust 32-bit little-endian ARM ELF (`SHF_ALLOC` progbits sections mapped via `PT_LOAD` LMA)
/// to flat binary converter — byte-for-byte identical to `llvm-objcopy -O binary` with zero external tools!
pub fn elf32_to_flat_bin(elf: &[u8]) -> Result<Vec<u8>, String> {
    if elf.len() < 52 || &elf[0..4] != b"\x7FELF" {
        return Err("Not a valid ELF binary".into());
    }
    if elf[4] != 1 || elf[5] != 1 {
        return Err("Expected 32-bit little-endian ARM ELF".into());
    }
    let u16_at = |o: usize| u16::from_le_bytes([elf[o], elf[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes([elf[o], elf[o + 1], elf[o + 2], elf[o + 3]]);

    let phoff = u32_at(28) as usize;
    let shoff = u32_at(32) as usize;
    let phentsize = u16_at(42) as usize;
    let phnum = u16_at(44) as usize;
    let shentsize = u16_at(46) as usize;
    let shnum = u16_at(48) as usize;

    if phnum > 0 && (phentsize < 32 || phoff.saturating_add(phentsize * phnum) > elf.len()) {
        return Err("Corrupt ELF program header table".into());
    }
    if shnum == 0 || shentsize < 40 || shoff.saturating_add(shentsize * shnum) > elf.len() {
        return Err("Corrupt or missing ELF section header table".into());
    }

    const PT_LOAD: u32 = 1;
    const SHT_NULL: u32 = 0;
    const SHT_NOBITS: u32 = 8;
    const SHF_ALLOC: u32 = 0x2;

    #[derive(Clone, Copy)]
    struct LoadPhdr {
        offset: u32,
        vaddr: u32,
        paddr: u32,
        filesz: u32,
        memsz: u32,
    }

    let mut phdrs = Vec::new();
    for i in 0..phnum {
        let p = phoff + i * phentsize;
        if u32_at(p) == PT_LOAD {
            phdrs.push(LoadPhdr {
                offset: u32_at(p + 4),
                vaddr: u32_at(p + 8),
                paddr: u32_at(p + 12),
                filesz: u32_at(p + 16),
                memsz: u32_at(p + 20),
            });
        }
    }

    // Match `llvm-objcopy -O binary`: include non-empty `SHF_ALLOC` sections with file contents (`sh_type != SHT_NOBITS`),
    // placed at their LMA (`p_paddr + (sh_addr - p_vaddr)` from the enclosing `PT_LOAD` segment).
    let mut secs: Vec<(u32, &[u8])> = Vec::new();
    for i in 0..shnum {
        let s = shoff + i * shentsize;
        let sh_type = u32_at(s + 4);
        let sh_flags = u32_at(s + 8);
        let sh_addr = u32_at(s + 12);
        let sh_offset = u32_at(s + 16);
        let sh_size = u32_at(s + 20);
        if sh_type == SHT_NULL || sh_type == SHT_NOBITS || (sh_flags & SHF_ALLOC) == 0 || sh_size == 0 {
            continue;
        }
        let data = elf
            .get(sh_offset as usize..(sh_offset as usize).saturating_add(sh_size as usize))
            .ok_or_else(|| "ELF section truncated".to_string())?;

        let lma = phdrs
            .iter()
            .find(|ph| {
                sh_offset >= ph.offset
                    && sh_offset.saturating_add(sh_size) <= ph.offset.saturating_add(ph.filesz)
                    && sh_addr >= ph.vaddr
                    && sh_addr.saturating_add(sh_size) <= ph.vaddr.saturating_add(ph.memsz)
            })
            .map(|ph| ph.paddr.wrapping_add(sh_addr.wrapping_sub(ph.vaddr)))
            .unwrap_or(sh_addr);

        secs.push((lma, data));
    }

    if secs.is_empty() {
        return Err("ELF contains no loadable SHF_ALLOC sections".into());
    }
    secs.sort_by_key(|s| s.0);
    let min_addr = secs[0].0;
    let max_end = secs
        .iter()
        .map(|(addr, d)| *addr as usize + d.len())
        .max()
        .unwrap_or(min_addr as usize);
    let total_len = max_end.saturating_sub(min_addr as usize);
    if total_len > 2 * 1024 * 1024 {
        return Err(format!("Flat binary span too large ({total_len} bytes)"));
    }
    let mut out = vec![0x00u8; total_len];
    for (addr, d) in secs {
        let off = (addr - min_addr) as usize;
        out[off..off + d.len()].copy_from_slice(d);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spi_parts_and_ffw_pack_and_verify() {
        let parts = generate_spi_parts("rp01test").expect("generate SPI parts");
        assert_eq!(parts.len(), 5);
        assert!(parts.iter().any(|p| p.magic == "FTXT"));
        assert!(parts.iter().any(|p| p.magic == "FLGO"));
        assert!(parts.iter().any(|p| p.magic == "FVTP"));
        assert!(parts.iter().any(|p| p.magic == "FDIC"));
        assert!(parts.iter().any(|p| p.magic == "FAIR"));

        let ffw_bytes =
            make_synthetic_dev_ffw("rp01test", "0.9.9", "tx").expect("pack synthetic dev ffw");
        let checked = inspect_ffw(&ffw_bytes, true).expect("verify ffw with dev_unsigned=true");
        assert_eq!(checked.manifest.build, "rp01test");
        assert_eq!(checked.manifest.version, "0.9.9");
        assert_eq!(checked.manifest.kind, "tx");
        assert_eq!(checked.parts.len(), 5);
        assert!(inspect_ffw(&ffw_bytes, false).is_err(), "unsigned refused when dev_unsigned=false");
    }
}
