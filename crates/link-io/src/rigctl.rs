//! A Hamlib `rigctld`-compatible network server (Hamlib's NET rigctl, rig model 2), so logging, Doppler and
//! digital-mode programs (Gpredict, WSJT-X, fldigi, CQRLOG, ...) can read and tune the radio through RustPlug.
//!
//! The protocol half is pure (parse a line, answer it against a [`RigHandler`]) and runs on every target; the TCP
//! server ([`RigctlServer`]) is native only. The handler is the app's bridge to the link session, which stays the
//! only owner of the radio connection.
//!
//! What maps to the radio (Ferrite LINK-33 `SLOT`, LINK-67 `STATE`, LINK-20 remote PTT):
//! - VFOA/VFOB/VFOC are the radio's slots A/B/C; `currVFO` is whichever slot is active on the radio.
//! - `F` puts the slot on its VFO at that frequency, keeping tones and offset; `M` sets FM, narrow FM or AM.
//! - `T 1` keys the slot only when the owner has allowed remote PTT; the radio runs every transmit check a PTT
//!   press has, and unkeys by itself if RustPlug stops sending keepalives.
//! - `l STRENGTH` is the slot's signal in dB over S9 (S9 = -93 dBm above 30 MHz, -73 dBm below); squelch closed
//!   reads as S0.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The default `rigctld` port.
pub const DEFAULT_PORT: u16 = 4532;

/// Hamlib's error codes, as `RPRT n` carries them (negated).
pub mod rprt {
    pub const OK: i32 = 0;
    pub const EINVAL: i32 = -1;
    pub const ENIMPL: i32 = -4;
    pub const ETIMEOUT: i32 = -5;
    pub const EIO: i32 = -6;
    pub const ERJCTED: i32 = -9;
    pub const ENAVAIL: i32 = -11;
    pub const EVFO: i32 = -16;
}

/// One slot as the bridge sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct RigSlot {
    pub hz: u64,
    /// The radio's mode: "FM", "NFM", "AM", "NAM", "WFM".
    pub mode: String,
    /// dBm while the squelch is open.
    pub dbm: Option<i16>,
    pub transmitting: bool,
}

/// The radio's state, from `STATE`.
#[derive(Clone, Debug, PartialEq)]
pub struct RigSnapshot {
    /// 0-2: A, B, C.
    pub active: u8,
    pub slots: Vec<RigSlot>,
}

/// The radio mode a client asked for, as `SLOT`'s mode byte takes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioMode {
    Fm,
    Nfm,
    Am,
}

impl RadioMode {
    pub fn code(self) -> u8 {
        match self {
            RadioMode::Fm => 0,
            RadioMode::Nfm => 1,
            RadioMode::Am => 2,
        }
    }
}

/// What the protocol asks of the radio.
#[derive(Clone, Debug, PartialEq)]
pub enum RigRequest {
    State,
    SetFreq { slot: u8, hz: u64 },
    SetMode { slot: u8, mode: RadioMode },
    /// Remote PTT on `slot`, or off.
    Ptt { slot: u8, on: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub enum RigReply {
    State(RigSnapshot),
    Ok,
    /// Not connected, refused by the radio, or timed out: Hamlib's code and why.
    Err(i32, String),
}

/// The app's way to the radio. Called from the server's client threads; it may block until the radio answers.
pub trait RigHandler: Send + Sync {
    fn call(&self, req: RigRequest) -> RigReply;
}

impl<F: Fn(RigRequest) -> RigReply + Send + Sync> RigHandler for F {
    fn call(&self, req: RigRequest) -> RigReply {
        self(req)
    }
}

/// `SLOT`'s payload to put `slot` on its VFO at `hz`, leaving mode, tones and offset as they are (LINK-33).
pub fn freq_payload(slot: u8, hz: u64) -> Result<Vec<u8>, String> {
    use ferrite_console_core::link::slot as f;
    let f10 = u32::try_from(hz / 10).map_err(|_| "frequency out of range".to_string())?;
    let mut p = vec![slot, f::FREQ | f::VFO];
    p.extend_from_slice(&f10.to_le_bytes());
    Ok(p)
}

/// `SLOT`'s payload to set `slot`'s mode only (LINK-33).
pub fn mode_payload(slot: u8, mode: RadioMode) -> Vec<u8> {
    use ferrite_console_core::link::slot as f;
    vec![slot, f::MODE, mode.code()]
}

/// The radio's mode as Hamlib names it, with a passband in Hz.
pub fn hamlib_mode(radio: &str) -> (&'static str, i64) {
    match radio {
        "NFM" => ("FM", 6_250),
        "AM" => ("AM", 6_000),
        "NAM" => ("AM", 3_000),
        "WFM" => ("WFM", 230_000),
        _ => ("FM", 12_500),
    }
}

/// A Hamlib mode and passband (0 normal, -1 no change) as the radio's, given what the slot is on now.
pub fn radio_mode(hamlib: &str, passband: i64, current: &str) -> Option<RadioMode> {
    match hamlib.to_ascii_uppercase().as_str() {
        "FMN" => Some(RadioMode::Nfm),
        "FM" | "PKTFM" | "C4FM" => Some(if passband > 0 && passband <= 9_000 {
            RadioMode::Nfm
        } else if passband < 0 && current == "NFM" {
            RadioMode::Nfm
        } else {
            RadioMode::Fm
        }),
        "AM" | "AMS" => Some(RadioMode::Am),
        _ => None,
    }
}

/// dBm as Hamlib's STRENGTH: dB over S9 (VHF/UHF S9 is -93 dBm, HF -73 dBm). Squelch closed: S0.
pub fn strength_db(dbm: Option<i16>, hz: u64) -> i32 {
    let s9 = if hz >= 30_000_000 { -93 } else { -73 };
    match dbm {
        Some(d) => d as i32 - s9,
        None => -54,
    }
}

/// `\dump_state`, protocol 1: what NET rigctl clients read on open to learn the rig's ranges and abilities.
pub fn dump_state() -> String {
    const MODES: &str = "0x61"; // AM | FM | WFM
    let mut s = String::new();
    s.push_str("1\n"); // protocol version
    s.push_str("2\n"); // rig model: NET rigctl
    s.push_str("0\n"); // ITU region (unused)
    // RX ranges: start end modes low_power high_power vfo ant
    for (a, b) in [(100_000.0, 30_000_000.0), (64_000_000.0, 108_000_000.0), (108_000_000.0, 520_000_000.0)] {
        s.push_str(&format!("{a:.6} {b:.6} {MODES} -1 -1 0x7 0x1\n"));
    }
    s.push_str("0 0 0 0 0 0 0\n");
    // TX ranges (the radio itself enforces the region's bands)
    for (a, b) in [(136_000_000.0, 174_000_000.0), (400_000_000.0, 520_000_000.0)] {
        s.push_str(&format!("{a:.6} {b:.6} 0x21 500 5000 0x7 0x1\n"));
    }
    s.push_str("0 0 0 0 0 0 0\n");
    // tuning steps
    for st in [2_500, 5_000, 6_250, 10_000, 12_500, 25_000] {
        s.push_str(&format!("{MODES} {st}\n"));
    }
    s.push_str("0 0\n");
    // filters
    s.push_str("0x20 12500\n0x20 6250\n0x1 6000\n0x1 3000\n0x40 230000\n0 0\n");
    s.push_str("0\n0\n0\n0\n"); // max_rit, max_xit, max_ifshift, announces
    s.push_str("0\n0\n"); // preamps, attenuators
    s.push_str("0x0\n0x0\n"); // has_get_func, has_set_func
    s.push_str("0x40000000\n0x0\n"); // has_get_level (STRENGTH), has_set_level
    s.push_str("0x0\n0x0\n"); // has_get_parm, has_set_parm
    s.push_str(
        "vfo_ops=0x0\nptt_type=0x1\ntargetable_vfo=0x3\nhas_set_vfo=1\nhas_get_vfo=1\nhas_set_freq=1\n\
         has_get_freq=1\nhas_set_conf=0\nhas_get_conf=0\nhas_power2mW=0\nhas_mW2power=0\ntimeout=3000\n\
         rig_model=2\ndone\n",
    );
    s
}

fn vfo_name(slot: u8) -> &'static str {
    ["VFOA", "VFOB", "VFOC"][slot.min(2) as usize]
}

fn vfo_slot(name: &str) -> Result<Option<u8>, ()> {
    match name.to_ascii_uppercase().as_str() {
        "VFOA" | "A" | "MAIN" | "MAINA" => Ok(Some(0)),
        "VFOB" | "B" | "SUB" | "SUBA" | "MAINB" => Ok(Some(1)),
        "VFOC" | "C" => Ok(Some(2)),
        "CURRVFO" | "VFO" | "CURR" => Ok(None),
        _ => Err(()),
    }
}

/// One client connection: its chosen VFO and whether it keyed the radio.
pub struct Session {
    /// The slot this client works on; `None` follows the radio's active slot.
    pub vfo: Option<u8>,
    /// The slot this client keyed, while keyed.
    pub keyed: Option<u8>,
    allow_ptt: Arc<AtomicBool>,
}

/// What one line came to: the answer to send, and whether the client asked to close.
pub struct Outcome {
    pub reply: String,
    pub quit: bool,
}

impl Session {
    pub fn new(allow_ptt: Arc<AtomicBool>) -> Self {
        Self { vfo: None, keyed: None, allow_ptt }
    }

    fn snapshot(&self, h: &dyn RigHandler) -> Result<RigSnapshot, (i32, String)> {
        match h.call(RigRequest::State) {
            RigReply::State(s) if s.slots.len() >= 3 => Ok(s),
            RigReply::State(_) => Err((rprt::EIO, "short state".into())),
            RigReply::Err(c, why) => Err((c, why)),
            RigReply::Ok => Err((rprt::EIO, "no state".into())),
        }
    }

    fn slot_of(&self, snap: &RigSnapshot) -> u8 {
        self.vfo.unwrap_or(snap.active).min(2)
    }

    /// The slot for a set command: the chosen VFO, else the radio's active slot (one `STATE` to learn it).
    fn target(&self, h: &dyn RigHandler) -> Result<u8, (i32, String)> {
        match self.vfo {
            Some(v) => Ok(v),
            None => Ok(self.snapshot(h)?.active.min(2)),
        }
    }

    fn done(h: &dyn RigHandler, req: RigRequest) -> Result<(), (i32, String)> {
        match h.call(req) {
            RigReply::Ok | RigReply::State(_) => Ok(()),
            RigReply::Err(c, why) => Err((c, why)),
        }
    }

    /// Unkey if this client keyed the radio (its connection ended, or the bridge stopped).
    pub fn release(&mut self, h: &dyn RigHandler) {
        if let Some(slot) = self.keyed.take() {
            let _ = h.call(RigRequest::Ptt { slot, on: false });
        }
    }

    /// Answer one command line.
    pub fn handle(&mut self, line: &str, h: &dyn RigHandler) -> Outcome {
        let line = line.trim_end_matches(['\r', '\n']).trim_start();
        if line.is_empty() {
            return Outcome { reply: String::new(), quit: false };
        }
        // Extended response: a leading '+' (newline separated) or ';' '|' ',' (that separator).
        let (ext, sep, line) = match line.chars().next() {
            Some('+') => (true, '\n', &line[1..]),
            Some(c @ (';' | '|' | ',')) => (true, c, &line[1..]),
            _ => (false, '\n', line),
        };
        let mut words = line.split_whitespace();
        let Some(cmd) = words.next() else {
            return Outcome { reply: String::new(), quit: false };
        };
        let args: Vec<&str> = words.collect();
        let long = long_name(cmd);

        // (values as (key, value), or an error code)
        let res: Result<Vec<(&'static str, String)>, (i32, String)> = match long {
            "quit" => return Outcome { reply: String::new(), quit: true },
            "get_freq" => self.snapshot(h).map(|s| {
                let slot = &s.slots[self.slot_of(&s) as usize];
                vec![("Frequency", slot.hz.to_string())]
            }),
            "set_freq" => match args.first().and_then(|a| a.parse::<f64>().ok()) {
                Some(hz) if hz.is_finite() && hz > 0.0 => self
                    .target(h)
                    .and_then(|slot| Self::done(h, RigRequest::SetFreq { slot, hz: hz.round() as u64 }))
                    .map(|_| vec![]),
                _ => Err((rprt::EINVAL, "frequency".into())),
            },
            "get_mode" => self.snapshot(h).map(|s| {
                let (m, pb) = hamlib_mode(&s.slots[self.slot_of(&s) as usize].mode);
                vec![("Mode", m.to_string()), ("Passband", pb.to_string())]
            }),
            "set_mode" => match args.first() {
                None => Err((rprt::EINVAL, "mode".into())),
                Some(m) => {
                    let pb = args.get(1).and_then(|p| p.parse::<i64>().ok()).unwrap_or(0);
                    self.snapshot(h).and_then(|s| {
                        let slot = self.slot_of(&s);
                        match radio_mode(m, pb, &s.slots[slot as usize].mode) {
                            Some(mode) => Self::done(h, RigRequest::SetMode { slot, mode }).map(|_| vec![]),
                            None => Err((rprt::ENAVAIL, format!("{m}: the radio's slots take FM, FMN or AM"))),
                        }
                    })
                }
            },
            "get_vfo" => match self.vfo {
                Some(v) => Ok(vec![("VFO", vfo_name(v).to_string())]),
                None => self.snapshot(h).map(|s| vec![("VFO", vfo_name(s.active).to_string())]),
            },
            "set_vfo" => match args.first().map(|a| vfo_slot(a)) {
                Some(Ok(v)) => {
                    self.vfo = v;
                    Ok(vec![])
                }
                _ => Err((rprt::EVFO, "VFOA, VFOB, VFOC or currVFO".into())),
            },
            "get_ptt" => self.snapshot(h).map(|s| {
                let on = s.slots[self.slot_of(&s) as usize].transmitting;
                vec![("PTT", (on as u8).to_string())]
            }),
            "set_ptt" => match args.first().and_then(|a| a.parse::<u8>().ok()) {
                Some(0) => {
                    let slot = self.keyed.take().or(self.vfo).unwrap_or(0xFF);
                    Self::done(h, RigRequest::Ptt { slot, on: false }).map(|_| vec![])
                }
                Some(_) if !self.allow_ptt.load(Ordering::Relaxed) => {
                    Err((rprt::ERJCTED, "remote PTT is off in RustPlug's Bridges page".into()))
                }
                Some(_) => {
                    let slot = self.vfo.unwrap_or(0xFF);
                    Self::done(h, RigRequest::Ptt { slot, on: true }).map(|_| {
                        self.keyed = Some(slot);
                        vec![]
                    })
                }
                None => Err((rprt::EINVAL, "PTT".into())),
            },
            "get_level" => match args.first().map(|a| a.to_ascii_uppercase()) {
                Some(l) if l == "STRENGTH" => self.snapshot(h).map(|s| {
                    let slot = &s.slots[self.slot_of(&s) as usize];
                    vec![("Level", strength_db(slot.dbm, slot.hz).to_string())]
                }),
                Some(l) if l == "?" => Ok(vec![("Levels", "STRENGTH".to_string())]),
                _ => Err((rprt::ENAVAIL, "only STRENGTH".into())),
            },
            "get_split_vfo" => Ok(vec![("Split", "0".into()), ("TX VFO", "VFOA".into())]),
            "set_split_vfo" => match args.first() {
                Some(&"0") => Ok(vec![]),
                _ => Err((rprt::ENAVAIL, "split is set per channel on the radio".into())),
            },
            "get_rit" | "get_xit" => Ok(vec![("RIT", "0".into())]),
            "get_powerstat" => Ok(vec![("Power Status", "1".into())]),
            "chk_vfo" => Ok(vec![("ChkVFO", "0".into())]),
            "get_info" => Ok(vec![("Info", "RustPlug bridge to the Radtel RT-950 Pro (Ferrite)".into())]),
            "get_lock_mode" => Ok(vec![("Locked", "0".into())]),
            "dump_state" => {
                return Outcome { reply: dump_state(), quit: false };
            }
            _ => Err((rprt::ENIMPL, format!("{cmd}: not implemented"))),
        };

        let reply = match res {
            Ok(vals) if !ext => {
                if vals.is_empty() {
                    "RPRT 0\n".to_string()
                } else {
                    vals.iter().map(|(_, v)| format!("{v}\n")).collect()
                }
            }
            Ok(vals) => {
                let mut r = format!("{long}:");
                for a in &args {
                    r.push(' ');
                    r.push_str(a);
                }
                r.push(sep);
                for (k, v) in &vals {
                    r.push_str(&format!("{k}: {v}{sep}"));
                }
                r.push_str("RPRT 0\n");
                r
            }
            Err((code, _why)) if ext => format!("{long}:{sep}RPRT {code}\n"),
            Err((code, _why)) => format!("RPRT {code}\n"),
        };
        Outcome { reply, quit: false }
    }
}

/// A command's long name, from its short letter or `\long_name`.
fn long_name(cmd: &str) -> &str {
    if let Some(l) = cmd.strip_prefix('\\') {
        return l;
    }
    match cmd {
        "f" => "get_freq",
        "F" => "set_freq",
        "m" => "get_mode",
        "M" => "set_mode",
        "v" => "get_vfo",
        "V" => "set_vfo",
        "t" => "get_ptt",
        "T" => "set_ptt",
        "l" => "get_level",
        "s" => "get_split_vfo",
        "S" => "set_split_vfo",
        "j" => "get_rit",
        "z" => "get_xit",
        "_" => "get_info",
        "q" | "Q" => "quit",
        "1" => "dump_caps",
        other => other,
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use server::RigctlServer;

#[cfg(not(target_arch = "wasm32"))]
mod server {
    use super::*;
    use std::io::{BufRead, BufReader, ErrorKind, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;
    use std::thread::JoinHandle;
    use std::time::Duration;

    /// The running server: stop it (or drop it) to close every client, unkeying any it keyed.
    pub struct RigctlServer {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        clients: Arc<AtomicUsize>,
        commands: Arc<AtomicUsize>,
        join: Option<JoinHandle<()>>,
    }

    impl RigctlServer {
        /// Listen on `bind` (e.g. `127.0.0.1:4532`).
        pub fn start(
            bind: &str,
            handler: Arc<dyn RigHandler>,
            allow_ptt: Arc<AtomicBool>,
        ) -> std::io::Result<Self> {
            let listener = TcpListener::bind(bind)?;
            listener.set_nonblocking(true)?;
            let addr = listener.local_addr()?;
            let stop = Arc::new(AtomicBool::new(false));
            let clients = Arc::new(AtomicUsize::new(0));
            let commands = Arc::new(AtomicUsize::new(0));
            let (s, c, n) = (stop.clone(), clients.clone(), commands.clone());
            let join = std::thread::Builder::new().name("rigctld".into()).spawn(move || {
                let mut workers: Vec<JoinHandle<()>> = Vec::new();
                while !s.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let (h, a, s2, c2, n2) = (handler.clone(), allow_ptt.clone(), s.clone(), c.clone(), n.clone());
                            if let Ok(j) = std::thread::Builder::new()
                                .name("rigctld-client".into())
                                .spawn(move || serve(stream, h, a, s2, c2, n2))
                            {
                                workers.push(j);
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(50)),
                        Err(_) => std::thread::sleep(Duration::from_millis(200)),
                    }
                    workers.retain(|j| !j.is_finished());
                }
                for j in workers {
                    let _ = j.join();
                }
            })?;
            Ok(Self { addr, stop, clients, commands, join: Some(join) })
        }

        pub fn local_addr(&self) -> SocketAddr {
            self.addr
        }

        pub fn clients(&self) -> usize {
            self.clients.load(Ordering::Relaxed)
        }

        pub fn commands(&self) -> usize {
            self.commands.load(Ordering::Relaxed)
        }

        pub fn stop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    impl Drop for RigctlServer {
        fn drop(&mut self) {
            self.stop();
        }
    }

    fn serve(
        stream: TcpStream,
        h: Arc<dyn RigHandler>,
        allow_ptt: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        clients: Arc<AtomicUsize>,
        commands: Arc<AtomicUsize>,
    ) {
        clients.fetch_add(1, Ordering::Relaxed);
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        let mut out = match stream.try_clone() {
            Ok(o) => o,
            Err(_) => {
                clients.fetch_sub(1, Ordering::Relaxed);
                return;
            }
        };
        let mut rd = BufReader::new(stream);
        let mut session = Session::new(allow_ptt);
        let mut buf: Vec<u8> = Vec::new();
        while !stop.load(Ordering::Relaxed) {
            match rd.read_until(b'\n', &mut buf) {
                Ok(0) => break, // closed
                Ok(_) if buf.ends_with(b"\n") => {
                    let line = String::from_utf8_lossy(&buf).into_owned();
                    buf.clear();
                    commands.fetch_add(1, Ordering::Relaxed);
                    let o = session.handle(&line, h.as_ref());
                    if !o.reply.is_empty() && out.write_all(o.reply.as_bytes()).is_err() {
                        break;
                    }
                    if o.quit {
                        break;
                    }
                }
                Ok(_) => {} // a partial line at EOF or timeout: keep reading
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => break,
            }
            if buf.len() > 4096 {
                break; // not a rigctl client
            }
        }
        session.release(h.as_ref());
        clients.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A fake radio: records requests, answers from a snapshot.
    struct Fake {
        snap: Mutex<RigSnapshot>,
        log: Mutex<Vec<RigRequest>>,
    }

    impl Fake {
        fn new() -> Arc<Self> {
            let slot = |hz: u64, mode: &str| RigSlot { hz, mode: mode.into(), dbm: None, transmitting: false };
            Arc::new(Self {
                snap: Mutex::new(RigSnapshot {
                    active: 1,
                    slots: vec![slot(146_520_000, "FM"), slot(445_000_000, "NFM"), slot(118_100_000, "AM")],
                }),
                log: Mutex::new(Vec::new()),
            })
        }
    }

    impl RigHandler for Fake {
        fn call(&self, req: RigRequest) -> RigReply {
            let mut s = self.snap.lock().unwrap();
            match &req {
                RigRequest::State => return RigReply::State(s.clone()),
                RigRequest::SetFreq { slot, hz } => s.slots[*slot as usize].hz = *hz,
                RigRequest::SetMode { slot, mode } => {
                    s.slots[*slot as usize].mode = ["FM", "NFM", "AM"][mode.code() as usize].into()
                }
                RigRequest::Ptt { slot, on } => {
                    let i = if *slot == 0xFF { s.active } else { *slot };
                    s.slots[i as usize].transmitting = *on;
                }
            }
            self.log.lock().unwrap().push(req);
            RigReply::Ok
        }
    }

    fn sess(ptt: bool) -> Session {
        Session::new(Arc::new(AtomicBool::new(ptt)))
    }

    #[test]
    fn get_and_set_freq_follow_the_active_slot() {
        let f = Fake::new();
        let mut s = sess(false);
        assert_eq!(s.handle("f\n", f.as_ref()).reply, "445000000\n");
        assert_eq!(s.handle("F 435500000\n", f.as_ref()).reply, "RPRT 0\n");
        assert_eq!(f.log.lock().unwrap()[0], RigRequest::SetFreq { slot: 1, hz: 435_500_000 });
        assert_eq!(s.handle("\\get_freq\n", f.as_ref()).reply, "435500000\n");
        assert_eq!(s.handle("V VFOA\n", f.as_ref()).reply, "RPRT 0\n");
        assert_eq!(s.handle("f\n", f.as_ref()).reply, "146520000\n");
        assert_eq!(s.handle("v\n", f.as_ref()).reply, "VFOA\n");
        assert_eq!(s.handle("F abc\n", f.as_ref()).reply, "RPRT -1\n");
    }

    #[test]
    fn modes_map_both_ways() {
        let f = Fake::new();
        let mut s = sess(false);
        assert_eq!(s.handle("m\n", f.as_ref()).reply, "FM\n6250\n", "NFM reads as narrow FM");
        assert_eq!(s.handle("M FM 0\n", f.as_ref()).reply, "RPRT 0\n");
        assert_eq!(s.handle("m\n", f.as_ref()).reply, "FM\n12500\n");
        assert_eq!(s.handle("M FMN 0\n", f.as_ref()).reply, "RPRT 0\n");
        assert_eq!(s.handle("m\n", f.as_ref()).reply, "FM\n6250\n");
        assert_eq!(s.handle("M USB 2400\n", f.as_ref()).reply, "RPRT -11\n");
        assert_eq!(radio_mode("FM", -1, "NFM"), Some(RadioMode::Nfm), "no change keeps narrow");
    }

    #[test]
    fn ptt_needs_permission_and_is_released() {
        let f = Fake::new();
        let mut s = sess(false);
        assert_eq!(s.handle("T 1\n", f.as_ref()).reply, "RPRT -9\n", "refused while remote PTT is off");
        assert!(f.log.lock().unwrap().is_empty());
        assert_eq!(s.handle("T 0\n", f.as_ref()).reply, "RPRT 0\n", "unkey always works");

        let mut s = sess(true);
        assert_eq!(s.handle("T 1\n", f.as_ref()).reply, "RPRT 0\n");
        assert_eq!(s.handle("t\n", f.as_ref()).reply, "1\n");
        s.release(f.as_ref());
        assert_eq!(f.log.lock().unwrap().last(), Some(&RigRequest::Ptt { slot: 0xFF, on: false }));
        assert_eq!(s.keyed, None);
    }

    #[test]
    fn strength_extended_and_misc() {
        let f = Fake::new();
        f.snap.lock().unwrap().slots[1].dbm = Some(-83);
        let mut s = sess(false);
        assert_eq!(s.handle("l STRENGTH\n", f.as_ref()).reply, "10\n");
        assert_eq!(s.handle("+f\n", f.as_ref()).reply, "get_freq:\nFrequency: 445000000\nRPRT 0\n");
        assert_eq!(s.handle("+\\set_freq 145000000\n", f.as_ref()).reply, "set_freq: 145000000\nRPRT 0\n");
        assert_eq!(s.handle("\\chk_vfo\n", f.as_ref()).reply, "0\n");
        assert_eq!(s.handle("\\bogus\n", f.as_ref()).reply, "RPRT -4\n");
        assert!(s.handle("q\n", f.as_ref()).quit);
        assert_eq!(strength_db(None, 145_000_000), -54);
        assert_eq!(strength_db(Some(-73), 7_000_000), 0);
    }

    #[test]
    fn dump_state_shape() {
        let d = dump_state();
        let lines: Vec<&str> = d.lines().collect();
        assert_eq!(&lines[..3], ["1", "2", "0"]);
        assert_eq!(lines.iter().filter(|l| **l == "0 0 0 0 0 0 0").count(), 2, "rx and tx range terminators");
        assert_eq!(lines.last(), Some(&"done"));
    }

    #[test]
    fn payloads() {
        use ferrite_console_core::link::slot as fl;
        let mut want = vec![2, fl::FREQ | fl::VFO];
        want.extend_from_slice(&14_550_000u32.to_le_bytes()); // 10 Hz units
        assert_eq!(freq_payload(2, 145_500_000).unwrap(), want);
        assert_eq!(mode_payload(0, RadioMode::Am), vec![0, fl::MODE, 2]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn tcp_server_round_trip_and_unkeys_on_disconnect() {
        use std::io::{BufRead, BufReader, Write};
        let f = Fake::new();
        let h: Arc<dyn RigHandler> = f.clone();
        let allow = Arc::new(AtomicBool::new(true));
        let mut srv = RigctlServer::start("127.0.0.1:0", h, allow).expect("bind");
        let mut c = std::net::TcpStream::connect(srv.local_addr()).expect("connect");
        let mut rd = BufReader::new(c.try_clone().unwrap());
        c.write_all(b"f\nT 1\n").unwrap();
        let mut a = String::new();
        rd.read_line(&mut a).unwrap();
        assert_eq!(a, "445000000\n");
        a.clear();
        rd.read_line(&mut a).unwrap();
        assert_eq!(a, "RPRT 0\n");
        drop(rd);
        drop(c);
        for _ in 0..50 {
            if matches!(f.log.lock().unwrap().last(), Some(RigRequest::Ptt { on: false, .. })) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(f.log.lock().unwrap().last(), Some(&RigRequest::Ptt { slot: 0xFF, on: false }), "unkeyed on disconnect");
        srv.stop();
    }
}
