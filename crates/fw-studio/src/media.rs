//! Pure-Rust SSTV RGB565 codecs, PNG encoder, 16-bit PCM WAV encoder, and `fdumpz` raw DEFLATE decoder.

use std::io::Read;

use flate2::read::DeflateDecoder;
use image::imageops::FilterType;
use serde::{Deserialize, Serialize};

pub const SSTV_BASE: u32 = 0x15D000;
pub const SSTV_SLOT_SIZE: u32 = 0x29000;
pub const SSTV_SLOTS: usize = 4;
pub const SSTV_SECTOR: u32 = 4096;
pub const SSTV_SECTORS: u32 = SSTV_SLOT_SIZE / SSTV_SECTOR; // 41
pub const SSTV_PIXELS_AT: u32 = 0x1000;
pub const SSTV_W: usize = 320;
pub const SSTV_H: usize = 256;
pub const SSTV_ROW_BYTES: usize = SSTV_W * 2;
pub const SSTV_HEADER_LEN: usize = 64;
pub const SSTV_RECEIVING: u16 = 0xFFFF;
pub const SSTV_KIND_RECEIVED: u8 = 1;
pub const SSTV_KIND_SEND: u8 = 2;
pub const SSTV_PICTURES_FROM: &str = "0.9.6";

const FLASH_PAGE: u32 = 256;
const PROGRAM_MAX: u32 = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SstvHeader {
    pub kind: u8,
    pub vis: u8,
    pub flags: u8,
    pub width: u16,
    pub lines: u16,
    pub time: u32,
    pub freq: u32,
    pub name: String,
    pub seq: u32,
}

impl SstvHeader {
    pub fn is_complete(&self) -> bool {
        (self.flags & 1) == 0 && self.lines != SSTV_RECEIVING
    }

    pub fn rows(&self) -> usize {
        if self.lines == SSTV_RECEIVING {
            SSTV_H
        } else {
            (self.lines as usize).min(SSTV_H)
        }
    }

    pub fn mode_name(&self) -> String {
        match self.vis {
            0 => String::new(),
            8 => "Robot 36".into(),
            44 => "Martin M1".into(),
            60 => "Scottie S1".into(),
            95 => "PD120".into(),
            99 => "PD90".into(),
            v => format!("VIS {v}"),
        }
    }

    pub fn new_send(file_name: &str, unix_secs: u32) -> Self {
        Self {
            kind: SSTV_KIND_SEND,
            vis: 0,
            flags: 0xFE,
            width: SSTV_W as u16,
            lines: SSTV_H as u16,
            time: unix_secs,
            freq: 0,
            name: clean_sstv_name(file_name),
            seq: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SstvSlot {
    pub index: usize,
    pub header: Option<SstvHeader>,
    /// Little-endian RGB565 pixel bytes (`rows * 320 * 2`).
    pub rgb565: Option<Vec<u8>>,
    pub rows: usize,
}

#[derive(Clone, Debug)]
pub struct SstvWriteOp {
    pub what: &'static str,
    pub addr: u32,
    pub payload: Vec<u8>,
}

pub const fn sstv_slot_addr(slot: usize) -> u32 {
    SSTV_BASE + (slot as u32) * SSTV_SLOT_SIZE
}

pub const fn sstv_pixels_addr(slot: usize) -> u32 {
    sstv_slot_addr(slot) + SSTV_PIXELS_AT
}

pub fn clean_sstv_name(file_or_name: &str) -> String {
    let base = file_or_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(file_or_name);
    let stem = match base.rfind('.') {
        Some(idx) if idx > 0 => &base[..idx],
        _ => base,
    };
    stem.chars()
        .filter(|c| (' '..='~').contains(c))
        .take(16)
        .collect()
}

pub fn decode_sstv_header(b: &[u8]) -> Option<SstvHeader> {
    if b.len() < 40 || &b[0..4] != b"SSTV" || b[4] != 1 {
        return None;
    }
    let name_end = b[20..36].iter().position(|&c| c == 0).unwrap_or(16);
    let name = String::from_utf8_lossy(&b[20..20 + name_end]).into_owned();
    Some(SstvHeader {
        kind: b[5],
        vis: b[6],
        flags: b[7],
        width: u16::from_le_bytes([b[8], b[9]]),
        lines: u16::from_le_bytes([b[10], b[11]]),
        time: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
        freq: u32::from_le_bytes([b[16], b[17], b[18], b[19]]),
        name,
        seq: u32::from_le_bytes([b[36], b[37], b[38], b[39]]),
    })
}

pub fn encode_sstv_header(h: &SstvHeader) -> [u8; SSTV_HEADER_LEN] {
    let mut b = [0xFFu8; SSTV_HEADER_LEN];
    b[0..4].copy_from_slice(b"SSTV");
    b[4] = 1;
    b[5] = h.kind;
    b[6] = h.vis;
    b[7] = h.flags;
    b[8..10].copy_from_slice(&h.width.to_le_bytes());
    b[10..12].copy_from_slice(&h.lines.to_le_bytes());
    b[12..16].copy_from_slice(&h.time.to_le_bytes());
    b[16..20].copy_from_slice(&h.freq.to_le_bytes());
    b[20..36].fill(0);
    let clean = clean_sstv_name(&h.name);
    let nb = clean.as_bytes();
    b[20..20 + nb.len().min(16)].copy_from_slice(&nb[..nb.len().min(16)]);
    b[36..40].copy_from_slice(&h.seq.to_le_bytes());
    b
}

pub fn rgba_to_rgb565(rgba: &[u8]) -> Vec<u8> {
    let n = rgba.len() / 4;
    let mut out = Vec::with_capacity(n * 2);
    for px in rgba.chunks_exact(4) {
        let r = (px[0] >> 3) as u16;
        let g = (px[1] >> 2) as u16;
        let b = (px[2] >> 3) as u16;
        let v = (r << 11) | (g << 5) | b;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn rgb565_to_rgba(px: &[u8]) -> Vec<u8> {
    let n = px.len() / 2;
    let mut out = Vec::with_capacity(n * 4);
    for pair in px.chunks_exact(2) {
        let v = u16::from_le_bytes([pair[0], pair[1]]);
        let r = ((v >> 11) & 31) as u8;
        let g = ((v >> 5) & 63) as u8;
        let b = (v & 31) as u8;
        out.push((r << 3) | (r >> 2));
        out.push((g << 2) | (g >> 4));
        out.push((b << 3) | (b >> 2));
        out.push(255);
    }
    out
}

/// Decode a PNG or JPEG image, center-cover crop to 320 x 256, and convert to little-endian RGB565.
pub fn crop_image_to_sstv_rgb565(image_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(image_bytes)
        .map_err(|e| format!("Couldn't decode PNG/JPEG image: {e}"))?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("Image has zero dimensions.".into());
    }
    // Center-cover crop matching sstv.ts `coverRect`.
    let (sx, sy, sw, sh) = if (w as u64) * (SSTV_H as u64) > (h as u64) * (SSTV_W as u64) {
        let sw = ((h as u64) * (SSTV_W as u64) / (SSTV_H as u64)).max(1) as u32;
        ((w.saturating_sub(sw)) / 2, 0, sw.min(w), h)
    } else {
        let sh = ((w as u64) * (SSTV_H as u64) / (SSTV_W as u64)).max(1) as u32;
        (0, (h.saturating_sub(sh)) / 2, w, sh.min(h))
    };
    let cropped = img.crop_imm(sx, sy, sw, sh);
    let resized = cropped.resize_exact(SSTV_W as u32, SSTV_H as u32, FilterType::Triangle);
    Ok(rgba_to_rgb565(resized.to_rgba8().as_raw()))
}

fn program_ops(addr: u32, bytes: &[u8]) -> Vec<SstvWriteOp> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < bytes.len() {
        let a = addr + off as u32;
        let rem_prog = (PROGRAM_MAX - (a % PROGRAM_MAX)) as usize;
        let rem_page = (FLASH_PAGE - (a % FLASH_PAGE)) as usize;
        let n = rem_prog.min(rem_page).min(bytes.len() - off);
        let piece = &bytes[off..off + n];
        if piece.iter().any(|&x| x != 0xFF) {
            let mut payload = Vec::with_capacity(5 + piece.len());
            payload.push(1); // data::PROGRAM
            payload.extend_from_slice(&a.to_le_bytes());
            payload.extend_from_slice(piece);
            out.push(SstvWriteOp { what: "program", addr: a, payload });
        }
        off += n;
    }
    out
}

/// Build the `DATA_WRITE` plan for slot 0: erase 41 sectors, program pixels, verify CRC, then write header.
pub fn sstv_write_plan(
    slot: usize,
    rgb565: &[u8],
    header: &SstvHeader,
) -> Result<(Vec<SstvWriteOp>, Vec<SstvWriteOp>), String> {
    if slot != 0 {
        return Err(format!("Slot {slot} is not a send slot (only slot 0 holds outgoing pictures)."));
    }
    if rgb565.len() != SSTV_W * SSTV_H * 2 {
        return Err(format!(
            "SSTV picture must be {} bytes (got {}).",
            SSTV_W * SSTV_H * 2,
            rgb565.len()
        ));
    }
    let mut body = Vec::new();
    let base = sstv_slot_addr(slot);
    for s in 0..SSTV_SECTORS {
        let a = base + s * SSTV_SECTOR;
        let mut payload = Vec::with_capacity(5);
        payload.push(0); // data::ERASE
        payload.extend_from_slice(&a.to_le_bytes());
        body.push(SstvWriteOp { what: "erase", addr: a, payload });
    }
    body.extend(program_ops(sstv_pixels_addr(slot), rgb565));
    let head_ops = program_ops(base, &encode_sstv_header(header));
    Ok((body, head_ops))
}

/// Encode RGBA8 pixels (`w * h * 4`) as a standard PNG byte vector.
pub fn encode_rgba_png(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    if rgba.len() != (w as usize) * (h as usize) * 4 {
        return Err("RGBA buffer size does not match width * height * 4".into());
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Encode `0x00RRGGBB` `u32` pixels (`w * h`, as produced by `SimCore::compose`) as a PNG byte vector.
pub fn encode_rgb_u32_png(rgb: &[u32], w: u32, h: u32) -> Result<Vec<u8>, String> {
    if rgb.len() != (w as usize) * (h as usize) {
        return Err("RGB buffer size does not match width * height".into());
    }
    let mut raw = Vec::with_capacity(rgb.len() * 3);
    for &c in rgb {
        raw.push((c >> 16) as u8);
        raw.push((c >> 8) as u8);
        raw.push(c as u8);
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&raw).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Encode 16-bit mono signed PCM samples (e.g. 12 kHz radio receive audio) into a RIFF `.wav` file.
pub fn encode_wav_i16_mono(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = sample_rate.saturating_mul(2);
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // AudioFormat = 1 (PCM)
    out.extend_from_slice(&1u16.to_le_bytes()); // NumChannels = 1 (mono)
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // BlockAlign = 2
    out.extend_from_slice(&16u16.to_le_bytes()); // BitsPerSample = 16
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Inflate a raw RFC 1951 DEFLATE `fdumpz` chunk from `ferrite-reader`.
pub fn inflate_fdumpz_raw(compressed: &[u8]) -> Option<Vec<u8>> {
    let mut dec = DeflateDecoder::new(compressed);
    let mut out = Vec::new();
    dec.read_to_end(&mut out).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sstv_header_and_wav_and_png_roundtrip() {
        let h = SstvHeader::new_send("my_test_card.png", 1_796_200_000);
        let raw = encode_sstv_header(&h);
        let parsed = decode_sstv_header(&raw).expect("decode SSTV header");
        assert_eq!(parsed.name, "my_test_card");
        assert_eq!(parsed.width, 320);
        assert_eq!(parsed.lines, 256);
        assert!(parsed.is_complete());

        let rgba = vec![128u8; 16 * 12 * 4];
        let png_bytes = encode_rgba_png(&rgba, 16, 12).expect("encode png");
        let rgb565 = crop_image_to_sstv_rgb565(&png_bytes).expect("crop png to sstv");
        assert_eq!(rgb565.len(), SSTV_W * SSTV_H * 2);
        let (body, head) = sstv_write_plan(0, &rgb565, &h).expect("write plan");
        assert!(body.len() > 41);
        assert!(!head.is_empty());

        let wav = encode_wav_i16_mono(&[0, 1000, -1000, 32000], 12_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 8);
    }
}
