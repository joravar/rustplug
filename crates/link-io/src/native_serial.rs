//! Native USB-serial cable transport via `serialport` (no `libudev` dependency).
//!
//! Uses one dedicated I/O thread owning the port handle so reads, writes, and baud switches
//! never contend on Windows non-overlapped handles or Linux tty fds.

use std::io::{ErrorKind, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc as std_mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ferrite_console_core::timing::CABLE_BAUD;
use futures::channel::mpsc;
use futures::StreamExt;
use serialport::{DataBits, Parity, SerialPortType, StopBits};

use crate::transport::{AsyncTransport, BoxFuture, TransportEvent};
use crate::{LinkError, PortInfo, TransportKind, CABLE_USB_VIDS};

const READ_WAIT: Duration = Duration::from_millis(10);
const WRITE_WAIT: Duration = Duration::from_secs(2);

/// Enumerate likely serial ports, sorting known programming-cable chips (CH340, CP210x, FTDI, Prolific) first.
pub fn list_serial_ports() -> Result<Vec<PortInfo>, LinkError> {
    let ports = serialport::available_ports()
        .map_err(|e| LinkError::Transport(format!("Couldn't list serial ports: {e}")))?;

    let mut out: Vec<PortInfo> = ports
        .into_iter()
        .filter(|p| !p.port_name.starts_with("/dev/tty."))
        .filter(|p| !(p.port_name.starts_with("/dev/ttyS") && matches!(p.port_type, SerialPortType::Unknown)))
        .filter(|p| {
            !["Bluetooth-Incoming-Port", "debug-console", "wlan-debug"]
                .iter()
                .any(|s| p.port_name.ends_with(s))
        })
        .map(|p| {
            let (detail, is_cable_chip) = match &p.port_type {
                SerialPortType::UsbPort(u) => match CABLE_USB_VIDS.iter().find(|(vid, _)| *vid == u.vid) {
                    Some((_, chip)) => (format!("{chip} USB serial"), true),
                    None => (u.product.clone().unwrap_or_else(|| "USB serial".into()), false),
                },
                SerialPortType::BluetoothPort => ("Bluetooth".into(), false),
                SerialPortType::PciPort => ("Built-in".into(), false),
                SerialPortType::Unknown => (String::new(), false),
            };
            PortInfo { name: p.port_name, detail, is_cable_chip }
        })
        .collect();

    out.sort_by(|a, b| b.is_cable_chip.cmp(&a.is_cable_chip).then_with(|| a.name.cmp(&b.name)));
    out.dedup_by(|a, b| a.name == b.name);
    Ok(out)
}

fn format_open_error(name: &str, e: &serialport::Error) -> LinkError {
    use serialport::ErrorKind as K;
    let desc_lc = e.description.to_lowercase();
    let access_denied_win = desc_lc.contains("access is denied");
    let denied = matches!(e.kind(), K::Io(ErrorKind::PermissionDenied)) || desc_lc.contains("permission denied");
    let busy = desc_lc.contains("busy");

    if access_denied_win {
        return LinkError::Transport(format!(
            "{name} is already open in another app (such as Ferrite Console, a Chrome/Edge Web Serial tab, or CHIRP). Disconnect or close the other app and try again. ({})",
            e.description
        ));
    }

    if denied {
        #[cfg(target_os = "linux")]
        {
            return LinkError::Transport(format!(
                "Permission denied opening {name}. Add your user to the dialout (or uucp) group, then log out and back in:\n  sudo usermod -aG dialout $USER\n({})",
                e.description
            ));
        }
        #[allow(unreachable_code)]
        return LinkError::Transport(format!("Permission denied opening {name}: {}", e.description));
    }
    if busy {
        return LinkError::Transport(format!(
            "{name} is busy (another radio programmer, terminal, or ModemManager may hold it): {}",
            e.description
        ));
    }
    LinkError::Transport(format!("Couldn't open {name}: {e}"))
}

enum Cmd {
    Write(Vec<u8>, tokio::sync::oneshot::Sender<Result<(), LinkError>>),
    Baud(u32, tokio::sync::oneshot::Sender<Result<(), LinkError>>),
}

pub struct NativeSerialTransport {
    label: String,
    cmds: std_mpsc::Sender<Cmd>,
    rx: mpsc::UnboundedReceiver<TransportEvent>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl NativeSerialTransport {
    /// Open a native serial port at 115200 8N1.
    pub fn open(port_name: &str) -> Result<Self, LinkError> {
        let mut port = serialport::new(port_name, CABLE_BAUD)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .timeout(READ_WAIT)
            .open()
            .map_err(|e| format_open_error(port_name, &e))?;

        let _ = port.clear(serialport::ClearBuffer::All);

        let (cmd_tx, cmd_rx) = std_mpsc::channel::<Cmd>();
        let (ev_tx, ev_rx) = mpsc::unbounded::<TransportEvent>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let label = format!("Cable ({port_name})");

        let worker = std::thread::Builder::new()
            .name(format!("rustplug-serial-{port_name}"))
            .spawn(move || {
                let mut buf = [0u8; 4096];
                while !stop_bg.load(Ordering::Relaxed) {
                    // Drain pending commands first so writes never wait behind long reads.
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            Cmd::Write(bytes, done) => {
                                let res = write_all_timed(&mut *port, &bytes);
                                let _ = done.send(res);
                            }
                            Cmd::Baud(rate, done) => {
                                let res = port
                                    .set_baud_rate(rate)
                                    .map_err(|e| LinkError::Transport(format!("set_baud({rate}) failed: {e}")));
                                let _ = done.send(res);
                            }
                        }
                    }

                    match port.read(&mut buf) {
                        Ok(0) => {}
                        Ok(n) => {
                            if ev_tx.unbounded_send(TransportEvent::Data(buf[..n].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::Interrupted | ErrorKind::WouldBlock) => {}
                        Err(e) => {
                            if !stop_bg.load(Ordering::Relaxed) {
                                let _ = ev_tx.unbounded_send(TransportEvent::Closed(format!(
                                    "Cable disconnected or read error: {e}"
                                )));
                            }
                            break;
                        }
                    }
                }
            })
            .map_err(|e| LinkError::Transport(format!("Failed to start serial I/O thread: {e}")))?;

        Ok(Self { label, cmds: cmd_tx, rx: ev_rx, stop, worker: Some(worker) })
    }
}

fn write_all_timed(port: &mut dyn serialport::SerialPort, mut bytes: &[u8]) -> Result<(), LinkError> {
    let deadline = Instant::now() + WRITE_WAIT;
    while !bytes.is_empty() {
        match port.write(bytes) {
            Ok(0) => return Err(LinkError::Disconnected("Serial write returned 0 bytes".into())),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::Interrupted | ErrorKind::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(LinkError::Transport("Timed out writing to serial cable".into()));
                }
            }
            Err(e) => return Err(LinkError::Disconnected(format!("Serial write failed: {e}"))),
        }
    }
    let _ = port.flush();
    Ok(())
}

impl Drop for NativeSerialTransport {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl AsyncTransport for NativeSerialTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::Cable
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn write<'a>(&'a mut self, bytes: &'a [u8]) -> BoxFuture<'a, Result<(), LinkError>> {
        let data = bytes.to_vec();
        let cmds = self.cmds.clone();
        Box::pin(async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            cmds.send(Cmd::Write(data, tx))
                .map_err(|_| LinkError::Disconnected("Serial I/O thread stopped".into()))?;
            rx.await
                .map_err(|_| LinkError::Disconnected("Serial I/O thread stopped".into()))?
        })
    }

    fn recv<'a>(&'a mut self) -> BoxFuture<'a, Option<TransportEvent>> {
        Box::pin(async move { self.rx.next().await })
    }

    fn set_baud<'a>(&'a mut self, rate: u32) -> BoxFuture<'a, Result<(), LinkError>> {
        let cmds = self.cmds.clone();
        Box::pin(async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            cmds.send(Cmd::Baud(rate, tx))
                .map_err(|_| LinkError::Disconnected("Serial I/O thread stopped".into()))?;
            rx.await
                .map_err(|_| LinkError::Disconnected("Serial I/O thread stopped".into()))?
        })
    }

    fn close<'a>(&'a mut self) -> BoxFuture<'a, ()> {
        self.stop.store(true, Ordering::Relaxed);
        self.rx.close();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        Box::pin(async {})
    }
}
