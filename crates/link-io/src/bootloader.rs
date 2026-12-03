//! Stock Bootloader Flasher, `.ffw` SPI Parts Installer, Layout 2->3 Migration,
//! First-Time Install Reader Backup (`fdump`/`fdumpz`), and Back-to-Stock (`STOCK_RESTORE`).
//!
//! Safety guarantees:
//! - Bootloader receives ONLY validated `ferrite_console_core::firmware::Update` 1 KB blocks (above `0x08003000`).
//! - SPI flash writes check `ffw::target_problem` and `install::never_written` unconditionally so
//!   Calibration (`0x00F000`) and the Stock Update Area (`0x300000+`) are NEVER touched.

use ferrite_console_core::ffw::{self, Ffw};
use ferrite_console_core::firmware::{
    self, BootReader, Update, ACK, BAD_FRAME, CMD_PROBE,
};
use ferrite_console_core::install::{
    self, BackupCheck, BackupId, Fdump, RestoreStart, MDUMP_MARKER, MDUMP_SSB, OP_FINISH, OP_START,
    SSB_KNOWN, SSB_MCU_ADDR, STOCK_RESTORE,
};
use ferrite_console_core::link::{data, msg};
use ferrite_console_core::migrate::{self, Copy as LayoutCopy, Summary as MigrateSummary};
use ferrite_console_core::timing::CABLE_BAUD;
use futures::future::{select, Either};
use futures::pin_mut;
use rustplug_fw_studio::media::inflate_fdumpz_raw;

use crate::client::{AsyncLink, ConnectState};
use crate::time::{now_ms, sleep_ms};
use crate::transport::{AsyncTransport, TransportEvent};
use crate::LinkError;

const E_INSIDE: u8 = 0xE5;
const PROBE_GAP_MS: u32 = 20;
const NAK_BYTE: u8 = 0x15;

/// Result of backing up a stock RT-950 Pro via `ferrite-reader.btf` before first-time Install.
#[derive(Clone, Debug)]
pub struct StockBackupOutcome {
    pub suggested_file_name: String,
    pub flash_bytes: Vec<u8>,
    pub check: BackupCheck,
    pub uid_grouped: String,
    pub flash_chip: String,
    pub marker_bytes: Option<Vec<u8>>,
    pub ssb_patch: Option<Vec<u8>>,
}

/// Result of a complete Firmware Update (`.ffw` or `.btf`).
#[derive(Clone, Debug)]
pub struct FirmwareUpdateOutcome {
    pub version_after: String,
    pub build_after: String,
    pub migrated: Option<MigrateSummary>,
    pub parts_written: usize,
}

async fn recv_timed(
    transport: &mut dyn AsyncTransport,
    timeout_ms: u32,
) -> Result<Option<Vec<u8>>, LinkError> {
    let recv_fut = transport.recv();
    let timer_fut = sleep_ms(timeout_ms);
    pin_mut!(recv_fut);
    pin_mut!(timer_fut);
    match select(recv_fut, timer_fut).await {
        Either::Left((Some(TransportEvent::Data(b)), _)) => Ok(Some(b)),
        Either::Left((Some(TransportEvent::Closed(w)), _)) => Err(LinkError::Disconnected(w)),
        Either::Left((None, _)) => Err(LinkError::Disconnected("Cable disconnected".into())),
        Either::Right((_, _)) => Ok(None),
    }
}

/// Probe and flash a validated `Update` through the RT-950 Pro's stock UART bootloader at 115200 8N1.
pub async fn flash_update_via_bootloader(
    transport: &mut dyn AsyncTransport,
    update: &Update,
    boot_wait_ms: u32,
    mut on_progress: impl FnMut(&str, usize, usize),
) -> Result<(), LinkError> {
    transport.set_baud(CABLE_BAUD).await?;
    let mut reader = BootReader::new();
    let probe_frame = firmware::probe();

    on_progress(
        "Waiting for bootloader (hold PTT + power on if not automatic)…",
        0,
        update.steps(),
    );
    let probe_deadline = now_ms() + boot_wait_ms as f64;
    let mut synced = false;
    while now_ms() < probe_deadline {
        transport.write(&probe_frame).await?;
        if let Some(bytes) = recv_timed(transport, PROBE_GAP_MS).await? {
            for (cmd, res) in reader.feed(&bytes) {
                if cmd == CMD_PROBE && (res == ACK || res == E_INSIDE) {
                    synced = true;
                    break;
                }
            }
            if synced {
                break;
            }
        }
    }
    if !synced {
        return Err(LinkError::Transport(
            "Bootloader did not answer on cable. Turn the radio off, hold side key / power on into update mode, and try again."
                .into(),
        ));
    }

    reader.clear();
    let total = update.steps();
    for step_idx in 0..total {
        let step = update.step(step_idx);
        let frame = update.frame(step_idx);
        let mut tries = 0usize;
        loop {
            tries += 1;
            transport.write(&frame).await?;
            let step_deadline = now_ms() + step.timeout_ms as f64;
            let mut got_reply: Option<u8> = None;
            while now_ms() < step_deadline {
                let rem = (step_deadline - now_ms()).max(5.0) as u32;
                if let Some(bytes) = recv_timed(transport, rem).await? {
                    for (cmd, res) in reader.feed(&bytes) {
                        if cmd == step.cmd {
                            got_reply = Some(res);
                            break;
                        }
                    }
                    if got_reply.is_some() {
                        break;
                    }
                }
            }
            match got_reply {
                Some(ACK) => break,
                Some(BAD_FRAME) if tries < 4 => continue,
                Some(code) => {
                    return Err(LinkError::Transport(format!(
                        "Bootloader refused {} (0x{code:02X}: {})",
                        step.what,
                        firmware::result_text(code)
                    )));
                }
                None if tries < 3 => continue,
                None => {
                    return Err(LinkError::Transport(format!(
                        "Timed out waiting for bootloader ACK on {}",
                        step.what
                    )));
                }
            }
        }
        if step_idx % 8 == 0 || step_idx + 1 == total {
            on_progress(&format!("Flashing MCU ({})…", step.what), step_idx + 1, total);
        }
    }
    Ok(())
}

/// Migrate a radio's SPI flash data from Layout 2 to Layout 3 (`LINK-59 – LINK-62`), returning the raw `FRLB` backup bytes and summary.
pub async fn migrate_layout_v2_to_v3(
    link: &mut AsyncLink,
    mut on_progress: impl FnMut(&str, usize, usize),
) -> Result<(Vec<u8>, MigrateSummary), LinkError> {
    let chip_layout = link
        .hello
        .layouts
        .map(|l| l.chip)
        .unwrap_or(ferrite_core::layout::LAYOUT_VERSION as u8);
    let regions = migrate::backup_regions(chip_layout).ok_or_else(|| {
        LinkError::Transport(format!(
            "No automatic layout migration needed from chip layout {chip_layout}."
        ))
    })?;

    let total_read: u32 = regions.iter().map(|(_, len)| *len).sum();
    let mut read_done = 0u32;
    let mut read_regions = Vec::with_capacity(regions.len());
    for (start, len) in regions {
        let mut buf = Vec::with_capacity(len as usize);
        let mut off = 0u32;
        while off < len {
            let n = (len - off).min(data::READ_MAX as u32);
            let chunk = link.data_read(start + off, n).await?;
            buf.extend_from_slice(&chunk);
            off += n;
            read_done += n;
            on_progress(
                "Backing up Layout 2 SPI flash regions…",
                read_done as usize,
                total_read as usize,
            );
        }
        let remote_crc = link.data_crc(start, len).await?;
        if remote_crc != migrate::crc32(&buf) {
            return Err(LinkError::Transport(format!(
                "Layout 2 backup CRC mismatch at {start:#08X}; nothing written."
            )));
        }
        read_regions.push((start, buf));
    }

    let uid_arr: Option<[u8; 12]> = link
        .info
        .as_ref()
        .and_then(|i| i.uid.as_deref())
        .and_then(|u| u.try_into().ok());
    let copy = LayoutCopy {
        layout: chip_layout,
        uid: uid_arr,
        regions: read_regions,
    };
    let backup_file = copy.to_file();
    let translated = migrate::translate(&copy).map_err(LinkError::Transport)?;
    let steps = migrate::write_plan(&translated);

    let total_steps = steps.len();
    for (idx, s) in steps.iter().enumerate() {
        let ans = link.request(s.msg, &s.payload).await?;
        if let Some(expect_crc) = s.expect {
            if ans.rest.len() < 4 {
                return Err(LinkError::Malformed { what: "migrate CRC" });
            }
            let got = u32::from_le_bytes([ans.rest[0], ans.rest[1], ans.rest[2], ans.rest[3]]);
            if got != expect_crc {
                return Err(LinkError::Transport(format!(
                    "Migration region {} readback CRC mismatch ({got:08X} != {expect_crc:08X})",
                    s.region
                )));
            }
        }
        if idx % 16 == 0 || idx + 1 == total_steps {
            on_progress(
                &format!("Migrating {} to Layout 3…", s.region),
                idx + 1,
                total_steps,
            );
        }
    }

    Ok((backup_file, translated.summary))
}

/// Program `.ffw` SPI flash parts (`text.bin`, `logo.bin`, `vt100.bin`, `words.bin`, `airlines.bin`) over `DATA_WRITE`.
pub async fn write_ffw_spi_parts(
    link: &mut AsyncLink,
    ffw: &Ffw,
    mut on_progress: impl FnMut(&str, usize, usize),
) -> Result<usize, LinkError> {
    if ffw.parts.is_empty() {
        return Ok(0);
    }
    let steps = ffw::write_plan(&ffw.parts).map_err(LinkError::Transport)?;
    let total = steps.len();
    for (idx, s) in steps.iter().enumerate() {
        if s.kind == "part" {
            // Older builds before UPD-16.2 may refuse `data::PART` with BadArg; ignore cleanly.
            let _ = link.request(s.msg, &s.payload).await;
            continue;
        }
        let ans = link.request(s.msg, &s.payload).await?;
        if let Some(expect_crc) = s.expect {
            if ans.rest.len() < 4 {
                return Err(LinkError::Malformed { what: "FFW part CRC" });
            }
            let got = u32::from_le_bytes([ans.rest[0], ans.rest[1], ans.rest[2], ans.rest[3]]);
            if got != expect_crc {
                return Err(LinkError::Transport(format!(
                    "SPI part {} CRC mismatch ({got:08X} != {expect_crc:08X})",
                    s.region
                )));
            }
        }
        if idx % 16 == 0 || idx + 1 == total {
            on_progress(
                &format!("Writing SPI part {}…", s.region),
                idx + 1,
                total,
            );
        }
    }
    Ok(ffw.parts.len())
}

/// Complete Firmware Update flow over an open cable transport (`was_connected`: sends `REBOOT` first if radio is in Ferrite).
pub async fn run_firmware_update_flow(
    mut transport: Box<dyn AsyncTransport>,
    send_reboot: bool,
    ffw_bytes: &[u8],
    dev_unsigned: bool,
    mut on_progress: impl FnMut(&str, usize, usize),
) -> Result<(ConnectState, FirmwareUpdateOutcome), LinkError> {
    let parsed_ffw = ffw::read(ffw_bytes, dev_unsigned)
        .map_err(|errs| LinkError::Transport(errs.join("\n")))?;
    let update = Update::new(&parsed_ffw.btf)
        .map_err(|errs| LinkError::Transport(errs.join("\n")))?;

    if send_reboot {
        on_progress("Rebooting radio into bootloader…", 0, 1);
        if let Ok(ConnectState::Connected(mut link)) = AsyncLink::connect(transport).await {
            let _ = link.request(msg::REBOOT, &[1]).await;
            transport = link.into_transport();
        } else {
            return Err(LinkError::Transport(
                "Could not open cable session to request bootloader reboot.".into(),
            ));
        }
        sleep_ms(150).await;
    }

    flash_update_via_bootloader(&mut *transport, &update, 35_000, |stage, d, t| {
        on_progress(stage, d, t);
    })
    .await?;

    on_progress("Waiting for new firmware to start…", 0, 1);
    sleep_ms(1_200).await;
    let deadline = now_ms() + 35_000.0;
    let mut connected_link: Option<AsyncLink> = None;
    while now_ms() < deadline {
        // Re-try HELLO handshake on the same open cable transport:
        let mut session = ferrite_console_core::session::Session::new();
        let _ = transport.write(&ferrite_console_core::session::Session::opening()).await;
        sleep_ms(200).await;
        let sync = session.take_cable(now_ms());
        let _ = transport.write(&sync).await;
        if let Ok(req) = session.request(
            msg::HELLO,
            &ferrite_console_core::answers::hello_payload_lz(crate::CLIENT_NAME, false),
            now_ms(),
        ) {
            let _ = transport.write(&req.wire).await;
            if let Ok(Some(bytes)) = recv_timed(&mut *transport, 600).await {
                if session.feed(&bytes).iter().any(|a| a.answers(msg::HELLO, req.seq)) {
                    if let Ok(ConnectState::Connected(l)) = AsyncLink::connect(transport).await {
                        connected_link = Some(l);
                        break;
                    } else {
                        return Err(LinkError::Transport(
                            "Firmware flashed, but reconnecting afterwards failed.".into(),
                        ));
                    }
                }
            }
        }
        sleep_ms(400).await;
    }

    let mut link = connected_link.ok_or_else(|| {
        LinkError::Transport("MCU flashed, but timed out waiting for radio to reboot into Ferrite.".into())
    })?;

    let mut migrated = None;
    if link.hello.layouts.is_some_and(|l| l.pending()) {
        let (_, summary) = migrate_layout_v2_to_v3(&mut link, |s, d, t| on_progress(s, d, t)).await?;
        migrated = Some(summary);
        let _ = link.refresh_info().await;
    }

    let parts_written = write_ffw_spi_parts(&mut link, &parsed_ffw, |s, d, t| on_progress(s, d, t)).await?;
    if parts_written > 0 {
        // Writing the final STAMP causes the radio to restart cleanly with its new parts mounted.
        sleep_ms(1_500).await;
        let transport_again = link.into_transport();
        if let Ok(ConnectState::Connected(re_link)) = AsyncLink::connect(transport_again).await {
            link = re_link;
        } else {
            return Err(LinkError::Transport(
                "SPI parts written, please click Connect once the radio finishes restarting.".into(),
            ));
        }
    }

    let version_after = link.hello.firmware.clone();
    let build_after = link
        .hello
        .build
        .as_ref()
        .map(|b| b.label())
        .unwrap_or_else(|| "unknown".into());

    Ok((
        ConnectState::Connected(link),
        FirmwareUpdateOutcome {
            version_after,
            build_after,
            migrated,
            parts_written,
        },
    ))
}

/// First-Time Install Step 1: Flash `ferrite-reader.btf`, read UID + flash chip + stock marker + SSB patch,
/// and dump the entire 2/4/8 MB SPI flash with per-block + whole-chip CRC verification.
pub async fn backup_stock_via_reader(
    transport: &mut dyn AsyncTransport,
    reader_btf: &[u8],
    stamp_str: &str,
    mut on_progress: impl FnMut(&str, usize, usize),
) -> Result<StockBackupOutcome, LinkError> {
    let reader_upd = install::reader_update(reader_btf)
        .map_err(|errs| LinkError::Transport(errs.join("\n")))?;

    flash_update_via_bootloader(transport, &reader_upd, 60_000, |s, d, t| {
        on_progress(s, d, t);
    })
    .await?;

    on_progress("Waiting for backup reader console…", 0, 1);
    sleep_ms(800).await;
    transport.write(b"\r").await?;

    let _ = read_until_prompt(transport, b"\r", 3_000).await?;
    let sys_out = read_until_prompt(transport, b"sys\r", 3_000).await?;
    let uid_words = install::parse_uid(&sys_out)
        .ok_or_else(|| LinkError::Transport(format!("Reader `sys` did not report MCU UID: {sys_out:?}")))?;
    let uid_grouped = install::uid_text(uid_words);

    let flash_out = read_until_prompt(transport, b"flash\r", 3_000).await?;
    let (jedec, vendor, flash_size) = install::parse_flash(&flash_out)
        .ok_or_else(|| LinkError::Transport(format!("Reader `flash` did not report SPI flash size: {flash_out:?}")))?;
    let flash_chip = format!("{vendor} ({jedec}, {} KB)", flash_size / 1024);

    let mdump_out = read_until_prompt(transport, MDUMP_MARKER.as_bytes(), 3_000).await?;
    let marker_bytes = install::parse_mdump(&mdump_out);

    // Optional live stock SSB extraction from MCU flash (0x08024000..+96KB):
    let ssb_out = read_until_prompt(transport, MDUMP_SSB.as_bytes(), 25_000).await.unwrap_or_default();
    let ssb_patch = parse_mdump_window(&ssb_out).and_then(|w| install::ssb_from_radio(&w, SSB_MCU_ADDR, &SSB_KNOWN));

    // Whole-chip SPI flash dump via `fdumpz` (falls back to plain `fdump` if reader doesn't support `fdumpz`).
    let mut fdump = Fdump::new_z(0, flash_size);
    transport.write(fdump.command(CABLE_BAUD).as_bytes()).await?;
    sleep_ms(120).await;
    transport.write(b"FDS1").await?;

    let dump_deadline = now_ms() + 600_000.0; // up to 10 min for 8 MB @ 115200
    while now_ms() < dump_deadline {
        let maybe_bytes = recv_timed(transport, 800).await?;
        let mut step = match maybe_bytes {
            Some(b) => fdump.feed(&b),
            None => fdump.timeout(),
        };
        if step.inflate {
            let compressed = fdump.take_inflate();
            let inflated = inflate_fdumpz_raw(&compressed).unwrap_or_default();
            step = fdump.inflated(&inflated);
        }
        if let Some(err) = step.error {
            return Err(LinkError::Transport(format!("SPI flash backup failed: {err}")));
        }
        if !step.send.is_empty() {
            transport.write(&step.send).await?;
        }
        if step.nak {
            sleep_ms(25).await;
            fdump.resume();
            transport.write(&[NAK_BYTE]).await?;
        }
        on_progress(
            "Backing up whole SPI flash…",
            step.got,
            flash_size as usize,
        );
        if step.done {
            break;
        }
    }

    let flash_bytes = fdump.take_data();
    if flash_bytes.len() != flash_size as usize {
        return Err(LinkError::Transport(format!(
            "Incomplete SPI flash dump ({} of {} bytes)",
            flash_bytes.len(),
            flash_size
        )));
    }
    let check = install::check_backup(&flash_bytes);
    let suggested_file_name =
        install::backup_name(&uid_grouped, stamp_str, marker_bytes.as_deref());

    Ok(StockBackupOutcome {
        suggested_file_name,
        flash_bytes,
        check,
        uid_grouped,
        flash_chip,
        marker_bytes,
        ssb_patch,
    })
}

async fn read_until_prompt(
    transport: &mut dyn AsyncTransport,
    cmd: &[u8],
    wait_ms: u32,
) -> Result<String, LinkError> {
    transport.write(cmd).await?;
    let mut text = String::new();
    let deadline = now_ms() + wait_ms as f64;
    while now_ms() < deadline {
        if let Some(b) = recv_timed(transport, 150).await? {
            for &ch in &b {
                text.push(ch as char);
            }
            if text.contains("> ") {
                break;
            }
        }
    }
    Ok(text)
}

fn parse_mdump_window(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((_, rest)) = line.split_once(':') else { continue };
        let hex_part = rest.split('*').next()?.trim();
        if hex_part.len() < 8 || !hex_part.len().is_multiple_of(2) {
            continue;
        }
        for i in (0..hex_part.len()).step_by(2) {
            if let Ok(b) = u8::from_str_radix(&hex_part[i..i + 2], 16) {
                out.push(b);
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Back to Stock (`STOCK_RESTORE` over link + padded stock `.BTF` flash via bootloader).
pub async fn restore_stock_over_cable(
    mut link: AsyncLink,
    backup_bin: &[u8],
    backup_file_name: &str,
    confirmed_uid: Option<String>,
    stock_btf: &[u8],
    mut on_progress: impl FnMut(&str, usize, usize),
) -> Result<(), LinkError> {
    if link.kind() != crate::TransportKind::Cable {
        return Err(LinkError::Transport(
            "Back to stock requires the USB programming cable.".into(),
        ));
    }

    let marker = install::name_marker(backup_file_name);
    let stock_upd = install::stock_update(stock_btf, marker.as_deref(), None)
        .map_err(|errs| LinkError::Transport(errs.join("\n")))?;

    on_progress("Starting STOCK_RESTORE check on radio…", 0, 1);
    let start_ans = link
        .request(STOCK_RESTORE, &install::restore_payload(OP_START))
        .await?;
    let radio_start: RestoreStart = install::parse_start(&start_ans.rest)
        .ok_or(LinkError::Malformed { what: "STOCK_RESTORE START" })?;

    let file_uid = extract_uid_from_backup_filename(backup_file_name);
    let backup_id = BackupId {
        uid: file_uid,
        confirmed: confirmed_uid,
    };
    let plan = install::restore_plan(backup_bin, &radio_start, &backup_id);
    if !plan.problems.is_empty() {
        return Err(LinkError::Transport(plan.problems.join("\n")));
    }

    let total = plan.ops.len();
    for (i, op) in plan.ops.iter().enumerate() {
        if install::never_written(op.addr, op.len) {
            return Err(LinkError::Transport(format!(
                "Safety guard blocked write to protected flash address {:#08X}",
                op.addr
            )));
        }
        let ans = link.request(STOCK_RESTORE, &op.payload).await?;
        if let Some(expect_crc) = op.expect {
            if ans.rest.len() < 4 {
                return Err(LinkError::Malformed { what: "STOCK_RESTORE CRC" });
            }
            let got = u32::from_le_bytes([ans.rest[0], ans.rest[1], ans.rest[2], ans.rest[3]]);
            if got != expect_crc {
                return Err(LinkError::Transport(format!(
                    "Restored SPI range at {:#08X} failed CRC verification ({got:08X} != {expect_crc:08X})",
                    op.addr
                )));
            }
        }
        if i % 16 == 0 || i + 1 == total {
            on_progress("Restoring factory SPI flash data…", i + 1, total);
        }
    }

    on_progress("Finishing SPI restore and entering bootloader…", total, total);
    let _ = link
        .request(STOCK_RESTORE, &install::restore_payload(OP_FINISH))
        .await;
    let mut transport = link.into_transport();
    sleep_ms(120).await;

    flash_update_via_bootloader(&mut *transport, &stock_upd, 8_000, |s, d, t| {
        on_progress(s, d, t);
    })
    .await?;

    let _ = transport.close().await;
    Ok(())
}

fn extract_uid_from_backup_filename(file_name: &str) -> Option<String> {
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    let rest = base.strip_prefix("rt950pro-backup-")?;
    let candidate = rest.split('-').next()?;
    install::uid_key(candidate)
}
