//! Interactive Link Command Terminal (`msg::CMD` + `msg::MORE`, `LINK-34`, `caps::LINE_CMDS`):
//! Runs firmware line commands (`help`, `info`, `slot`, `ui`, `dump`, `gps`, `aprs`, `set`, etc.)
//! with command history (`▲`/`▼`), quick command chips, and log export.

use egui::{CornerRadius, Frame, Margin, Stroke};

use crate::theme::{self, Palette};
use crate::worker::ConnectedInfo;

#[derive(Default)]
pub struct TerminalUiActions {
    pub send_cmd: Option<String>,
    pub save_log: Option<(String, String)>,
}

pub struct TerminalUiState {
    pub scrollback: String,
    pub input: String,
    pub history: Vec<String>,
    pub history_pos: Option<usize>,
}

impl Default for TerminalUiState {
    fn default() -> Self {
        Self {
            scrollback: String::from(
                "# Ferrite Link Command Terminal (msg::CMD)\n# Available on bench, bringup, and simulator builds with caps::LINE_CMDS.\n",
            ),
            input: String::new(),
            history: Vec::new(),
            history_pos: None,
        }
    }
}

impl TerminalUiState {
    pub fn append_exchange(&mut self, cmd: &str, output: &str) {
        self.scrollback.push_str(&format!("> {cmd}\n{output}"));
        if !output.ends_with('\n') {
            self.scrollback.push('\n');
        }
        if self.scrollback.len() > 256_000 {
            let drain = self.scrollback.len() - 192_000;
            self.scrollback.drain(..drain);
        }
    }

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        connected: Option<&ConnectedInfo>,
        busy: bool,
        p: Palette,
    ) -> TerminalUiActions {
        let mut actions = TerminalUiActions::default();
        let is_conn = connected.is_some();
        let has_line_cmds = connected
            .map(|c| (c.caps & ferrite_core::link::caps::LINE_CMDS) != 0)
            .unwrap_or(false);

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                theme::toolbar_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("Terminal (LINE_CMDS)");
                        for quick in ["help", "ver", "slot", "ui", "gps", "aprs", "dump"] {
                            if ui
                                .add_enabled(is_conn && !busy, egui::Button::new(quick).small())
                                .clicked()
                            {
                                actions.send_cmd = Some(quick.into());
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Clear").clicked() {
                                self.scrollback.clear();
                            }
                            if ui.small_button("Save Log…").clicked() {
                                actions.save_log =
                                    Some(("rt950pro-terminal.txt".into(), self.scrollback.clone()));
                            }
                        });
                    });
                });

                if is_conn && !has_line_cmds {
                    ui.add_space(6.0);
                    ui.colored_label(
                        p.amber,
                        "Note: Connected radio reports standard user build (caps::LINE_CMDS = 0); line commands are enabled on Simulator, tx-bench, and bringup builds.",
                    );
                }

                ui.add_space(8.0);

                // Command input bar at bottom
                egui::TopBottomPanel::bottom("terminal_input_bar")
                    .frame(Frame::new().fill(p.surface).inner_margin(Margin::symmetric(12, 8)))
                    .show_inside(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.monospace(">");
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.input)
                                    .desired_width(ui.available_width() - 90.0)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text("Type a firmware command (help, info, slot, set 0 7 1 Dark…)"),
                            );

                            if resp.has_focus() {
                                if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) && !self.history.is_empty() {
                                    let next = match self.history_pos {
                                        Some(idx) => idx.saturating_sub(1),
                                        None => self.history.len() - 1,
                                    };
                                    self.history_pos = Some(next);
                                    self.input = self.history[next].clone();
                                } else if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                                    if let Some(idx) = self.history_pos {
                                        if idx + 1 < self.history.len() {
                                            self.history_pos = Some(idx + 1);
                                            self.input = self.history[idx + 1].clone();
                                        } else {
                                            self.history_pos = None;
                                            self.input.clear();
                                        }
                                    }
                                }
                            }

                            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if (ui
                                .add_enabled(is_conn && !busy, theme::primary_button("Send", p))
                                .clicked()
                                || enter)
                                && !self.input.trim().is_empty()
                            {
                                let line = self.input.trim().to_string();
                                self.history.push(line.clone());
                                self.history_pos = None;
                                self.input.clear();
                                actions.send_cmd = Some(line);
                                resp.request_focus();
                            }
                        });
                    });

                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0_f32, p.line))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .stick_to_bottom(true)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.scrollback.as_str())
                                        .font(egui::TextStyle::Monospace)
                                        .desired_width(f32::INFINITY),
                                );
                            });
                    });
            });

        actions
    }
}
