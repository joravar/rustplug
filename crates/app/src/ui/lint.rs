//! Dedicated Codeplug Linter panel with ITU Region selector, severity filters,
//! jump-to-item navigation, and one-click undoable auto-fixes.

use egui::{Color32, RichText};
use rustplug_lint::{apply_all_safe_fixes, apply_fix, FixAction, LintConfig, LintIssue, Region, Severity};

use crate::editor::EditorState;
use crate::theme::{self, Palette};

#[derive(Default)]
pub struct LintUiActions {
    pub dirty: bool,
    pub region_changed: bool,
    pub inspect_channel: Option<u16>,
    pub open_zones: bool,
    pub open_presets: bool,
    pub status: Option<String>,
}

pub struct LintUiState {
    pub config: LintConfig,
    show_errors: bool,
    show_warnings: bool,
    show_info: bool,
    search: String,
}

impl Default for LintUiState {
    fn default() -> Self {
        Self {
            config: LintConfig::default(),
            show_errors: true,
            show_warnings: true,
            show_info: true,
            search: String::new(),
        }
    }
}

impl LintUiState {
    pub fn render(
        &mut self,
        ctx: &egui::Context,
        editor: &mut EditorState,
        issues: &[LintIssue],
        p: Palette,
    ) -> LintUiActions {
        let mut actions = LintUiActions::default();

        let err_count = issues.iter().filter(|i| i.severity == Severity::Error).count();
        let warn_count = issues.iter().filter(|i| i.severity == Severity::Warning).count();
        let info_count = issues.iter().filter(|i| i.severity == Severity::Info).count();
        let safe_fix_count = issues.iter().filter(|i| i.safe_for_batch && i.fix.is_some()).count();

        let mut pending_fix: Option<FixAction> = None;
        let mut run_batch = false;

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                theme::toolbar_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.heading("Codeplug Linter");
                        ui.separator();

                        egui::ComboBox::from_id_salt("lint_region_cb")
                            .selected_text(self.config.region.label())
                            .show_ui(ui, |ui| {
                                for r in Region::ALL {
                                    if ui.selectable_value(&mut self.config.region, r, r.label()).changed() {
                                        actions.region_changed = true;
                                    }
                                }
                            });

                        ui.separator();

                        let batch_lbl = if safe_fix_count > 0 {
                            format!("Fix All Safe ({safe_fix_count})")
                        } else {
                            "Fix All Safe".into()
                        };
                        if ui
                            .add_enabled(safe_fix_count > 0, theme::primary_button(batch_lbl, p))
                            .on_hover_text(
                                "Applies non-destructive safety & hygiene fixes in one Undo step \
                                 (RX-only guardrails, Airband AM, name normalization, orphan priority/home). \
                                 Never deletes duplicate channels or empty zones automatically.",
                            )
                            .clicked()
                        {
                            run_batch = true;
                        }
                    });

                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut self.show_errors, RichText::new(format!("Errors ({err_count})")).color(p.red));
                        ui.checkbox(&mut self.show_warnings, RichText::new(format!("Warnings ({warn_count})")).color(p.amber));
                        ui.checkbox(&mut self.show_info, RichText::new(format!("Info ({info_count})")).color(p.blue));
                        ui.separator();
                        ui.add(
                            egui::TextEdit::singleline(&mut self.search)
                                .desired_width(220.0)
                                .hint_text("Filter by code or text…"),
                        );
                    });
                });
                ui.add_space(10.0);

                if issues.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.colored_label(
                            p.green,
                            "✓ Codeplug looks clean — no issues detected.",
                        );
                    });
                    return;
                }

                let q = self.search.trim().to_ascii_lowercase();
                let shown: Vec<&LintIssue> = issues
                    .iter()
                    .filter(|i| match i.severity {
                        Severity::Error => self.show_errors,
                        Severity::Warning => self.show_warnings,
                        Severity::Info => self.show_info,
                    })
                    .filter(|i| {
                        q.is_empty()
                            || i.code.to_ascii_lowercase().contains(&q)
                            || i.message.to_ascii_lowercase().contains(&q)
                    })
                    .collect();

                if shown.is_empty() {
                    ui.label("No issues match the current filters.");
                    return;
                }

                egui::ScrollArea::vertical().show(ui, |ui| {
                    for issue in shown {
                        let color = severity_color(issue.severity, p);
                        theme::toolbar_frame(p).show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(
                                    color,
                                    RichText::new(format!("{} [{}]", issue.severity.label().to_uppercase(), issue.code)).strong(),
                                );
                                ui.label(&issue.message);

                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if let Some(ch) = issue.channel {
                                        if ui.small_button(format!("Inspect #{ch}")).clicked() {
                                            actions.inspect_channel = Some(ch);
                                        }
                                    } else if issue.zone.is_some() {
                                        if ui.small_button("Open Zones").clicked() {
                                            actions.open_zones = true;
                                        }
                                    } else if issue.preset.is_some()
                                        && ui.small_button("Open Presets").clicked()
                                    {
                                        actions.open_presets = true;
                                    }

                                    if let Some(fix) = &issue.fix {
                                        if ui.small_button(fix.label()).clicked() {
                                            pending_fix = Some(fix.clone());
                                        }
                                    }
                                });
                            });
                        });
                        ui.add_space(4.0);
                    }
                });
            });

        if run_batch {
            editor.push_undo();
            let n = apply_all_safe_fixes(&mut editor.table, &mut editor.home, self.config);
            if n > 0 {
                actions.dirty = true;
                actions.status = Some(format!("Applied {n} safe fix(es) (Ctrl+Z to undo)."));
            }
        } else if let Some(fix) = pending_fix {
            let lbl = fix.label();
            editor.push_undo();
            if apply_fix(&mut editor.table, &mut editor.home, &fix) {
                actions.dirty = true;
                actions.status = Some(format!("Applied fix: {lbl} (Ctrl+Z to undo)."));
            }
        }

        actions
    }
}

pub fn severity_color(s: Severity, p: Palette) -> Color32 {
    match s {
        Severity::Error => p.red,
        Severity::Warning => p.amber,
        Severity::Info => p.blue,
    }
}
