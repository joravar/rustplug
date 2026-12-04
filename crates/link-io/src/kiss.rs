//! KISS TNC over TCP: relays the radio's KISS port (Ferrite KISS-6, MENU 0 5 8 on Cable) to network clients such
//! as Xastir, YAAC, APRSIS32, PinPoint or Direwolf's `kissutil`, on the usual KISS/TCP port 8001.
//!
//! While 0 5 8 is on Cable the radio treats every byte on the cable as KISS, so the bridge owns the serial port in
//! raw mode; a link session can still run over Bluetooth. Bytes from the radio go to every client as they come.
//! Bytes from a client are put back into whole frames first ([`Deframer`]), so two clients sending at once can't
//! interleave inside a frame.

/// Frame end.
pub const FEND: u8 = 0xC0;
/// Frame escape.
pub const FESC: u8 = 0xDB;

/// The default KISS-over-TCP port: the one Direwolf serves its own TNC on, so change it if Direwolf runs here too.
pub const DEFAULT_PORT: u16 = 8001;

/// Longest frame kept: an AX.25 frame is at most ~330 bytes; anything far longer is junk.
pub const MAX_FRAME: usize = 2048;

/// Splits a KISS byte stream into frames, still escaped, without their FENDs. Empty frames (back-to-back FENDs) are
/// skipped; bytes before the first FEND are dropped (a client joining mid-frame).
#[derive(Default)]
pub struct Deframer {
    cur: Vec<u8>,
    in_frame: bool,
}

impl Deframer {
    /// Feed bytes; returns the frames they finish.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for &b in bytes {
            if b == FEND {
                if self.in_frame && !self.cur.is_empty() {
                    out.push(std::mem::take(&mut self.cur));
                }
                self.cur.clear();
                self.in_frame = true;
            } else if self.in_frame {
                if self.cur.len() < MAX_FRAME {
                    self.cur.push(b);
                } else {
                    // runaway: drop it and wait for the next FEND
                    self.cur.clear();
                    self.in_frame = false;
                }
            }
        }
        out
    }
}

/// A frame as sent: FEND, the (still escaped) bytes, FEND.
pub fn wrap(frame: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(frame.len() + 2);
    v.push(FEND);
    v.extend_from_slice(frame);
    v.push(FEND);
    v
}

/// A KISS data frame (port 0, command 0) for raw AX.25 bytes, escaped.
pub fn encode_data(ax25: &[u8]) -> Vec<u8> {
    let mut v = vec![FEND, 0x00];
    for &b in ax25 {
        match b {
            FEND => v.extend_from_slice(&[FESC, 0xDC]),
            FESC => v.extend_from_slice(&[FESC, 0xDD]),
            _ => v.push(b),
        }
    }
    v.push(FEND);
    v
}

#[cfg(not(target_arch = "wasm32"))]
pub use bridge::{KissStats, KissTcpBridge};

#[cfg(not(target_arch = "wasm32"))]
mod bridge {
    use super::*;
    use std::io::{ErrorKind, Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    /// Counters for the UI.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct KissStats {
        pub clients: usize,
        pub frames_from_radio: usize,
        pub frames_to_radio: usize,
    }

    #[derive(Default)]
    struct Counters {
        clients: AtomicUsize,
        from_radio: AtomicUsize,
        to_radio: AtomicUsize,
    }

    type Clients = Arc<Mutex<Vec<(usize, TcpStream)>>>;

    /// The running bridge. Stop it (or drop it) to close the port and every client.
    pub struct KissTcpBridge {
        addr: SocketAddr,
        port_name: String,
        stop: Arc<AtomicBool>,
        counters: Arc<Counters>,
        /// Set when the serial side failed (the cable was pulled): why.
        failed: Arc<Mutex<Option<String>>>,
        joins: Vec<JoinHandle<()>>,
    }

    impl KissTcpBridge {
        /// Open `port_name` at `baud` for the radio's KISS TNC and listen on `bind` (e.g. `127.0.0.1:8001`).
        pub fn start(port_name: &str, baud: u32, bind: &str) -> Result<Self, String> {
            let serial = serialport::new(port_name, baud)
                .timeout(Duration::from_millis(50))
                .open()
                .map_err(|e| format!("{port_name}: {e} (disconnect RustPlug's cable link first)"))?;
            let listener = TcpListener::bind(bind).map_err(|e| format!("{bind}: {e}"))?;
            listener.set_nonblocking(true).map_err(|e| e.to_string())?;
            let addr = listener.local_addr().map_err(|e| e.to_string())?;
            let writer: Box<dyn Write + Send> = Box::new(serial.try_clone().map_err(|e| e.to_string())?);
            let writer = Arc::new(Mutex::new(writer));
            Self::run(port_name, Box::new(serial), writer, listener, addr)
        }

        /// The bridge over any byte port (the serial port, or a test's pipe).
        pub(super) fn run(
            port_name: &str,
            mut reader: Box<dyn Read + Send>,
            writer: Arc<Mutex<Box<dyn Write + Send>>>,
            listener: TcpListener,
            addr: SocketAddr,
        ) -> Result<Self, String> {
            let stop = Arc::new(AtomicBool::new(false));
            let counters = Arc::new(Counters::default());
            let failed = Arc::new(Mutex::new(None));
            let clients: Clients = Arc::new(Mutex::new(Vec::new()));
            let mut joins = Vec::new();

            // radio -> every client
            {
                let (stop, counters, failed, clients) = (stop.clone(), counters.clone(), failed.clone(), clients.clone());
                joins.push(
                    std::thread::Builder::new()
                        .name("kiss-serial".into())
                        .spawn(move || {
                            let mut buf = [0u8; 1024];
                            let mut frames = Deframer::default();
                            while !stop.load(Ordering::Relaxed) {
                                match reader.read(&mut buf) {
                                    Ok(0) => std::thread::sleep(Duration::from_millis(10)),
                                    Ok(n) => {
                                        let got = frames.push(&buf[..n]).len();
                                        counters.from_radio.fetch_add(got, Ordering::Relaxed);
                                        let mut list = clients.lock().unwrap();
                                        list.retain_mut(|(_, s)| s.write_all(&buf[..n]).is_ok());
                                        counters.clients.store(list.len(), Ordering::Relaxed);
                                    }
                                    Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
                                    Err(e) => {
                                        *failed.lock().unwrap() = Some(e.to_string());
                                        stop.store(true, Ordering::Relaxed);
                                    }
                                }
                            }
                        })
                        .map_err(|e| e.to_string())?,
                );
            }

            // accept clients; each client's frames -> the radio
            {
                let (stop, counters, clients) = (stop.clone(), counters.clone(), clients.clone());
                joins.push(
                    std::thread::Builder::new()
                        .name("kiss-accept".into())
                        .spawn(move || {
                            let mut next_id = 0usize;
                            let mut readers: Vec<JoinHandle<()>> = Vec::new();
                            while !stop.load(Ordering::Relaxed) {
                                match listener.accept() {
                                    Ok((stream, _)) => {
                                        let _ = stream.set_nodelay(true);
                                        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                                        let Ok(write_half) = stream.try_clone() else { continue };
                                        let id = next_id;
                                        next_id += 1;
                                        {
                                            let mut list = clients.lock().unwrap();
                                            list.push((id, write_half));
                                            counters.clients.store(list.len(), Ordering::Relaxed);
                                        }
                                        let (stop, counters, clients, writer) =
                                            (stop.clone(), counters.clone(), clients.clone(), writer.clone());
                                        if let Ok(j) = std::thread::Builder::new().name("kiss-client".into()).spawn(
                                            move || client_loop(id, stream, stop, counters, clients, writer),
                                        ) {
                                            readers.push(j);
                                        }
                                    }
                                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                                        std::thread::sleep(Duration::from_millis(50))
                                    }
                                    Err(_) => std::thread::sleep(Duration::from_millis(200)),
                                }
                                readers.retain(|j| !j.is_finished());
                            }
                            for j in readers {
                                let _ = j.join();
                            }
                            clients.lock().unwrap().clear();
                        })
                        .map_err(|e| e.to_string())?,
                );
            }

            Ok(Self { addr, port_name: port_name.to_string(), stop, counters, failed, joins })
        }

        pub fn local_addr(&self) -> SocketAddr {
            self.addr
        }

        pub fn port_name(&self) -> &str {
            &self.port_name
        }

        pub fn stats(&self) -> KissStats {
            KissStats {
                clients: self.counters.clients.load(Ordering::Relaxed),
                frames_from_radio: self.counters.from_radio.load(Ordering::Relaxed),
                frames_to_radio: self.counters.to_radio.load(Ordering::Relaxed),
            }
        }

        /// Why the serial side stopped, if it did.
        pub fn failure(&self) -> Option<String> {
            self.failed.lock().unwrap().clone()
        }

        pub fn stop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            for j in self.joins.drain(..) {
                let _ = j.join();
            }
        }
    }

    impl Drop for KissTcpBridge {
        fn drop(&mut self) {
            self.stop();
        }
    }

    fn client_loop(
        id: usize,
        mut stream: TcpStream,
        stop: Arc<AtomicBool>,
        counters: Arc<Counters>,
        clients: Clients,
        writer: Arc<Mutex<Box<dyn Write + Send>>>,
    ) {
        let mut buf = [0u8; 1024];
        let mut frames = Deframer::default();
        while !stop.load(Ordering::Relaxed) {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    for f in frames.push(&buf[..n]) {
                        let mut w = writer.lock().unwrap();
                        if w.write_all(&wrap(&f)).is_ok() {
                            let _ = w.flush();
                            counters.to_radio.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => break,
            }
        }
        let mut list = clients.lock().unwrap();
        list.retain(|(i, _)| *i != id);
        counters.clients.store(list.len(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deframes_across_chunks_and_skips_noise() {
        let mut d = Deframer::default();
        assert!(d.push(b"noise").is_empty(), "before the first FEND: dropped");
        let mut got = d.push(&[FEND, 0x00, 1, 2]);
        assert!(got.is_empty());
        got.extend(d.push(&[FESC, 0xDC, 3, FEND, FEND, FEND, 0x00, 9, FEND]));
        assert_eq!(got, vec![vec![0x00, 1, 2, FESC, 0xDC, 3], vec![0x00, 9]]);
    }

    #[test]
    fn runaway_frame_is_dropped() {
        let mut d = Deframer::default();
        d.push(&[FEND]);
        assert!(d.push(&vec![0x11; MAX_FRAME + 10]).is_empty());
        assert!(d.push(&[FEND]).is_empty(), "the runaway frame isn't delivered");
        assert_eq!(d.push(&[0x00, 5, FEND]), vec![vec![0x00, 5]]);
    }

    #[test]
    fn encode_escapes() {
        assert_eq!(encode_data(&[1, FEND, FESC]), vec![FEND, 0x00, 1, FESC, 0xDC, FESC, 0xDD, FEND]);
        let mut d = Deframer::default();
        assert_eq!(d.push(&encode_data(&[7])), vec![vec![0x00, 7]]);
        assert_eq!(wrap(&[0x00, 7]), encode_data(&[7]));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod bridge_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// A socket pair standing in for the serial port: `radio` is the radio's end.
    fn fake_serial() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let radio = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (port, _) = l.accept().unwrap();
        port.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        (radio, port)
    }

    fn read_some(s: &mut TcpStream, want: usize) -> Vec<u8> {
        s.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 256];
        for _ in 0..40 {
            if let Ok(n) = s.read(&mut buf) {
                got.extend_from_slice(&buf[..n]);
            }
            if got.len() >= want {
                break;
            }
        }
        got
    }

    #[test]
    fn relays_both_ways_in_whole_frames() {
        let (mut radio, port) = fake_serial();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let writer: Box<dyn Write + Send> = Box::new(port.try_clone().unwrap());
        let mut bridge =
            KissTcpBridge::run("test", Box::new(port), Arc::new(Mutex::new(writer)), listener, addr).unwrap();

        let mut client = TcpStream::connect(addr).unwrap();
        for _ in 0..50 {
            if bridge.stats().clients == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(bridge.stats().clients, 1);

        // client -> radio, sent in two pieces: arrives as one whole frame
        client.write_all(&[FEND, 0x00, 1, 2]).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        client.write_all(&[3, FEND]).unwrap();
        assert_eq!(read_some(&mut radio, 6), vec![FEND, 0x00, 1, 2, 3, FEND]);

        // radio -> client
        radio.write_all(&encode_data(&[9, 8])).unwrap();
        assert_eq!(read_some(&mut client, 5), encode_data(&[9, 8]));

        let s = bridge.stats();
        assert_eq!((s.frames_to_radio, s.frames_from_radio), (1, 1));
        bridge.stop();
    }
}
