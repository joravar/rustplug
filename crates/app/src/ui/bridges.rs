//! Bridges: let other programs use the radio through RustPlug (desktop only).
//!
//! - **rigctld (Hamlib NET rigctl)**: frequency, mode, VFO, S-meter and (only when allowed) PTT over TCP, through
//!   the connected link session ([`rustplug_link_io::rigctl`]).
//! - **KISS TNC over TCP**: the radio's KISS port on the cable relayed to APRS programs
//!   ([`rustplug_link_io::kiss`]).
// In the browser the page only says to use the desktop app; the bridge state is compiled but unused there.
#![cfg_attr(target_arch = "wasm32", allow(dead_code, unused_imports))]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use egui::RichText;

use crate::theme::{self, Palette};
use crate::worker::{ConnectedInfo, WorkerCmd};

/// What the page needs from the app this frame.
pub struct BridgesCtx<'a> {
    pub connected: Option<&'a ConnectedInfo>,
    /// The serial ports the app knows (native only; empty in the browser).
    pub ports: Vec<String>,
    pub worker_tx: futures::channel::mpsc::UnboundedSender<WorkerCmd>,
}

pub struct BridgesUiState {
    pub rig_bind: String,
    allow_ptt_ui: bool,
    allow_ptt: Arc<AtomicBool>,
    /// A rigctld client has the radio keyed (from the worker).
    pub rig_keyed: bool,
    #[cfg(not(target_arch = "wasm32"))]
    rig: Option<rustplug_link_io::rigctl::RigctlServer>,

    pub kiss_port: String,
    pub kiss_bind: String,
    #[cfg(not(target_arch = "wasm32"))]
    kiss: Option<rustplug_link_io::kiss::KissTcpBridge>,

    error: Option<String>,
}

impl Default for BridgesUiState {
    fn default() -> Self {
        Self {
            rig_bind: format!("127.0.0.1:{}", rustplug_link_io::rigctl::DEFAULT_PORT),
            allow_ptt_ui: false,
            allow_ptt: Arc::new(AtomicBool::new(false)),
            rig_keyed: false,
            #[cfg(not(target_arch = "wasm32"))]
            rig: None,
            kiss_port: String::new(),
            kiss_bind: format!("127.0.0.1:{}", rustplug_link_io::kiss::DEFAULT_PORT),
            #[cfg(not(target_arch = "wasm32"))]
            kiss: None,
            error: None,
        }
    }
}

/// Whether `bind` listens beyond this computer.
fn is_exposed(bind: &str) -> bool {
    let host = bind.rsplit_once(':').map_or(bind, |(h, _)| h).trim_matches(['[', ']']);
    !(host == "localhost" || host.starts_with("127.") || host == "::1")
}

impl BridgesUiState {
    /// A short line for the sidebar or status: what is running.
    pub fn running(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.rig.is_some() as usize + self.kiss.is_some() as usize
        }
        #[cfg(target_arch = "wasm32")]
        {
            0
        }
    }

    pub fn render(&mut self, ctx: &egui::Context, b: BridgesCtx<'_>, p: Palette) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.heading("Bridges");
                    ui.label(
                        RichText::new("Let other programs on this computer use the radio through RustPlug.").color(p.sub),
                    );
                    if let Some(e) = &self.error {
                        ui.add_space(6.0);
                        ui.colored_label(p.red, format!("⚠ {e}"));
                    }
                    ui.add_space(12.0);

                    #[cfg(target_arch = "wasm32")]
                    {
                        let _ = &b;
                        ui.colored_label(
                            p.amber,
                            "Bridges open network ports, which a browser can't do: use the desktop app.",
                        );
                    }

                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        self.render_rigctld(ui, &b, p);
                        ui.add_space(14.0);
                        self.render_kiss(ui, &b, p);
                    }
                });
            });
        #[cfg(not(target_arch = "wasm32"))]
        if self.rig.as_ref().is_some_and(|s| s.clients() > 0) || self.kiss.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn render_rigctld(&mut self, ui: &mut egui::Ui, b: &BridgesCtx<'_>, p: Palette) {
        use rustplug_link_io::rigctl::{rprt, RigHandler, RigReply, RigctlServer};

        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.strong("Hamlib rigctld");
                match &self.rig {
                    Some(s) => {
                        theme::status_dot(ui, p.green);
                        ui.label(format!(
                            "Listening on {} · {} client(s) · {} commands",
                            s.local_addr(),
                            s.clients(),
                            s.commands()
                        ));
                    }
                    None => {
                        theme::status_dot(ui, p.dim);
                        ui.label(RichText::new("Stopped").color(p.sub));
                    }
                }
                if self.rig_keyed {
                    ui.label(RichText::new("● TRANSMITTING").strong().color(p.red));
                }
            });
            ui.label(
                RichText::new(
                    "For Gpredict (Doppler), WSJT-X, fldigi, CQRLOG and other Hamlib programs: choose rig \
                     \"Hamlib NET rigctl\" (model 2) at this address. VFOA/B/C are slots A/B/C; currVFO is the \
                     active slot. Modes: FM, narrow FM (FMN) and AM; set the program's mode control to None for \
                     SSB/data modes.",
                )
                .color(p.sub),
            );
            ui.add_space(6.0);

            let running = self.rig.is_some();
            ui.horizontal(|ui| {
                ui.label("Address:");
                ui.add_enabled(!running, egui::TextEdit::singleline(&mut self.rig_bind).desired_width(170.0));
                if running {
                    if ui.button("Stop").clicked() {
                        if let Some(mut s) = self.rig.take() {
                            s.stop(); // each client unkeys what it keyed
                        }
                    }
                } else if ui
                    .add_enabled(b.connected.is_some(), theme::primary_button("Start rigctld", p))
                    .on_disabled_hover_text("Connect to the radio first")
                    .clicked()
                {
                    let tx = b.worker_tx.clone();
                    let handler: Arc<dyn RigHandler> = Arc::new(move |req| {
                        let (rtx, rrx) = std::sync::mpsc::channel();
                        if tx.unbounded_send(WorkerCmd::Rig { req, reply: rtx }).is_err() {
                            return RigReply::Err(rprt::EIO, "RustPlug is closing".into());
                        }
                        rrx.recv_timeout(std::time::Duration::from_secs(4))
                            .unwrap_or(RigReply::Err(rprt::ETIMEOUT, "the radio is busy".into()))
                    });
                    match RigctlServer::start(self.rig_bind.trim(), handler, self.allow_ptt.clone()) {
                        Ok(s) => {
                            self.rig = Some(s);
                            self.error = None;
                        }
                        Err(e) => self.error = Some(format!("rigctld on {}: {e}", self.rig_bind.trim())),
                    }
                }
            });
            if is_exposed(&self.rig_bind) {
                ui.colored_label(
                    p.amber,
                    "This address is reachable from other computers: anyone on the network could tune the radio.",
                );
            }

            ui.add_space(4.0);
            let was = self.allow_ptt_ui;
            ui.checkbox(&mut self.allow_ptt_ui, "Allow rigctld programs to transmit (remote PTT)").on_hover_text(
                "Off: PTT requests are refused (RPRT -9). On: a program's PTT keys the radio with every check a PTT \
                 press has (region, licence, battery, Dry TX). The radio unkeys by itself if RustPlug stops, and \
                 RustPlug unkeys when the program disconnects or the bridge stops.",
            );
            if was != self.allow_ptt_ui {
                self.allow_ptt.store(self.allow_ptt_ui, Ordering::Relaxed);
                if !self.allow_ptt_ui && self.rig_keyed {
                    // taken back mid-transmission: unkey now
                    let (rtx, _rrx) = std::sync::mpsc::channel();
                    let _ = b.worker_tx.unbounded_send(WorkerCmd::Rig {
                        req: rustplug_link_io::rigctl::RigRequest::Ptt { slot: 0xFF, on: false },
                        reply: rtx,
                    });
                }
            }
            if self.allow_ptt_ui {
                ui.colored_label(
                    p.amber,
                    "Programs can transmit. You are responsible for every transmission: stay licensed and in band.",
                );
            }
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn render_kiss(&mut self, ui: &mut egui::Ui, b: &BridgesCtx<'_>, p: Palette) {
        use rustplug_link_io::kiss::KissTcpBridge;

        if let Some(why) = self.kiss.as_ref().and_then(|k| k.failure()) {
            self.kiss = None;
            self.error = Some(format!("KISS bridge stopped: {why}"));
        }

        theme::card_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.strong("KISS TNC over TCP");
                match &self.kiss {
                    Some(k) => {
                        let s = k.stats();
                        theme::status_dot(ui, p.green);
                        ui.label(format!(
                            "{} → {} · {} client(s) · {} frames heard · {} frames sent",
                            k.port_name(),
                            k.local_addr(),
                            s.clients,
                            s.frames_from_radio,
                            s.frames_to_radio
                        ));
                    }
                    None => {
                        theme::status_dot(ui, p.dim);
                        ui.label(RichText::new("Stopped").color(p.sub));
                    }
                }
            });
            ui.label(
                RichText::new(
                    "For KISS-over-TCP clients: Xastir, YAAC, APRSIS32, PinPoint or Direwolf's kissutil. If \
                     Direwolf itself runs on this computer it already uses port 8001, so pick another. On the radio \
                     set MENU 0 5 8 \
                     (KISS port) to Cable: the cable then carries only KISS, so RustPlug's own cable connection \
                     must be closed. You can stay connected over Bluetooth meanwhile.",
                )
                .color(p.sub),
            );
            ui.add_space(6.0);

            let running = self.kiss.is_some();
            let cable_in_use = b.connected.is_some_and(|c| c.kind == rustplug_link_io::TransportKind::Cable);
            ui.horizontal(|ui| {
                ui.label("Cable port:");
                ui.add_enabled_ui(!running, |ui| {
                    egui::ComboBox::from_id_salt("kiss_port")
                        .selected_text(if self.kiss_port.is_empty() { "Choose…" } else { &self.kiss_port })
                        .show_ui(ui, |ui| {
                            for name in &b.ports {
                                ui.selectable_value(&mut self.kiss_port, name.clone(), name);
                            }
                        });
                });
                ui.label("Address:");
                ui.add_enabled(!running, egui::TextEdit::singleline(&mut self.kiss_bind).desired_width(170.0));
                if running {
                    if ui.button("Stop").clicked() {
                        if let Some(mut k) = self.kiss.take() {
                            k.stop();
                        }
                    }
                } else if ui
                    .add_enabled(
                        !self.kiss_port.is_empty() && !cable_in_use,
                        theme::primary_button("Start KISS bridge", p),
                    )
                    .on_disabled_hover_text(if cable_in_use {
                        "Disconnect RustPlug's cable connection first: KISS needs the port to itself"
                    } else {
                        "Choose the cable's port"
                    })
                    .clicked()
                {
                    match KissTcpBridge::start(
                        &self.kiss_port,
                        ferrite_console_core::timing::CABLE_BAUD,
                        self.kiss_bind.trim(),
                    ) {
                        Ok(k) => {
                            self.kiss = Some(k);
                            self.error = None;
                        }
                        Err(e) => self.error = Some(format!("KISS bridge: {e}")),
                    }
                }
            });
            if is_exposed(&self.kiss_bind) {
                ui.colored_label(
                    p.amber,
                    "This address is reachable from other computers: anyone on the network could transmit packets.",
                );
            }
            ui.label(
                RichText::new(
                    "Frames sent here go out over the air as the radio's KISS TNC sends them (APRS slot C).",
                )
                .color(p.sub)
                .small(),
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::is_exposed;

    #[test]
    fn exposure() {
        assert!(!is_exposed("127.0.0.1:4532"));
        assert!(!is_exposed("localhost:4532"));
        assert!(!is_exposed("[::1]:4532"));
        assert!(is_exposed("0.0.0.0:4532"));
        assert!(is_exposed("192.168.1.5:8001"));
    }
}
