//! Run the KISS-over-TCP bridge alone, for testing with a real KISS TNC or a pseudo terminal:
//!
//! ```text
//! cargo run -p rustplug-link-io --example kiss_bridge -- /dev/ttyUSB0 127.0.0.1:8001 [seconds]
//! kissutil -h 127.0.0.1 -p 8001
//! ```
//!
//! Prints the counters every second and stops after `seconds` (default: run until killed).

use std::time::{Duration, Instant};

use rustplug_link_io::kiss::KissTcpBridge;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port = args.first().expect("usage: kiss_bridge <serial-port> [bind] [seconds]");
    let bind = args.get(1).map_or("127.0.0.1:8001", String::as_str);
    let secs: Option<u64> = args.get(2).and_then(|s| s.parse().ok());
    let mut b = KissTcpBridge::start(port, ferrite_console_core::timing::CABLE_BAUD, bind).expect("start bridge");
    eprintln!("kiss bridge {port} <-> {} listening", b.local_addr());
    let t0 = Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let s = b.stats();
        eprintln!(
            "clients={} from_radio={} to_radio={}",
            s.clients, s.frames_from_radio, s.frames_to_radio
        );
        if let Some(why) = b.failure() {
            eprintln!("serial failed: {why}");
            break;
        }
        if secs.is_some_and(|n| t0.elapsed() >= Duration::from_secs(n)) {
            break;
        }
    }
    b.stop();
}
