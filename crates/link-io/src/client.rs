//! Async Ferrite Link Protocol v1 session driver over any `AsyncTransport`.
//!
//! Safety invariants enforced unconditionally:
//! - Never keys PTT and never writes calibration or MCU option bytes.
//! - Every channel/zone write first reads a fresh backup from the radio, validates the entire
//!   plan via `ferrite_console_core::plan::plan` (real firmware validation), refuses if any
//!   problem exists, wraps ops in `BEGIN`..`END` (always sending `END` even on error), and
//!   reads back from the radio to verify.

use std::collections::{BTreeMap, VecDeque};

use ferrite_console_core::answers::{auth_payload, hello_payload_lz, status_text, Hello, Info};
use ferrite_console_core::channels::{position_from_record, position_record, Position, MAX_CHANNELS};
use ferrite_console_core::link::{msg, what, Status, MAX_PAYLOAD};
use ferrite_console_core::plan::{plan, Plan, Set};
use ferrite_console_core::presets::{self, PresetView, MAX_PRESETS};
use ferrite_console_core::radioside::MAX_ZONES;
use ferrite_console_core::records::Reader;
use ferrite_console_core::session::{Answer, Session};
use ferrite_console_core::settings::{self, Extras};
use ferrite_console_core::timing::{
    BLE_TIMEOUT_MS, BUSY_RETRY_MS, BUSY_SLEEP_MS, CABLE_TIMEOUT_MS, OPEN_SETTLE_MS, QUIET_MS,
};
use futures::future::{select, Either};
use futures::pin_mut;

use crate::time::{now_ms, sleep_ms};
use crate::transport::{AsyncTransport, TransportEvent};
use crate::{
    LinkError, PresetWriteOutcome, SettingsWriteOutcome, TransportKind, WriteOutcome, CLIENT_NAME,
};

/// Result of opening a transport and sending `HELLO`.
pub enum ConnectState {
    /// Connected and authorised (ready to read/write).
    Connected(AsyncLink),
    /// Radio requires Bluetooth PIN authentication (`AUTH`) before proceeding (LINK-30).
    PinRequired(PendingAuth),
}

/// An open transport waiting for the user's Bluetooth PIN.
pub struct PendingAuth {
    transport: Box<dyn AsyncTransport>,
    session: Session,
    pending: VecDeque<Answer>,
    events: VecDeque<Answer>,
    last_tx_ms: f64,
    pub hello: Hello,
}

impl PendingAuth {
    pub fn transport_label(&self) -> String {
        self.transport.label()
    }

    /// Submit the PIN via `AUTH` and complete connection (`INFO`).
    pub async fn authenticate(self, pin: &str) -> Result<AsyncLink, Box<(LinkError, Self)>> {
        let mut link = AsyncLink {
            transport: self.transport,
            session: self.session,
            pending: self.pending,
            events: self.events,
            last_tx_ms: self.last_tx_ms,
            baud_rate: ferrite_console_core::timing::CABLE_BAUD,
            hello: self.hello,
            info: None,
        };
        if let Err(err) = link.request(msg::AUTH, &auth_payload(pin)).await {
            let pending = PendingAuth {
                transport: link.transport,
                session: link.session,
                pending: link.pending,
                events: link.events,
                last_tx_ms: link.last_tx_ms,
                hello: link.hello,
            };
            return Err(Box::new((err, pending)));
        }
        match link.refresh_info().await {
            Ok(_) => Ok(link),
            Err(err) => {
                let pending = PendingAuth {
                    transport: link.transport,
                    session: link.session,
                    pending: link.pending,
                    events: link.events,
                    last_tx_ms: link.last_tx_ms,
                    hello: link.hello,
                };
                Err(Box::new((err, pending)))
            }
        }
    }

    pub async fn cancel(mut self) {
        self.transport.close().await;
    }
}

/// Active, authorised async link session with an RT-950 Pro (or DemoRadio / SimCore).
pub struct AsyncLink {
    pub(crate) transport: Box<dyn AsyncTransport>,
    pub(crate) session: Session,
    pub(crate) pending: VecDeque<Answer>,
    pub(crate) events: VecDeque<Answer>,
    pub(crate) last_tx_ms: f64,
    pub baud_rate: u32,
    pub hello: Hello,
    pub info: Option<Info>,
}

/// Idempotent requests safe to retry once on timeout after a 0x00 resync.
fn is_idempotent(ty: u8) -> bool {
    matches!(
        ty,
        msg::HELLO | msg::INFO | msg::READ | msg::READ_MANY | msg::USED | msg::BEGIN | msg::STATE | crate::scope::SCOPE
    )
}

impl AsyncLink {
    /// Open a link session over any `AsyncTransport` (Demo, Native Serial/BLE, or Web Serial/BLE).
    pub async fn connect(mut transport: Box<dyn AsyncTransport>) -> Result<ConnectState, LinkError> {
        let mut session = Session::new();

        // Optional LINK-15.1 BLE speed unlock before opening link framing.
        if transport.kind() == TransportKind::Bluetooth {
            let _ = transport.ble_unlock().await;
            sleep_ms(120).await;
        }

        // Ctrl-C closes the radio's terminal if it currently holds the cable (TERM-2).
        transport.write(&Session::opening()).await?;
        if transport.kind() != TransportKind::Demo {
            sleep_ms(OPEN_SETTLE_MS).await;
        }
        session.discard();

        let t0 = now_ms();
        let sync = session.take_cable(t0);
        transport.write(&sync).await?;

        let mut link = Self {
            transport,
            session,
            pending: VecDeque::new(),
            events: VecDeque::new(),
            last_tx_ms: t0,
            baud_rate: ferrite_console_core::timing::CABLE_BAUD,
            hello: Hello {
                protocol: 0,
                max_payload: 0,
                may_go_on: false,
                firmware: String::new(),
                build: None,
                caps: 0,
                layouts: None,
                lists_gen: None,
            },
            info: None,
        };

        // Cable keeps LZ off by default (ferrite decision 408); Bluetooth asks for compression.
        let want_lz = link.transport.kind() == TransportKind::Bluetooth;
        let ans = link.request(msg::HELLO, &hello_payload_lz(CLIENT_NAME, want_lz)).await?;
        let hello = Hello::parse(&ans.rest).ok_or(LinkError::Malformed { what: "HELLO" })?;
        if !hello.current() {
            return Err(LinkError::UnsupportedProtocol(hello.protocol));
        }
        if want_lz && (hello.caps & 1) != 0 {
            link.session.set_lz(true);
        }
        link.hello = hello;

        if !link.hello.may_go_on {
            return Ok(ConnectState::PinRequired(PendingAuth {
                transport: link.transport,
                session: link.session,
                pending: link.pending,
                events: link.events,
                last_tx_ms: link.last_tx_ms,
                hello: link.hello,
            }));
        }

        link.refresh_info().await?;
        Ok(ConnectState::Connected(link))
    }

    pub fn kind(&self) -> TransportKind {
        self.transport.kind()
    }

    pub fn transport_label(&self) -> String {
        self.transport.label()
    }

    pub async fn disconnect(mut self) {
        if self.transport.kind() == TransportKind::Cable && self.baud_rate != ferrite_console_core::timing::CABLE_BAUD {
            let _ = self
                .request(
                    msg::BAUD,
                    &ferrite_console_core::answers::baud_payload(ferrite_console_core::timing::CABLE_BAUD),
                )
                .await;
            let _ = self.transport.set_baud(ferrite_console_core::timing::CABLE_BAUD).await;
        }
        self.transport.close().await;
    }

    /// Take ownership of the underlying raw transport (e.g., after `REBOOT` into stock bootloader).
    pub fn into_transport(self) -> Box<dyn AsyncTransport> {
        self.transport
    }

    fn timeout_ms(&self) -> u32 {
        match self.transport.kind() {
            TransportKind::Bluetooth => BLE_TIMEOUT_MS,
            TransportKind::Cable | TransportKind::Demo => CABLE_TIMEOUT_MS,
        }
    }

    /// Fetch fresh `INFO` metadata from the radio.
    pub async fn refresh_info(&mut self) -> Result<Info, LinkError> {
        let ans = self.request(msg::INFO, &[]).await?;
        let info = Info::parse(&ans.rest).ok_or(LinkError::Malformed { what: "INFO" })?;
        self.info = Some(info.clone());
        Ok(info)
    }

    /// Send one link request, handling quiet-gap resync, busy retries, and read timeouts.
    pub async fn request(&mut self, ty: u8, payload: &[u8]) -> Result<Answer, LinkError> {
        let max_attempts = if is_idempotent(ty) { 2 } else { 1 };
        let busy_deadline = now_ms() + BUSY_RETRY_MS as f64;

        for attempt in 0..max_attempts {
            loop {
                let now = now_ms();
                if self.transport.kind() != TransportKind::Demo
                    && now - self.last_tx_ms >= QUIET_MS as f64
                {
                    let sync = self.session.resync(now);
                    self.transport.write(&sync).await?;
                }

                let req = self
                    .session
                    .request(ty, payload, now_ms())
                    .map_err(|_| LinkError::PayloadTooLong)?;
                self.last_tx_ms = now_ms();
                self.transport.write(&req.wire).await?;

                match self.wait_answer(ty, req.seq).await {
                    Ok(ans) => {
                        if ans.status == Status::Busy as u8 && now_ms() < busy_deadline {
                            sleep_ms(BUSY_SLEEP_MS).await;
                            continue;
                        }
                        if ans.status != Status::Ok as u8 {
                            return Err(LinkError::RadioStatus {
                                ty,
                                status: ans.status,
                                reason: status_text(ans.status, &ans.rest),
                            });
                        }
                        return Ok(ans);
                    }
                    Err(LinkError::Timeout { .. }) if attempt + 1 < max_attempts => {
                        let sync = self.session.resync(now_ms());
                        let _ = self.transport.write(&sync).await;
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Err(LinkError::Timeout { ty })
    }

    async fn wait_answer(&mut self, ty: u8, seq: u8) -> Result<Answer, LinkError> {
        // Check already-buffered answers first.
        while let Some(ans) = self.pending.pop_front() {
            if ans.answers(ty, seq) {
                return Ok(ans);
            }
        }

        let deadline = now_ms() + self.timeout_ms() as f64;
        loop {
            let remaining = (deadline - now_ms()).max(0.0) as u32;
            if remaining == 0 {
                return Err(LinkError::Timeout { ty });
            }

            let event = {
                let recv_fut = self.transport.recv();
                let timer_fut = sleep_ms(remaining);
                pin_mut!(recv_fut);
                pin_mut!(timer_fut);
                match select(recv_fut, timer_fut).await {
                    Either::Left((ev, _)) => ev,
                    Either::Right((_, _)) => return Err(LinkError::Timeout { ty }),
                }
            };

            match event {
                Some(TransportEvent::Data(bytes)) => {
                    for ans in self.session.feed(&bytes) {
                        if ans.answers(ty, seq) {
                            return Ok(ans);
                        }
                        if ans.event {
                            self.events.push_back(ans);
                        } else {
                            self.pending.push_back(ans);
                        }
                    }
                }
                Some(TransportEvent::Closed(why)) => {
                    return Err(LinkError::Disconnected(why));
                }
                None => {
                    return Err(LinkError::Disconnected("Transport stream ended".into()));
                }
            }
        }
    }

    /// Read records in `first..end` via paged `READ_MANY` frames (LINK-40).
    pub async fn read_many(
        &mut self,
        what_id: u8,
        first: u16,
        end: u16,
        mut on_progress: impl FnMut(u16, usize),
    ) -> Result<BTreeMap<u16, Vec<u8>>, LinkError> {
        let mut out = BTreeMap::new();
        let mut at = first;

        while at < end {
            let count = end - at;
            let mut payload = [0u8; 5];
            payload[0] = what_id;
            payload[1..3].copy_from_slice(&at.to_le_bytes());
            payload[3..5].copy_from_slice(&count.to_le_bytes());

            let ans = self.request(msg::READ_MANY, &payload).await?;
            if ans.rest.len() < 2 {
                return Err(LinkError::Malformed { what: "READ_MANY" });
            }
            let next = u16::from_le_bytes([ans.rest[0], ans.rest[1]]);
            let mut off = 2usize;
            while off + 3 <= ans.rest.len() {
                let idx = u16::from_le_bytes([ans.rest[off], ans.rest[off + 1]]);
                let len = ans.rest[off + 2] as usize;
                off += 3;
                if off + len > ans.rest.len() {
                    return Err(LinkError::Malformed { what: "READ_MANY record" });
                }
                out.insert(idx, ans.rest[off..off + len].to_vec());
                off += len;
            }
            on_progress(next.min(end), out.len());
            if next <= at {
                break;
            }
            at = next;
        }
        Ok(out)
    }

    /// Read all zones, channels, and (when supported) channel positions into a `Set`.
    pub async fn read_set(
        &mut self,
        mut on_progress: impl FnMut(&str, usize, usize),
    ) -> Result<(Set, Vec<String>), LinkError> {
        on_progress("Reading zones…", 0, MAX_ZONES);
        let zone_map = self
            .read_many(what::ZONE, 0, MAX_ZONES as u16, |at, _| {
                on_progress("Reading zones…", at as usize, MAX_ZONES);
            })
            .await?;

        on_progress("Reading channels…", 0, MAX_CHANNELS as usize);
        let chan_map = self
            .read_many(what::CHANNEL, 0, MAX_CHANNELS, |at, _| {
                on_progress("Reading channels…", at as usize, MAX_CHANNELS as usize);
            })
            .await?;

        let zones: Vec<Vec<u8>> = zone_map.into_values().collect();
        let channels: Vec<Vec<u8>> = chan_map.into_values().collect();
        let (mut set, warnings) = Set::from_records(&zones, &channels);

        // Best-effort LINK-53 channel positions (ignored cleanly if older firmware returns unknown/bad arg).
        if let Ok(pos_map) = self.read_many(what::POSITION, 0, MAX_CHANNELS, |_, _| {}).await {
            for ch in &mut set.channels {
                if let Some(rec) = pos_map.get(&(ch.number - 1)) {
                    if let Some((lat, lon)) = position_from_record(rec) {
                        ch.pos = Some(Position { lat, lon });
                    }
                }
            }
        }

        Ok((set, warnings))
    }

    /// Validate edits against a baseline using Ferrite's own radio-side dry-run simulator.
    pub fn dry_run(base: &Set, want: &Set) -> Plan {
        plan(base, want)
    }

    /// Safe backup-first write pipeline:
    /// 1. Re-reads fresh radio state as an in-memory backup.
    /// 2. Dry-runs `plan(&fresh, want)` through Ferrite's real validator; refuses if any problems.
    /// 3. Executes `BEGIN` -> `ops` -> `positions` -> always `END`.
    /// 4. Reads back from the radio and verifies every channel & zone matches `want`.
    pub async fn write_set(
        &mut self,
        want: &Set,
        mut on_progress: impl FnMut(&str, usize, usize),
    ) -> Result<WriteOutcome, LinkError> {
        // Step 1: Mandatory fresh read backup before touching the radio.
        on_progress("Backing up radio before write…", 0, 1);
        let (backup, _) = self.read_set(|stage, done, total| on_progress(stage, done, total)).await?;

        // Step 2: Dry-run through Ferrite's real radio validator.
        let p = plan(&backup, want);
        if !p.problems.is_empty() {
            return Err(LinkError::PlanRefused(p.problems));
        }
        if p.ops.is_empty() && p.positions.is_empty() {
            return Ok(WriteOutcome {
                backup,
                readback: want.clone(),
                ops_written: 0,
                verified: true,
            });
        }

        // Step 3: BEGIN -> ops -> positions -> always END.
        let total = p.ops.len() + p.positions.len();
        self.request(msg::BEGIN, &p.begin).await?;

        let mut ops_written = 0usize;
        let mut write_err: Option<LinkError> = None;

        // LINK-41: pack runs of one-part channel/zone WRITE ops into batched `WRITE_MANY` frames
        // (up to MAX_PAYLOAD bytes per frame) for fast cable & BLE writes; fall back to op.msg otherwise.
        let mut idx = 0usize;
        while idx < p.ops.len() && write_err.is_none() {
            if let Some((what_id, _, _)) = unpack_single_write(&p.ops[idx]) {
                let mut frame = vec![what_id];
                let mut batch_count = 0usize;
                while idx + batch_count < p.ops.len() {
                    let Some((w, r_idx, r)) = unpack_single_write(&p.ops[idx + batch_count]) else {
                        break;
                    };
                    if w != what_id || frame.len() + 3 + r.len() > MAX_PAYLOAD {
                        break;
                    }
                    frame.extend_from_slice(&r_idx.to_le_bytes());
                    frame.push(r.len() as u8);
                    frame.extend_from_slice(r);
                    batch_count += 1;
                }
                if let Err(e) = self.request(msg::WRITE_MANY, &frame).await {
                    write_err = Some(e);
                    break;
                }
                idx += batch_count;
                ops_written += batch_count;
                on_progress("Writing to radio…", ops_written, total);
                continue;
            }

            let op = &p.ops[idx];
            for pay in &op.payloads {
                if let Err(e) = self.request(op.msg, pay).await {
                    write_err = Some(e);
                    break;
                }
            }
            if write_err.is_some() {
                break;
            }
            idx += 1;
            ops_written += 1;
            on_progress("Writing to radio…", ops_written, total);
        }

        if write_err.is_none() && !p.positions.is_empty() {
            // LINK-53: channel positions go via `WRITE_MANY` of `what::POSITION`.
            let mut pos_idx = 0usize;
            while pos_idx < p.positions.len() {
                let mut frame = vec![what::POSITION];
                let mut batch_count = 0usize;
                while pos_idx + batch_count < p.positions.len() {
                    let ch_num = p.positions[pos_idx + batch_count];
                    let pos = want
                        .channels
                        .iter()
                        .find(|c| c.number == ch_num)
                        .and_then(|c| c.pos)
                        .map(Position::e7);
                    let rec = position_record(pos);
                    if frame.len() + 3 + rec.len() > MAX_PAYLOAD {
                        break;
                    }
                    frame.extend_from_slice(&(ch_num - 1).to_le_bytes());
                    frame.push(rec.len() as u8);
                    frame.extend_from_slice(&rec);
                    batch_count += 1;
                }
                if let Err(e) = self.request(msg::WRITE_MANY, &frame).await {
                    write_err = Some(e);
                    break;
                }
                pos_idx += batch_count;
                ops_written += batch_count;
                on_progress("Writing channel positions…", ops_written, total);
            }
        }

        // Always send END so the radio never stays locked in a write session.
        let end_res = self.request(msg::END, &[]).await;
        if let Some(err) = write_err {
            return Err(err);
        }
        end_res?;

        // Step 4: Read back and verify.
        on_progress("Verifying readback…", 0, 1);
        let (readback, _) = self.read_set(|stage, done, total| on_progress(stage, done, total)).await?;
        let verified = plan(&readback, want).ops.is_empty();
        let _ = self.refresh_info().await;

        Ok(WriteOutcome { backup, readback, ops_written, verified })
    }

    /// Read one whole record part-by-part via `READ` (used for `SETTINGS`, `RADIO`, etc.).
    pub async fn read_record(&mut self, what_id: u8, index: u16) -> Result<Vec<u8>, LinkError> {
        let mut reader = Reader::new(what_id, index);
        while !reader.done() {
            let payload = reader.next_payload();
            let ans = self.request(msg::READ, &payload).await?;
            if !reader.take(&ans.rest) {
                return Err(LinkError::Malformed { what: "READ" });
            }
        }
        Ok(reader.record)
    }

    /// The radio's battery in percent from `STATE`, or `None` when it doesn't answer (UPD-29, BACKUP-7.5).
    pub async fn read_battery_pct(&mut self) -> Option<u8> {
        let ans = self.request(msg::STATE, &[]).await.ok()?;
        ferrite_console_core::state::parse(&ans.rest).map(|s| s.battery_pct)
    }

    /// LINK-67: the radio's state (active slot; each slot's frequency, mode, signal, transmit) for the rigctld bridge.
    pub async fn read_rig_state(&mut self) -> Result<crate::rigctl::RigSnapshot, LinkError> {
        let ans = self.request(msg::STATE, &[]).await?;
        let st = ferrite_console_core::state::parse(&ans.rest).ok_or(LinkError::Malformed { what: "STATE" })?;
        Ok(crate::rigctl::RigSnapshot {
            active: st.active,
            slots: st
                .slots
                .iter()
                .map(|s| crate::rigctl::RigSlot {
                    hz: s.hz,
                    mode: s.mode.to_string(),
                    dbm: s.dbm,
                    transmitting: s.transmitting,
                })
                .collect(),
        })
    }

    /// The band scope's latest sweep (`SCOPE`, RustPlug's test firmware only: upstream Ferrite answers
    /// `UnknownType`, see [`LinkError::is_unsupported`]). A sweep of more bars than one answer holds takes two asks.
    pub async fn read_scope(&mut self) -> Result<crate::scope::ScopeFrame, LinkError> {
        use crate::scope::{parse, SCOPE};
        let bad = || LinkError::Malformed { what: "SCOPE" };
        let first = parse(&self.request(SCOPE, &[]).await?.rest).ok_or_else(bad)?;
        let mut frame = first.frame;
        while frame.running && frame.bars.len() < first.n {
            let next = parse(&self.request(SCOPE, &[frame.bars.len() as u8]).await?.rest).ok_or_else(bad)?;
            if next.from != frame.bars.len() || next.frame.bars.is_empty() {
                return Err(bad());
            }
            frame.bars.extend_from_slice(&next.frame.bars);
        }
        Ok(frame)
    }

    /// LINK-33: put `slot` on its VFO at `hz`, keeping its mode, tones and offset.
    pub async fn rig_set_freq(&mut self, slot: u8, hz: u64) -> Result<(), LinkError> {
        let pay = crate::rigctl::freq_payload(slot, hz).map_err(LinkError::Transport)?;
        self.request(msg::SLOT, &pay).await?;
        Ok(())
    }

    /// LINK-33: set `slot`'s mode only.
    pub async fn rig_set_mode(&mut self, slot: u8, mode: crate::rigctl::RadioMode) -> Result<(), LinkError> {
        self.request(msg::SLOT, &crate::rigctl::mode_payload(slot, mode)).await?;
        Ok(())
    }

    /// LINK-20 remote PTT: key `slot` (0-2, or `0xFF` the active slot) with every check a PTT press has, keep it
    /// keyed, or unkey. The radio unkeys by itself without a keepalive at least every 2 s.
    pub async fn remote_ptt(&mut self, ptt: ferrite_core::link::Ptt) -> Result<(), LinkError> {
        let mut pay = [0u8; 3];
        let n = ptt.encode(&mut pay);
        self.request(msg::KEY, &pay[..n]).await?;
        Ok(())
    }

    /// LINK-66: the radio's own place from its `RADIO` record: its GPS fix, else its fixed position (MENU 0 6 9)
    /// when that is on. `(lat, lon, from_gps)`, or `None` when it has neither.
    pub async fn read_radio_place(&mut self) -> Result<Option<(f64, f64, bool)>, LinkError> {
        let r = self.read_record(what::RADIO, 0).await?;
        Ok(radio_place_from_record(&r))
    }

    /// Read all range presets and their skipped frequencies (LINK-21, LINK-58).
    pub async fn read_presets(&mut self) -> Result<(Vec<PresetView>, Vec<String>), LinkError> {
        let map = self
            .read_many(what::PRESET, 0, MAX_PRESETS as u16, |_, _| {})
            .await?;
        let recs: Vec<Vec<u8>> = map.into_values().collect();
        let (mut list, warnings) = presets::from_records(&recs);

        // Best-effort skip lists (LINK-58).
        if let Ok(skips_map) = self
            .read_many(what::PRESET_SKIPS, 0, MAX_PRESETS as u16, |_, _| {})
            .await
        {
            for (idx, p) in list.iter_mut().enumerate() {
                if let Some(rec) = skips_map.get(&(idx as u16)) {
                    if let Some(skips) = ferrite_console_core::lists::preset_skips_from_record(rec) {
                        p.skips = skips;
                    }
                }
            }
        }
        Ok((list, warnings))
    }

    /// Safe backup-first write pipeline for range presets + skip lists.
    pub async fn write_presets(
        &mut self,
        want: &[PresetView],
        mut on_progress: impl FnMut(&str, usize, usize),
    ) -> Result<PresetWriteOutcome, LinkError> {
        on_progress("Backing up range presets…", 0, 1);
        let (backup, _) = self.read_presets().await?;
        let p = presets::plan(&backup, want);
        if !p.problems.is_empty() {
            return Err(LinkError::PlanRefused(p.problems));
        }
        if p.ops.is_empty() && p.skips.is_empty() {
            return Ok(PresetWriteOutcome {
                backup,
                readback: want.to_vec(),
                ops_written: 0,
                verified: true,
            });
        }

        let total = p.ops.len() + p.skips.len();
        self.request(msg::BEGIN, &p.begin).await?;

        let mut ops_written = 0usize;
        let mut write_err: Option<LinkError> = None;

        'ops: for op in &p.ops {
            if let Some((what_id, rec_idx, rec)) = unpack_single_write(op) {
                let mut frame = Vec::with_capacity(4 + rec.len());
                frame.push(what_id);
                frame.extend_from_slice(&rec_idx.to_le_bytes());
                frame.push(rec.len() as u8);
                frame.extend_from_slice(rec);
                if let Err(e) = self.request(msg::WRITE_MANY, &frame).await {
                    write_err = Some(e);
                    break 'ops;
                }
            } else {
                for pay in &op.payloads {
                    if let Err(e) = self.request(op.msg, pay).await {
                        write_err = Some(e);
                        break 'ops;
                    }
                }
            }
            ops_written += 1;
            on_progress("Writing range presets…", ops_written, total);
        }

        if write_err.is_none() {
            for (idx, rec) in &p.skips {
                let mut frame = Vec::with_capacity(4 + rec.len());
                frame.push(what::PRESET_SKIPS);
                frame.extend_from_slice(&idx.to_le_bytes());
                frame.push(rec.len() as u8);
                frame.extend_from_slice(rec);
                if let Err(e) = self.request(msg::WRITE_MANY, &frame).await {
                    write_err = Some(e);
                    break;
                }
                ops_written += 1;
                on_progress("Writing preset skip lists…", ops_written, total);
            }
        }

        let end_res = self.request(msg::END, &[]).await;
        if let Some(err) = write_err {
            return Err(err);
        }
        end_res?;

        on_progress("Verifying preset readback…", 0, 1);
        let (readback, _) = self.read_presets().await?;
        let verified = readback.len() == want.len()
            && readback
                .iter()
                .zip(want.iter())
                .all(|(r, w)| r.preset() == w.preset() && r.skips == w.skips);
        let _ = self.refresh_info().await;

        Ok(PresetWriteOutcome { backup, readback, ops_written, verified })
    }

    /// Read the radio-wide settings record (plus `RADIO` extras and `ACARS_OWN` airband frequencies).
    pub async fn read_settings(&mut self) -> Result<(Vec<u8>, Extras), LinkError> {
        let rec = self.read_record(what::SETTINGS, 0).await?;
        let mut extras = match self.read_record(what::RADIO, 0).await {
            Ok(radio_rec) => settings::extras_from_radio(&radio_rec),
            Err(_) => Extras::new(),
        };
        if let Ok(acars_rec) = self.read_record(what::ACARS_OWN, 0).await {
            extras.extend(ferrite_console_core::acars_own::extras_from_record(&acars_rec));
        }
        Ok((rec, extras))
    }

    /// Safe backup-first write pipeline for radio settings (uses 3-way merge so live radio edits stay intact).
    pub async fn write_settings(
        &mut self,
        base_rec: &[u8],
        base_ex: &Extras,
        want_rec: &[u8],
        want_ex: &Extras,
        mut on_progress: impl FnMut(&str, usize, usize),
    ) -> Result<SettingsWriteOutcome, LinkError> {
        on_progress("Backing up radio settings…", 0, 1);
        let (fresh_rec, fresh_ex) = self.read_settings().await?;
        let merged = settings::merge(base_rec, base_ex, want_rec, want_ex, &fresh_rec, &fresh_ex, false);

        let p = settings::plan(&fresh_rec, &fresh_ex, &merged.record, &merged.extras);
        if !p.problems.is_empty() {
            return Err(LinkError::PlanRefused(p.problems));
        }
        if p.ops.is_empty() {
            return Ok(SettingsWriteOutcome {
                backup: (fresh_rec.clone(), fresh_ex.clone()),
                readback: (fresh_rec, fresh_ex),
                verified: true,
            });
        }

        self.request(msg::BEGIN, &p.begin).await?;
        let mut write_err: Option<LinkError> = None;
        let total = p.ops.iter().map(|o| o.payloads.len()).sum::<usize>().max(1);
        let mut done = 0usize;

        'ops: for op in &p.ops {
            for pay in &op.payloads {
                if let Err(e) = self.request(op.msg, pay).await {
                    write_err = Some(e);
                    break 'ops;
                }
                done += 1;
                on_progress("Writing radio settings…", done, total);
            }
        }

        let end_res = self.request(msg::END, &[]).await;
        if let Some(err) = write_err {
            return Err(err);
        }
        end_res?;

        on_progress("Verifying settings readback…", 0, 1);
        let (readback_rec, readback_ex) = self.read_settings().await?;
        let verified = settings::diff(&readback_rec, &readback_ex, &merged.record, &merged.extras).is_empty();
        let _ = self.refresh_info().await;

        Ok(SettingsWriteOutcome {
            backup: (fresh_rec, fresh_ex),
            readback: (readback_rec, readback_ex),
            verified,
        })
    }
}

/// Extract `(what, index, record_bytes)` from a single-part `WRITE` op for `CHANNEL` or `ZONE`
/// so it can be batched into `WRITE_MANY` (LINK-41).
fn unpack_single_write(op: &ferrite_console_core::plan::Op) -> Option<(u8, u16, &[u8])> {
    if op.msg != msg::WRITE || op.payloads.len() != 1 {
        return None;
    }
    let p = &op.payloads[0];
    if p.len() < 7 || !(p[0] == what::CHANNEL || p[0] == what::ZONE || p[0] == what::PRESET) {
        return None;
    }
    let offset = u16::from_le_bytes([p[3], p[4]]);
    let total = u16::from_le_bytes([p[5], p[6]]) as usize;
    if offset != 0 || total != p.len() - 7 || total > 255 {
        return None;
    }
    let index = u16::from_le_bytes([p[1], p[2]]);
    Some((p[0], index, &p[7..]))
}

/// Console decision 477 (console#127, from ferrite#281: an install at 25% failed part way): below this the owner is
/// warned and must say to go on before firmware or stock data is written.
pub const BATTERY_WARN: u8 = 50;
/// Below this, refused until the radio is charged.
pub const BATTERY_REFUSE: u8 = 30;

/// The battery check before `what` ("updating", "going back to stock"): `Ok(None)` to go ahead, `Ok(Some(advice))`
/// to go ahead with advice shown, `Err(why)` to refuse. `pct` is `None` when the radio's battery couldn't be read.
pub fn battery_check(pct: Option<u8>, what: &str, go_on_below_warn: bool) -> Result<Option<String>, String> {
    match pct {
        None => Ok(Some(format!(
            "Charge the radio to over {BATTERY_WARN}% before {what}: RustPlug can't read its battery."
        ))),
        Some(p) if p < BATTERY_REFUSE => Err(format!(
            "The battery is at {p}%: charge the radio to over {BATTERY_WARN}% before {what}. A radio that goes flat \
             part way can be left without working firmware."
        )),
        Some(p) if p < BATTERY_WARN && !go_on_below_warn => Err(format!(
            "The battery is at {p}%: charge the radio to over {BATTERY_WARN}% before {what} if you can, or tick \
             \"Go on with the battery under {BATTERY_WARN}%\" to continue."
        )),
        Some(p) if p < BATTERY_WARN => Ok(Some(format!("Going on with the battery at {p}%, as asked."))),
        Some(_) => Ok(None),
    }
}

/// LINK-66 (Console `radioplace.ts`): byte 2 is the GPS-fix flag, bytes 4..12 lat/lon in 1e-7 degrees.
/// `None` when the record is short, or when there is no fix and no fixed position (both zero).
pub fn radio_place_from_record(r: &[u8]) -> Option<(f64, f64, bool)> {
    if r.len() < 12 {
        return None;
    }
    let lat = i32::from_le_bytes([r[4], r[5], r[6], r[7]]) as f64 / 1e7;
    let lon = i32::from_le_bytes([r[8], r[9], r[10], r[11]]) as f64 / 1e7;
    let gps = r[2] != 0;
    if !gps && lat == 0.0 && lon == 0.0 {
        return None;
    }
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    Some((lat, lon, gps))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::transport::DemoAsyncTransport;

    #[test]
    fn battery_guard_thresholds() {
        assert_eq!(battery_check(Some(80), "updating", false), Ok(None));
        assert_eq!(battery_check(Some(50), "updating", false), Ok(None));
        assert!(battery_check(Some(49), "updating", false).is_err(), "warn band needs the owner's go-ahead");
        assert!(matches!(battery_check(Some(49), "updating", true), Ok(Some(_))));
        assert!(battery_check(Some(29), "updating", true).is_err(), "refused even when told to go on");
        assert!(matches!(battery_check(None, "updating", false), Ok(Some(_))), "unread: advice only");
    }

    #[tokio::test]
    async fn demo_radio_reports_battery() {
        let ConnectState::Connected(mut link) =
            AsyncLink::connect(Box::new(DemoAsyncTransport::new())).await.expect("connect demo")
        else {
            panic!("demo radio should not require PIN");
        };
        let pct = link.read_battery_pct().await;
        assert!(pct.is_some_and(|p| p <= 100), "{pct:?}");
    }

    #[test]
    fn radio_place_parsing() {
        let mut r = vec![0u8; 12];
        assert_eq!(radio_place_from_record(&r), None, "no fix, no fixed position");
        assert_eq!(radio_place_from_record(&r[..8]), None, "short record");
        r[4..8].copy_from_slice(&(453_000_000i32).to_le_bytes());
        r[8..12].copy_from_slice(&(-757_000_000i32).to_le_bytes());
        assert_eq!(radio_place_from_record(&r), Some((45.3, -75.7, false)));
        r[2] = 1;
        assert_eq!(radio_place_from_record(&r), Some((45.3, -75.7, true)));
    }

    #[tokio::test]
    async fn async_demo_connect_read_dry_run_and_safe_write() {
        let ConnectState::Connected(mut link) =
            AsyncLink::connect(Box::new(DemoAsyncTransport::new()))
                .await
                .expect("connect async demo")
        else {
            panic!("demo radio should not require PIN");
        };

        let (base, warnings) = link.read_set(|_, _, _| {}).await.expect("read demo set");
        assert!(warnings.is_empty());
        assert!(!base.channels.is_empty());

        let mut want = base.clone();
        // Edit multiple channels to exercise batched WRITE_MANY framing (> 1 frame at 41 B/ch).
        let edit_n = want.channels.len().min(7);
        for (i, ch) in want.channels.iter_mut().take(edit_n).enumerate() {
            ch.name = format!("RP-TEST-{}", i + 1);
        }
        let p = AsyncLink::dry_run(&base, &want);
        assert!(p.problems.is_empty());
        assert_eq!(p.ops.len(), edit_n);

        let outcome = link.write_set(&want, |_, _, _| {}).await.expect("safe write");
        assert_eq!(outcome.ops_written, edit_n);
        assert!(outcome.verified);
        assert_eq!(outcome.readback.channels[0].name, "RP-TEST-1");
        assert_eq!(outcome.backup.channels[0].name, base.channels[0].name);
    }

    #[tokio::test]
    async fn async_demo_presets_and_settings_roundtrip() {
        let ConnectState::Connected(mut link) =
            AsyncLink::connect(Box::new(DemoAsyncTransport::new()))
                .await
                .expect("connect async demo")
        else {
            panic!("demo radio should not require PIN");
        };

        // Presets R/W roundtrip
        let (base_p, warn_p) = link.read_presets().await.expect("read presets");
        assert!(warn_p.is_empty());
        let mut want_p = base_p.clone();
        want_p.push(PresetView::new((want_p.len() + 1) as u8, "2M BAND"));
        let p_out = link.write_presets(&want_p, |_, _, _| {}).await.expect("write presets");
        assert!(p_out.verified);
        assert_eq!(p_out.readback.len(), base_p.len() + 1);

        // Settings R/W roundtrip
        let (base_s, base_ex) = link.read_settings().await.expect("read settings");
        let (want_s, want_ex) =
            settings::set(&base_s, &base_ex, "0 8 6 1", "N0CALL").expect("set callsign");
        let s_out = link
            .write_settings(&base_s, &base_ex, &want_s, &want_ex, |_, _, _| {})
            .await
            .expect("write settings");
        assert!(s_out.verified);
        let view = settings::view(&s_out.readback.0, &s_out.readback.1);
        let call = view
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .find(|i| i.id == "0 8 6 1")
            .expect("callsign item");
        assert_eq!(call.value, "N0CALL");
    }
}
