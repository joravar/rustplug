//! A rigctld server backed by the SimCore radio (the real Ferrite firmware, simulated), for testing Hamlib clients
//! without hardware:
//!
//! ```text
//! cargo run -p rustplug-link-io --example rigctld_sim -- 127.0.0.1:4532 [--allow-ptt]
//! rigctl -m 2 -r 127.0.0.1:4532 f
//! ```
//!
//! It answers requests the way RustPlug's worker does: one thread owns the link, remote PTT is kept alive.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use ferrite_core::link::Ptt;
use rustplug_link_io::rigctl::{rprt, RigHandler, RigReply, RigRequest, RigctlServer};
use rustplug_link_io::sim_transport::SimAsyncTransport;
use rustplug_link_io::{AsyncLink, ConnectState};

type Job = (RigRequest, mpsc::Sender<RigReply>);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let bind = args.iter().find(|a| !a.starts_with("--")).cloned().unwrap_or_else(|| "127.0.0.1:4532".into());
    let allow_ptt = Arc::new(AtomicBool::new(args.iter().any(|a| a == "--allow-ptt")));

    let (tx, rx) = mpsc::channel::<Job>();
    let tx = std::sync::Mutex::new(tx);
    let handler: Arc<dyn RigHandler> = Arc::new(move |req| {
        let (rtx, rrx) = mpsc::channel();
        if tx.lock().unwrap().send((req, rtx)).is_err() {
            return RigReply::Err(rprt::EIO, "gone".into());
        }
        rrx.recv_timeout(Duration::from_secs(4)).unwrap_or(RigReply::Err(rprt::ETIMEOUT, "busy".into()))
    });
    let server = RigctlServer::start(&bind, handler, allow_ptt).expect("bind");
    eprintln!("rigctld (SimCore) listening on {}", server.local_addr());

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let local = tokio::task::LocalSet::new();
    local.block_on(&rt, async move {
        let (t, _sim) = SimAsyncTransport::new_booted();
        let ConnectState::Connected(mut link) = AsyncLink::connect(Box::new(t)).await.expect("connect") else {
            panic!("PIN");
        };
        let mut keyed = false;
        let mut alive = std::time::Instant::now();
        loop {
            match rx.try_recv() {
                Ok((req, reply)) => {
                    eprintln!("  {req:?}");
                    let r = match req {
                        RigRequest::State => link.read_rig_state().await.map(RigReply::State),
                        RigRequest::SetFreq { slot, hz } => link.rig_set_freq(slot, hz).await.map(|_| RigReply::Ok),
                        RigRequest::SetMode { slot, mode } => link.rig_set_mode(slot, mode).await.map(|_| RigReply::Ok),
                        RigRequest::Ptt { slot, on } => {
                            let p = if on { Ptt::On(slot) } else { Ptt::Off };
                            let r = link.remote_ptt(p).await;
                            keyed = on && r.is_ok();
                            alive = std::time::Instant::now();
                            r.map(|_| RigReply::Ok)
                        }
                    };
                    let _ = reply.send(r.unwrap_or_else(|e| RigReply::Err(rprt::EIO, e.to_string())));
                }
                Err(mpsc::TryRecvError::Empty) => tokio::time::sleep(Duration::from_millis(5)).await,
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
            if keyed && alive.elapsed() > Duration::from_millis(700) {
                alive = std::time::Instant::now();
                keyed = link.remote_ptt(Ptt::Alive).await.is_ok();
            }
        }
    });
    drop(server);
}
