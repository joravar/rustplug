//! Full Ferrite Link Protocol v1 feature methods on `AsyncLink`:
//! - Live View (`UI` + `MORE`, `KEY` + knob, `SLOT` tune, `BAUD`, `AUDIO`, `SUBSCRIBE` + unsolicited events)
//! - Terminal (`CMD` + `MORE`)
//! - Lists (`DTMF`, `QUICK`, `WAYPOINT`, `PAGER_NAME`)
//! - APRS (`HEARD`, `MSGS`, `MSG_SEND`, `MSG_DELETE`, `CONTACT`, `APRS` settings)
//! - Event Log (`LOG_READ`)
//! - Satellites & Clock (`SAT`, `SAT_INFO`, `CLOCK`)
//! - SSTV Pictures (`DATA_READ`, `DATA_WRITE` + `DATA_CRC`)
//! - Live Si4732 SSB Patch upload (`SSB_WRITE`)

use ferrite_console_core::answers::{baud_payload, hello_payload_lz, TextChunk};
use ferrite_console_core::aprs::{
    msg_delete_payload, msg_send_payload, parse_event, parse_heard, parse_msgs,
    subscribe_payload, Event as AprsOrLogEvent, Message as AprsMessage, Station as AprsStation,
};
use ferrite_console_core::aprs_settings;
use ferrite_console_core::audio;
use ferrite_console_core::install::{self, SSB_KNOWN};
use ferrite_console_core::keys::{self, Action};
use ferrite_console_core::library;
use ferrite_console_core::link::{data, msg, what, MAX_PAYLOAD};
use ferrite_console_core::lists::{
    self, DtmfMemory, PagerName, QuickMessage, Waypoint, CONTACT_MAX, DTMF_COUNT, PAGER_COUNT,
    QUICK_COUNT, WAYPOINT_MAX,
};
use ferrite_console_core::log::{self, Record as LogRecord};
use ferrite_console_core::records::begin_payload;
use ferrite_console_core::sats::{self, Clock as RadioClock, InfoRow as SatInfoRow, Row as SatRow};
use ferrite_console_core::settings::{self, Extras};
use ferrite_console_core::timing::{CABLE_BAUD, MORE_WAIT_MS};
use ferrite_console_core::ui::{self, Ui};
use futures::future::{select, Either};
use futures::pin_mut;
use rustplug_fw_studio::media::{
    decode_sstv_header, sstv_pixels_addr, sstv_slot_addr, sstv_write_plan, SstvHeader, SstvSlot,
    SSTV_HEADER_LEN, SSTV_RECEIVING, SSTV_ROW_BYTES, SSTV_SLOTS,
};
use serde::{Deserialize, Serialize};

use crate::client::AsyncLink;
use crate::time::sleep_ms;
use crate::transport::TransportEvent;
use crate::{LinkError, TransportKind, CLIENT_NAME};

/// APRS Contact entry (`what::CONTACT`, record 6).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactEntry {
    pub call: String,
    pub name: String,
}

impl ContactEntry {
    pub fn call_ok(call: &str) -> bool {
        let c = call.trim();
        (3..=9).contains(&c.len())
            && c.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
    }

    pub fn clean_name(name: &str) -> String {
        const SYMS: &str = "-./_#+&()'!";
        name.chars()
            .take(12)
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == ' ' || SYMS.contains(c) {
                    c
                } else {
                    '-'
                }
            })
            .collect()
    }

    pub fn to_record(&self, delete: bool) -> [u8; 23] {
        let mut r = [0u8; 23];
        let cb = self.call.trim().to_ascii_uppercase();
        let cb_bytes = cb.as_bytes();
        r[..cb_bytes.len().min(10)].copy_from_slice(&cb_bytes[..cb_bytes.len().min(10)]);
        let clean = Self::clean_name(&self.name);
        let nb = clean.as_bytes();
        r[10..10 + nb.len().min(12)].copy_from_slice(&nb[..nb.len().min(12)]);
        r[22] = if delete { 1 } else { 0 };
        r
    }

    pub fn from_record(rec: &[u8]) -> Option<Self> {
        if rec.len() < 22 {
            return None;
        }
        let call_end = rec[..10].iter().position(|&b| b == 0).unwrap_or(10);
        let name_end = rec[10..22].iter().position(|&b| b == 0).unwrap_or(12);
        let call = String::from_utf8_lossy(&rec[..call_end]).trim().to_string();
        if call.is_empty() {
            return None;
        }
        let name = String::from_utf8_lossy(&rec[10..10 + name_end]).into_owned();
        Some(Self { call, name })
    }
}

/// Snapshot of satellites, declination info, and UTC clock read from the radio.
#[derive(Clone, Debug)]
pub struct SatelliteRadioState {
    pub held: Vec<SatRow>,
    pub info: Option<SatInfoRow>,
    pub clock: Option<RadioClock>,
}

/// Unsolicited frame pushed by the radio (`EVENT` or `AUDIO_DATA`).
#[derive(Clone, Debug)]
pub enum UnsolicitedFrame {
    /// Compact BLE UI delta (`event::UI`, kind 4) payload after the kind byte.
    UiDelta(Vec<u8>),
    /// APRS / Event Log live event (`Heard`, `Message`, `MessageState`, `Log`).
    Event(AprsOrLogEvent),
    /// 12 kHz µ-law receive audio block decoded to 16-bit PCM samples.
    Audio {
        samples: Vec<i16>,
        slot: Option<u8>,
        squelch_open: bool,
        is_broadcast: bool,
        is_hf: bool,
    },
}

fn decode_unsolicited(ans: ferrite_console_core::session::Answer) -> Option<UnsolicitedFrame> {
    if ans.ty == msg::AUDIO_DATA {
        let (_, slot, flags, _) = ferrite_core::rxaudio::get(&ans.rest)?;
        let samples = audio::decode(&ans.rest);
        let slot_opt = (slot != ferrite_core::rxaudio::NO_SLOT).then_some(slot);
        let sq = (flags & ferrite_core::rxaudio::SQ_OPEN) != 0;
        let is_bcast = (flags & 2) != 0;
        let is_hf = (flags & 4) != 0;
        return Some(UnsolicitedFrame::Audio {
            samples,
            slot: slot_opt,
            squelch_open: sq,
            is_broadcast: is_bcast,
            is_hf,
        });
    }
    if ans.ty == msg::EVENT {
        let (&kind, body) = ans.rest.split_first()?;
        if kind == ferrite_core::link::event::UI {
            return Some(UnsolicitedFrame::UiDelta(body.to_vec()));
        }
        if let Some(ev) = parse_event(&ans.rest) {
            return Some(UnsolicitedFrame::Event(ev));
        }
    }
    None
}

impl AsyncLink {
    /// Drain buffered unsolicited frames and briefly peek the transport (`wait_ms`).
    pub async fn poll_unsolicited(&mut self, wait_ms: u32) -> Result<Vec<UnsolicitedFrame>, LinkError> {
        if wait_ms > 0 {
            let ev = {
                let recv_fut = self.transport.recv();
                let timer_fut = sleep_ms(wait_ms);
                pin_mut!(recv_fut);
                pin_mut!(timer_fut);
                match select(recv_fut, timer_fut).await {
                    Either::Left((ev, _)) => Some(ev),
                    Either::Right((_, _)) => None,
                }
            };
            match ev {
                Some(Some(TransportEvent::Data(bytes))) => {
                    for ans in self.session.feed(&bytes) {
                        if ans.event {
                            self.events.push_back(ans);
                        } else {
                            self.pending.push_back(ans);
                        }
                    }
                }
                Some(Some(TransportEvent::Closed(why))) => {
                    return Err(LinkError::Disconnected(why));
                }
                Some(None) => {
                    return Err(LinkError::Disconnected("Transport stream ended".into()));
                }
                None => {}
            }
        }

        let mut out = Vec::new();
        while let Some(ans) = self.events.pop_front() {
            if let Some(u) = decode_unsolicited(ans) {
                out.push(u);
            }
        }
        Ok(out)
    }

    // ---- Live View, Keys, Slot Tune, Audio & Baud ----

    /// Read the radio's current UI screen (`msg::UI` + `msg::MORE` chunks).
    /// Byte `0` = structured `List::Ui`, Byte `3` = `List::UiTexts` (structured + `t` drawn items, `LINK-19.5`).
    pub async fn read_ui(&mut self, with_items: bool) -> Result<Ui, LinkError> {
        let payload: &[u8] = if with_items { &[3] } else { &[0] };
        let first = match self.request(msg::UI, payload).await {
            Ok(ans) => ans,
            Err(LinkError::RadioStatus { .. }) if with_items => self.request(msg::UI, &[0]).await?,
            Err(e) => return Err(e),
        };
        let text = self.collect_text_chunks(first.rest).await?;
        Ok(ui::parse(&text))
    }

    async fn collect_text_chunks(&mut self, first_rest: Vec<u8>) -> Result<String, LinkError> {
        let mut full = String::new();
        let mut cur = TextChunk::parse(&first_rest).ok_or(LinkError::Malformed { what: "TextChunk" })?;
        full.push_str(&cur.text);
        let mut guard = 0usize;
        while cur.more && guard < 128 {
            guard += 1;
            if cur.working {
                sleep_ms(MORE_WAIT_MS).await;
            }
            let next = self.request(msg::MORE, &[]).await?;
            cur = TextChunk::parse(&next.rest).ok_or(LinkError::Malformed { what: "MORE" })?;
            full.push_str(&cur.text);
        }
        Ok(full)
    }

    /// Press a named keypad button (`MENU`, `BACK`, `UP`, `DOWN`, `0`..`9`, `SIDE1`, etc.) — never PTT!
    pub async fn send_key(&mut self, key_name: &str, action: Action) -> Result<(), LinkError> {
        let pay = keys::payload(key_name, action)
            .ok_or_else(|| LinkError::Transport(format!("Unknown or disallowed key {key_name:?}")))?;
        self.request(msg::KEY, &pay).await?;
        Ok(())
    }

    /// Turn the rotary channel knob (`+` clockwise, `-` counter-clockwise).
    pub async fn turn_knob(&mut self, steps: i32) -> Result<(), LinkError> {
        for pay in keys::knob_payloads(steps) {
            self.request(msg::KEY, &pay).await?;
        }
        Ok(())
    }

    /// Tune VFO slot `slot` (0=A, 1=B, 2=C) directly from Library / Live View (`LINK-33`).
    pub async fn tune_slot(
        &mut self,
        slot: u8,
        hz: u64,
        mode: &str,
        tx_tone: &str,
        rx_tone: &str,
        shift_hz: i64,
    ) -> Result<(), LinkError> {
        let pay = library::slot_tune(slot, hz, mode, tx_tone, rx_tone, shift_hz)
            .map_err(LinkError::Transport)?;
        self.request(msg::SLOT, &pay).await?;
        Ok(())
    }

    /// Switch serial cable baud rate (`115200` or `230400` for high-speed Live View / Receive Audio).
    pub async fn set_cable_baud(&mut self, rate: u32) -> Result<u32, LinkError> {
        if self.transport.kind() != TransportKind::Cable {
            return Err(LinkError::Transport("Baud rate switching applies to USB cable only.".into()));
        }
        self.request(msg::BAUD, &baud_payload(rate)).await?;
        sleep_ms(30).await;
        if let Err(e) = self.transport.set_baud(rate).await {
            let _ = self.transport.set_baud(CABLE_BAUD).await;
            return Err(e);
        }
        sleep_ms(40).await;
        // Verify link framing at the new baud rate; roll back cleanly on timeout.
        match self.request(msg::HELLO, &hello_payload_lz(CLIENT_NAME, false)).await {
            Ok(_) => {
                self.baud_rate = rate;
                Ok(rate)
            }
            Err(e) => {
                let _ = self.transport.set_baud(CABLE_BAUD).await;
                self.baud_rate = CABLE_BAUD;
                Err(e)
            }
        }
    }

    /// Start or stop 12 kHz µ-law receive audio streaming over cable (`msg::AUDIO`, `LINK-13.4`).
    pub async fn set_receive_audio(&mut self, on: bool) -> Result<u16, LinkError> {
        let ans = self.request(msg::AUDIO, &[on as u8]).await?;
        if on && ans.rest.len() >= 2 {
            Ok(u16::from_le_bytes([ans.rest[0], ans.rest[1]]))
        } else {
            Ok(12_000)
        }
    }

    /// Subscribe to live radio events (`APRS`, `UI`, `LOG`, `LINK-46`).
    pub async fn subscribe_events(
        &mut self,
        mask: u8,
        gap_100ms: u8,
        renew: bool,
        texts: bool,
    ) -> Result<(), LinkError> {
        let pay = subscribe_payload(mask, gap_100ms, renew, texts);
        self.request(msg::SUBSCRIBE, &pay).await?;
        Ok(())
    }

    // ---- Terminal (`LINE_CMDS`) ----

    /// Execute a line command over the link (`msg::CMD`, `LINK-34`).
    pub async fn send_terminal_cmd(&mut self, line: &str) -> Result<String, LinkError> {
        let ans = self.request(msg::CMD, line.trim_end_matches(['\r', '\n']).as_bytes()).await?;
        self.collect_text_chunks(ans.rest).await
    }

    // ---- Generic `WRITE_MANY` helper inside `BEGIN`..`END` ----

    pub async fn write_many_records(
        &mut self,
        what_id: u8,
        records: &[(u16, Vec<u8>)],
    ) -> Result<usize, LinkError> {
        if records.is_empty() {
            return Ok(0);
        }
        let count_u16 = records.len().min(u16::MAX as usize) as u16;
        self.request(msg::BEGIN, &begin_payload(count_u16)).await?;
        let mut written = 0usize;
        let mut write_err: Option<LinkError> = None;

        let mut idx = 0usize;
        while idx < records.len() {
            let mut frame = vec![what_id];
            let mut batch = 0usize;
            while idx + batch < records.len() {
                let (rec_i, rec) = &records[idx + batch];
                if rec.len() > 255 || frame.len() + 3 + rec.len() > MAX_PAYLOAD {
                    break;
                }
                frame.extend_from_slice(&rec_i.to_le_bytes());
                frame.push(rec.len() as u8);
                frame.extend_from_slice(rec);
                batch += 1;
            }
            if batch == 0 {
                write_err = Some(LinkError::PayloadTooLong);
                break;
            }
            if let Err(e) = self.request(msg::WRITE_MANY, &frame).await {
                write_err = Some(e);
                break;
            }
            idx += batch;
            written += batch;
        }

        let end_res = self.request(msg::END, &[]).await;
        if let Some(e) = write_err {
            return Err(e);
        }
        end_res?;
        Ok(written)
    }

    // ---- DTMF Memories, Quick Messages, Waypoints & Pager Names (`lists`) ----

    pub async fn read_dtmf(&mut self) -> Result<Vec<DtmfMemory>, LinkError> {
        let map = self.read_many(what::DTMF, 0, DTMF_COUNT, |_, _| {}).await?;
        let mut out = vec![DtmfMemory { symbols: String::new(), name: String::new() }; DTMF_COUNT as usize];
        for (i, rec) in map {
            if (i as usize) < out.len() {
                if let Some(m) = lists::dtmf_from_record(&rec) {
                    out[i as usize] = m;
                }
            }
        }
        Ok(out)
    }

    pub async fn write_dtmf(&mut self, want: &[DtmfMemory]) -> Result<Vec<DtmfMemory>, LinkError> {
        for (idx, m) in want.iter().enumerate() {
            if !m.symbols.is_empty() || !m.name.is_empty() {
                if let Some(why) = lists::check_dtmf(m) {
                    return Err(LinkError::Transport(format!("DTMF #{}: {why}", idx + 1)));
                }
            }
        }
        let recs: Vec<(u16, Vec<u8>)> = want
            .iter()
            .take(DTMF_COUNT as usize)
            .enumerate()
            .map(|(i, m)| {
                let rec = if m.symbols.is_empty() && m.name.is_empty() {
                    lists::dtmf_record(None)
                } else {
                    lists::dtmf_record(Some(m))
                };
                (i as u16, rec)
            })
            .collect();
        self.write_many_records(what::DTMF, &recs).await?;
        self.read_dtmf().await
    }

    pub async fn read_quick_messages(&mut self) -> Result<Vec<QuickMessage>, LinkError> {
        let map = self.read_many(what::QUICK, 0, QUICK_COUNT, |_, _| {}).await?;
        let factories = lists::quick_factory();
        let mut out: Vec<QuickMessage> = factories
            .into_iter()
            .map(|text| QuickMessage { own: false, text })
            .collect();
        for (i, rec) in map {
            if (i as usize) < out.len() {
                if let Some(q) = lists::quick_from_record(&rec) {
                    out[i as usize] = q;
                }
            }
        }
        Ok(out)
    }

    pub async fn write_quick_messages(&mut self, want: &[QuickMessage]) -> Result<Vec<QuickMessage>, LinkError> {
        for (idx, q) in want.iter().enumerate() {
            if let Some(why) = lists::check_quick(q) {
                return Err(LinkError::Transport(format!("Quick message #{}: {why}", idx + 1)));
            }
        }
        let recs: Vec<(u16, Vec<u8>)> = want
            .iter()
            .take(QUICK_COUNT as usize)
            .enumerate()
            .map(|(i, q)| (i as u16, lists::quick_record(q)))
            .collect();
        self.write_many_records(what::QUICK, &recs).await?;
        self.read_quick_messages().await
    }

    pub async fn read_waypoints(&mut self) -> Result<Vec<Waypoint>, LinkError> {
        let map = self.read_many(what::WAYPOINT, 0, WAYPOINT_MAX, |_, _| {}).await?;
        let mut out = Vec::new();
        for (_, rec) in map {
            if let Some(w) = lists::waypoint_from_record(&rec) {
                out.push(w);
            }
        }
        Ok(out)
    }

    pub async fn write_waypoints(
        &mut self,
        old: &[Waypoint],
        want: &[Waypoint],
    ) -> Result<Vec<Waypoint>, LinkError> {
        for w in want {
            if let Some(why) = lists::check_waypoint(w) {
                return Err(LinkError::Transport(format!("Waypoint {:?}: {why}", w.name)));
            }
        }
        let ops = lists::waypoint_writes(old, want);
        self.write_many_records(what::WAYPOINT, &ops).await?;
        self.read_waypoints().await
    }

    pub async fn read_pager_names(&mut self) -> Result<Vec<Option<PagerName>>, LinkError> {
        let map = self.read_many(what::PAGER_NAME, 0, PAGER_COUNT, |_, _| {}).await?;
        let mut out = vec![None; PAGER_COUNT as usize];
        for (i, rec) in map {
            if (i as usize) < out.len() && !rec.is_empty() {
                if let Some(p) = lists::pager_from_record(&rec) {
                    if p.capcode != 0 || !p.name.is_empty() {
                        out[i as usize] = Some(p);
                    }
                }
            }
        }
        Ok(out)
    }

    pub async fn write_pager_names(
        &mut self,
        want: &[Option<PagerName>],
    ) -> Result<Vec<Option<PagerName>>, LinkError> {
        for (idx, p) in want.iter().enumerate() {
            if let Some(n) = p {
                if let Some(why) = lists::check_pager(n) {
                    return Err(LinkError::Transport(format!("Pager name #{}: {why}", idx + 1)));
                }
            }
        }
        let recs: Vec<(u16, Vec<u8>)> = want
            .iter()
            .take(PAGER_COUNT as usize)
            .enumerate()
            .map(|(i, p)| (i as u16, lists::pager_record(p.as_ref())))
            .collect();
        self.write_many_records(what::PAGER_NAME, &recs).await?;
        self.read_pager_names().await
    }

    // ---- APRS (Heard, Messages, Contacts, APRS Settings) ----

    pub async fn read_aprs_heard(&mut self) -> Result<Vec<AprsStation>, LinkError> {
        let mut stations = Vec::new();
        let mut idx = 0u8;
        loop {
            let ans = self.request(msg::HEARD, &[idx]).await?;
            let page = parse_heard(&ans.rest).ok_or(LinkError::Malformed { what: "HEARD" })?;
            if page.stations.is_empty() {
                break;
            }
            let got = page.stations.len();
            stations.extend(page.stations);
            if stations.len() >= page.count as usize || idx.checked_add(got as u8).is_none() {
                break;
            }
            idx += got as u8;
        }
        Ok(stations)
    }

    pub async fn read_aprs_messages(&mut self) -> Result<Vec<AprsMessage>, LinkError> {
        let mut messages = Vec::new();
        let mut idx = 0u16;
        loop {
            let ans = self.request(msg::MSGS, &idx.to_le_bytes()).await?;
            let page = parse_msgs(&ans.rest).ok_or(LinkError::Malformed { what: "MSGS" })?;
            if page.messages.is_empty() {
                break;
            }
            let got = page.messages.len() as u16;
            messages.extend(page.messages);
            if messages.len() >= page.count as usize {
                break;
            }
            idx = idx.saturating_add(got);
        }
        Ok(messages)
    }

    pub async fn send_aprs_message(&mut self, to: &str, text: &str) -> Result<(), LinkError> {
        let pay = msg_send_payload(to, text).map_err(LinkError::Transport)?;
        self.request(msg::MSG_SEND, &pay).await?;
        Ok(())
    }

    pub async fn delete_aprs_message(
        &mut self,
        inbound: bool,
        peer: &str,
        text: &str,
    ) -> Result<(), LinkError> {
        let pay = msg_delete_payload(inbound, peer, text);
        self.request(msg::MSG_DELETE, &pay).await?;
        Ok(())
    }

    pub async fn read_contacts(&mut self) -> Result<Vec<ContactEntry>, LinkError> {
        let map = self.read_many(what::CONTACT, 0, CONTACT_MAX, |_, _| {}).await?;
        let mut out: Vec<ContactEntry> = map
            .into_values()
            .filter_map(|r| ContactEntry::from_record(&r))
            .collect();
        out.sort_by(|a, b| a.call.cmp(&b.call));
        Ok(out)
    }

    pub async fn write_contacts(
        &mut self,
        save: &[ContactEntry],
        delete_calls: &[String],
    ) -> Result<Vec<ContactEntry>, LinkError> {
        let mut recs: Vec<(u16, Vec<u8>)> = Vec::new();
        for c in save {
            if !ContactEntry::call_ok(&c.call) {
                return Err(LinkError::Transport(format!(
                    "Invalid callsign {:?}: must be 3-9 uppercase letters, digits, or '-'",
                    c.call
                )));
            }
            recs.push((0, c.to_record(false).to_vec()));
        }
        for call in delete_calls {
            let entry = ContactEntry { call: call.clone(), name: String::new() };
            recs.push((0, entry.to_record(true).to_vec()));
        }
        self.write_many_records(what::CONTACT, &recs).await?;
        self.read_contacts().await
    }

    pub async fn read_aprs_settings(&mut self) -> Result<(Vec<u8>, Extras), LinkError> {
        let rec = self.read_record(what::APRS, 0).await?;
        let mut ex = Extras::new();
        if (self.hello.caps & ferrite_core::link::caps::LINE_CMDS) != 0 {
            if let Ok(dump) = self.send_terminal_cmd("dump").await {
                ex = settings::extras_from_dump(&dump);
            }
        }
        Ok((rec, ex))
    }

    pub async fn write_aprs_settings(
        &mut self,
        settings_rec: &[u8],
        base_rec: &[u8],
        base_ex: &Extras,
        want_rec: &[u8],
        want_ex: &Extras,
    ) -> Result<(Vec<u8>, Extras), LinkError> {
        let p = aprs_settings::plan(settings_rec, base_rec, base_ex, want_rec, want_ex);
        if !p.problems.is_empty() {
            return Err(LinkError::PlanRefused(p.problems));
        }
        if !p.ops.is_empty() {
            self.request(msg::BEGIN, &p.begin).await?;
            let mut write_err: Option<LinkError> = None;
            'ops: for op in &p.ops {
                for pay in &op.payloads {
                    if let Err(e) = self.request(op.msg, pay).await {
                        write_err = Some(e);
                        break 'ops;
                    }
                }
            }
            let end_res = self.request(msg::END, &[]).await;
            if let Some(e) = write_err {
                return Err(e);
            }
            end_res?;
        }
        for c in &p.cmds {
            self.send_terminal_cmd(c).await?;
        }
        self.read_aprs_settings().await
    }

    // ---- Event Log (`LOG_READ`) ----

    pub async fn read_event_log(&mut self, max_records: usize) -> Result<Vec<LogRecord>, LinkError> {
        let mut all = Vec::new();
        let mut before = u32::MAX;
        while all.len() < max_records {
            let ans = self.request(msg::LOG_READ, &log::read_payload(before, 0)).await?;
            let page = log::parse_page(&ans.rest).ok_or(LinkError::Malformed { what: "LOG_READ" })?;
            if page.records.is_empty() {
                break;
            }
            before = page.records.last().map(|r| r.seq).unwrap_or(0);
            let total_held = page.held as usize;
            all.extend(page.records);
            if all.len() >= total_held || before == 0 {
                break;
            }
        }
        all.truncate(max_records);
        Ok(all)
    }

    // ---- Satellites & Clock (`SAT`, `SAT_INFO`, `CLOCK`) ----

    pub async fn read_clock(&mut self) -> Result<Option<RadioClock>, LinkError> {
        let ans = self.request(msg::CLOCK, &[]).await?;
        Ok(sats::clock_of(&ans.rest))
    }

    pub async fn set_clock(&mut self, unix_secs: u32) -> Result<(), LinkError> {
        self.request(msg::CLOCK, &unix_secs.to_le_bytes()).await?;
        Ok(())
    }

    pub async fn read_satellites(&mut self) -> Result<SatelliteRadioState, LinkError> {
        let map = self.read_many(what::SAT, 0, sats::MAX as u16, |_, _| {}).await?;
        let mut held = Vec::new();
        for (idx, rec) in map {
            if (idx as usize) < sats::MAX && !rec.is_empty() {
                if let Some(row) = sats::held(&rec) {
                    held.push(row);
                }
            }
        }
        let info_map = self.read_many(what::SAT_INFO, 0, 1, |_, _| {}).await.ok();
        let info = info_map
            .and_then(|m| m.get(&0).cloned())
            .and_then(|r| sats::info_of(&r));
        let clock = self.read_clock().await.ok().flatten();
        Ok(SatelliteRadioState { held, info, clock })
    }

    pub async fn write_satellites(
        &mut self,
        records: &[Vec<u8>],
        decl_tenths: Option<i16>,
        file_built: u32,
        now_unix: u32,
    ) -> Result<SatelliteRadioState, LinkError> {
        let _ = self.set_clock(now_unix).await;
        let mut writes: Vec<(u16, Vec<u8>)> = Vec::with_capacity(records.len() + 1);
        writes.push((ferrite_core::link::ADD, Vec::new()));
        for (i, rec) in records.iter().take(sats::MAX).enumerate() {
            writes.push((i as u16, rec.clone()));
        }
        self.write_many_records(what::SAT, &writes).await?;
        let info_rec = sats::info_record(decl_tenths, file_built, now_unix);
        self.write_many_records(what::SAT_INFO, &[(0, info_rec)]).await?;
        self.read_satellites().await
    }

    // ---- Raw SPI Flash Reads/Writes & SSTV Pictures (`DATA_READ`, `DATA_WRITE`) ----

    pub async fn data_read(&mut self, addr: u32, len: u32) -> Result<Vec<u8>, LinkError> {
        let mut out = Vec::with_capacity(len as usize);
        let mut off = 0u32;
        while off < len {
            let n = (len - off).min(data::READ_MAX as u32);
            let mut pay = Vec::with_capacity(6);
            pay.push(data::READ);
            pay.extend_from_slice(&(addr + off).to_le_bytes());
            pay.push(n as u8);
            let ans = self.request(msg::DATA_READ, &pay).await?;
            if ans.rest.len() != n as usize {
                return Err(LinkError::Malformed { what: "DATA_READ" });
            }
            out.extend_from_slice(&ans.rest);
            off += n;
        }
        Ok(out)
    }

    pub async fn data_crc(&mut self, addr: u32, len: u32) -> Result<u32, LinkError> {
        let mut pay = Vec::with_capacity(9);
        pay.push(data::CRC);
        pay.extend_from_slice(&addr.to_le_bytes());
        pay.extend_from_slice(&len.to_le_bytes());
        let ans = self.request(msg::DATA_READ, &pay).await?;
        if ans.rest.len() < 4 {
            return Err(LinkError::Malformed { what: "DATA_READ CRC" });
        }
        Ok(u32::from_le_bytes([ans.rest[0], ans.rest[1], ans.rest[2], ans.rest[3]]))
    }

    pub async fn data_write(&mut self, payload: &[u8]) -> Result<(), LinkError> {
        self.request(msg::DATA_WRITE, payload).await?;
        Ok(())
    }

    /// Read all 4 SSTV picture slots from SPI flash (`0x15D000 + k * 0x29000`).
    pub async fn read_sstv_slots(
        &mut self,
        mut on_progress: impl FnMut(&str, usize, usize),
    ) -> Result<Vec<SstvSlot>, LinkError> {
        let mut headers = Vec::with_capacity(SSTV_SLOTS);
        for k in 0..SSTV_SLOTS {
            let raw = self.data_read(sstv_slot_addr(k), SSTV_HEADER_LEN as u32).await?;
            headers.push((k, decode_sstv_header(&raw)));
        }
        let total_bytes: usize = headers
            .iter()
            .map(|(_, h)| h.as_ref().map(|hdr| hdr.rows() * SSTV_ROW_BYTES).unwrap_or(0))
            .sum();
        let mut done = 0usize;
        let mut slots = Vec::with_capacity(SSTV_SLOTS);

        for (k, header) in headers {
            let Some(hdr) = header else {
                slots.push(SstvSlot { index: k, header: None, rgb565: None, rows: 0 });
                continue;
            };
            let rows = hdr.rows();
            if rows == 0 {
                slots.push(SstvSlot { index: k, header: Some(hdr), rgb565: None, rows: 0 });
                continue;
            }
            let len = (rows * SSTV_ROW_BYTES) as u32;
            let px_addr = sstv_pixels_addr(k);
            let mut px = Vec::with_capacity(len as usize);
            let mut off = 0u32;
            while off < len {
                let n = (len - off).min(data::READ_MAX as u32);
                let chunk = self.data_read(px_addr + off, n).await?;
                px.extend_from_slice(&chunk);
                off += n;
                done += n as usize;
                on_progress("Reading SSTV pictures…", done, total_bytes.max(1));
            }
            if hdr.lines != SSTV_RECEIVING {
                let remote_crc = self.data_crc(px_addr, len).await?;
                let local_crc = ferrite_console_core::firmware::crc32(&px);
                if remote_crc != local_crc {
                    let recheck = self.data_read(sstv_slot_addr(k), SSTV_HEADER_LEN as u32).await?;
                    if decode_sstv_header(&recheck).map(|h| h.lines) != Some(SSTV_RECEIVING) {
                        return Err(LinkError::Transport(format!(
                            "SSTV slot {k} CRC mismatch ({remote_crc:08X} != {local_crc:08X}); read again."
                        )));
                    }
                }
            }
            slots.push(SstvSlot { index: k, header: Some(hdr), rgb565: Some(px), rows });
        }
        Ok(slots)
    }

    /// Write a 320x256 RGB565 SSTV picture into Slot 0 over the cable, verifying pixel CRC before writing the header.
    pub async fn write_sstv_slot(
        &mut self,
        slot: usize,
        rgb565: &[u8],
        file_name: &str,
        now_unix: u32,
        mut on_progress: impl FnMut(&str, usize, usize),
    ) -> Result<SstvSlot, LinkError> {
        if self.transport.kind() != TransportKind::Cable {
            return Err(LinkError::Transport(
                "SSTV pictures can only be written over the USB programming cable.".into(),
            ));
        }
        let hdr = SstvHeader::new_send(file_name, now_unix);
        let (body_ops, head_ops) =
            sstv_write_plan(slot, rgb565, &hdr).map_err(LinkError::Transport)?;
        let total = body_ops.len() + head_ops.len();
        let mut done = 0usize;

        for op in &body_ops {
            self.data_write(&op.payload).await?;
            done += 1;
            if done % 16 == 0 || done == body_ops.len() {
                on_progress("Writing SSTV picture pixels…", done, total);
            }
        }
        let remote_crc = self.data_crc(sstv_pixels_addr(slot), rgb565.len() as u32).await?;
        let local_crc = ferrite_console_core::firmware::crc32(rgb565);
        if remote_crc != local_crc {
            return Err(LinkError::Transport(
                "SSTV pixel readback CRC did not match; slot kept empty.".into(),
            ));
        }
        for op in &head_ops {
            self.data_write(&op.payload).await?;
            done += 1;
            on_progress("Writing SSTV header…", done, total);
        }
        let verify_raw = self.data_read(sstv_slot_addr(slot), SSTV_HEADER_LEN as u32).await?;
        if decode_sstv_header(&verify_raw).map(|h| h.name) != Some(hdr.name.clone()) {
            return Err(LinkError::Transport("SSTV header readback mismatch.".into()));
        }
        Ok(SstvSlot {
            index: slot,
            header: Some(hdr),
            rgb565: Some(rgb565.to_vec()),
            rows: 256,
        })
    }

    // ---- Live Si4732 SSB Patch Upload (`SSB_WRITE`, `LINK-73`) ----

    pub async fn write_ssb_patch_live(
        &mut self,
        patch_or_stock_btf: &[u8],
        mut on_progress: impl FnMut(&str, usize, usize),
    ) -> Result<String, LinkError> {
        let patch = install::ssb_extract(patch_or_stock_btf, true)
            .or_else(|| install::ssb_extract(patch_or_stock_btf, false))
            .unwrap_or_else(|| patch_or_stock_btf.to_vec());
        let steps = install::ssb_write_plan(&patch, &SSB_KNOWN).ok_or_else(|| {
            LinkError::Transport(
                "File does not contain the verified stock Si4732 SSB patch records.".into(),
            )
        })?;
        let total = steps.len();
        for (i, pay) in steps.iter().enumerate() {
            self.request(msg::SSB_WRITE, pay).await?;
            if i % 8 == 0 || i + 1 == total {
                on_progress("Writing Si4732 SSB patch…", i + 1, total);
            }
        }
        let info = install::ssb_describe(&patch);
        Ok(format!(
            "Installed Si4732 SSB patch ({} records, {} B) onto radio.",
            info.records, info.len
        ))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::client::ConnectState;
    use crate::sim_transport::SimAsyncTransport;

    #[tokio::test]
    async fn sim_firmware_rig_bridge_ops() {
        use crate::rigctl::RadioMode;
        use ferrite_core::link::Ptt;
        let (sim_t, _shared) = SimAsyncTransport::new_booted();
        let ConnectState::Connected(mut link) = AsyncLink::connect(Box::new(sim_t)).await.expect("connect sim") else {
            panic!("SimCore should not require a PIN on cable");
        };
        let s = link.read_rig_state().await.expect("STATE");
        assert_eq!(s.slots.len(), 3, "{s:?}");
        link.rig_set_freq(0, 146_520_000).await.expect("tune slot A");
        let s = link.read_rig_state().await.expect("STATE again");
        assert_eq!(s.slots[0].hz, 146_520_000, "{s:?}");
        link.rig_set_mode(0, RadioMode::Nfm).await.expect("mode");
        assert_eq!(link.read_rig_state().await.unwrap().slots[0].mode, "NFM");
        link.rig_set_mode(0, RadioMode::Fm).await.expect("mode back");
        // keyed with every PTT check, or refused with the radio's reason; unkey always ok
        match link.remote_ptt(Ptt::On(0)).await {
            Ok(()) => {
                eprintln!("sim keyed remote PTT");
                link.remote_ptt(Ptt::Alive).await.expect("keepalive while keyed");
                assert!(link.read_rig_state().await.unwrap().slots[0].transmitting, "slot A keyed");
            }
            Err(crate::LinkError::RadioStatus { reason, .. }) => {
                eprintln!("sim refused remote PTT: {reason}");
                assert!(!reason.is_empty());
            }
            Err(e) => panic!("PTT: {e}"),
        }
        link.remote_ptt(Ptt::Off).await.expect("unkey");
        assert!(!link.read_rig_state().await.unwrap().slots[0].transmitting);
    }

    #[tokio::test]
    async fn sim_firmware_end_to_end_all_features() {
        let (sim_t, _shared) = SimAsyncTransport::new_booted();
        let ConnectState::Connected(mut link) = AsyncLink::connect(Box::new(sim_t))
            .await
            .expect("connect to real SimCore firmware")
        else {
            panic!("SimCore should not require Bluetooth PIN on cable");
        };

        // 1. Live View UI + Keypad + Knob + Direct VFO Slot Tune
        let home_ui = link.read_ui(true).await.expect("read_ui Home");
        assert_eq!(home_ui.screen.as_ref().map(|s| s.id.as_str()), Some("Home"));
        assert!(!home_ui.cards.is_empty());

        link.send_key("MENU", Action::Short).await.expect("press MENU");
        link.turn_knob(1).await.expect("turn knob");
        let menu_ui = link.read_ui(true).await.expect("read_ui Menu");
        assert!(!menu_ui.items.is_empty() || !menu_ui.rows.is_empty());
        link.send_key("BACK", Action::Short).await.expect("press BACK");

        link.tune_slot(0, 146_520_000, "FM", "100.0", "100.0", 0)
            .await
            .expect("tune slot A");

        // 2. Settings + Custom ACARS (`acars.own.1`)
        let (base_s, base_ex) = link.read_settings().await.expect("read_settings");
        assert!(base_ex.contains_key("acars.own.1"));
        let (want_s, want_ex) =
            settings::set(&base_s, &base_ex, "acars.own.1", "131.550").expect("set acars.own.1");
        let s_out = link
            .write_settings(&base_s, &base_ex, &want_s, &want_ex, |_, _, _| {})
            .await
            .expect("write_settings with acars_own");
        assert!(s_out.verified);
        assert_eq!(s_out.readback.1.get("acars.own.1").map(String::as_str), Some("131.550"));

        // 3. DTMF Memories, Quick Messages, Waypoints, Pager Names
        let mut dtmf = link.read_dtmf().await.expect("read_dtmf");
        dtmf[0] = DtmfMemory { symbols: "*73#".into(), name: "ECHOLINK".into() };
        let dtmf_back = link.write_dtmf(&dtmf).await.expect("write_dtmf");
        assert_eq!(dtmf_back[0].symbols, "*73#");
        assert_eq!(dtmf_back[0].name, "ECHOLINK");

        let mut quick = link.read_quick_messages().await.expect("read_quick_messages");
        quick[0] = QuickMessage { own: true, text: "QSL 73 FROM RUSTPLUG".into() };
        let quick_back = link.write_quick_messages(&quick).await.expect("write_quick_messages");
        assert!(quick_back[0].own);
        assert_eq!(quick_back[0].text, "QSL 73 FROM RUSTPLUG");

        let old_wp = link.read_waypoints().await.expect("read_waypoints");
        let mut want_wp = old_wp.clone();
        want_wp.insert(
            0,
            Waypoint {
                name: "GROUSE MTN".into(),
                lat: 493_796_000,
                lon: -1_230_818_000,
                source: "link".into(),
            },
        );
        let wp_back = link.write_waypoints(&old_wp, &want_wp).await.expect("write_waypoints");
        assert!(wp_back.iter().any(|w| w.name == "GROUSE MTN"));

        let mut pnames = link.read_pager_names().await.expect("read_pager_names");
        pnames[0] = Some(PagerName { capcode: 1_234_567, name: "DISPATCH".into() });
        let pn_back = link.write_pager_names(&pnames).await.expect("write_pager_names");
        assert_eq!(pn_back[0].as_ref().map(|p| p.capcode), Some(1_234_567));

        // 4. APRS Heard, Messages, Contacts & APRS Settings
        let _heard = link.read_aprs_heard().await.expect("read_aprs_heard");
        let _msgs = link.read_aprs_messages().await.expect("read_aprs_messages");
        let contacts_back = link
            .write_contacts(
                &[ContactEntry { call: "VE7TEST-7".into(), name: "Joravar".into() }],
                &[],
            )
            .await
            .expect("write_contacts");
        assert!(contacts_back.iter().any(|c| c.call == "VE7TEST-7"));

        let (ap_rec, ap_ex) = link.read_aprs_settings().await.expect("read_aprs_settings");
        let (want_ap_rec, want_ap_ex) =
            aprs_settings::set(&s_out.readback.0, &ap_rec, &ap_ex, "retries", "2")
                .expect("set retries");
        let (ap_back, _) = link
            .write_aprs_settings(&s_out.readback.0, &ap_rec, &ap_ex, &want_ap_rec, &want_ap_ex)
            .await
            .expect("write_aprs_settings");
        assert_eq!(ap_back, want_ap_rec);

        // 5. Event Log & Terminal (`LINE_CMDS`)
        let log_recs = link.read_event_log(100).await.expect("read_event_log");
        assert!(!log_recs.is_empty());
        let help_txt = link.send_terminal_cmd("help").await.expect("terminal help");
        assert!(help_txt.contains("dump") || !help_txt.is_empty());

        // 6. Satellites & Clock
        let cat = rustplug_fw_studio::packager::sha256_hex(b"test");
        let _ = cat;
        link.set_clock(1_796_200_000).await.expect("set_clock");
        let sat_state = link.read_satellites().await.expect("read_satellites");
        assert!(sat_state.clock.is_some());

        // 7. SSTV Slot 0 Readback
        let sstv_slots = link.read_sstv_slots(|_, _, _| {}).await.expect("read_sstv_slots");
        assert_eq!(sstv_slots.len(), 4);
    }
}
