//! Background runner and panel lifecycle for `/doctor`.
//! Diagnostics stay strictly off the TUI event loop on a short-lived OS thread.

use std::sync::mpsc;
use std::thread;

use crate::{App, Level, doctor};

impl App {
    pub(crate) fn open_doctor(&mut self) {
        self.escape_tap.reset();
        self.menu = None;
        self.file_query = None;
        self.menu_dismissed = true;
        self.doctor_panel = Some(doctor::Panel::loading());
        self.start_doctor_probe();
    }

    pub(crate) fn start_doctor_probe(&mut self) {
        if let Some(panel) = &mut self.doctor_panel {
            panel.set_loading();
        }
        let cwd = self.launch_cwd.clone();
        let config_dir = self.bootstrap.as_ref().map(|b| b.dir.clone()).or_else(|| {
            self.settings_path
                .as_ref()
                .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
        });
        let (skill_count, skill_diagnostics) = self
            .shared_skills
            .lock()
            .map(|guard| (Some(guard.entries.len()), guard.diagnostics.clone()))
            .unwrap_or((None, Vec::new()));
        let (plugin_count, plugin_enabled, plugin_diagnostics) = self
            .plugins
            .lock()
            .map(|guard| {
                let entries = guard.entries();
                (
                    Some(entries.len()),
                    Some(entries.iter().filter(|p| p.enabled).count()),
                    guard.diagnostics().to_vec(),
                )
            })
            .unwrap_or((None, None, Vec::new()));
        let (hook_count, hook_enabled, hook_error) = match &self.hook_listing {
            Ok(listing) => {
                let total: usize = listing.groups.iter().map(|g| g.entries.len()).sum();
                let enabled: usize = listing
                    .groups
                    .iter()
                    .flat_map(|g| g.entries.iter())
                    .filter(|e| e.enabled)
                    .count();
                (Some(total), Some(enabled), None)
            }
            Err(err) => (None, None, Some(err.clone())),
        };
        let lsp_registry = self.doctor_lsp_registry.clone();
        let runtime = pp_runtime::doctor::RuntimeContext {
            model_count: if self.unavailable.is_some() {
                None
            } else {
                Some(self.choices.len())
            },
            current_model: self.current_model.as_ref().map(|m| m.reference.clone()),
            effort: Some(self.think_level.as_str().to_owned()),
            model_error: self.unavailable.clone(),
            sandbox_status: self.unavailable.is_none().then(|| self.sandbox.status()),
            permission_mode: self.permission_mode,
            mcp_view: (!self.mcp_view.entries.is_empty() || !self.mcp_view.diagnostics.is_empty())
                .then(|| self.mcp_view.clone()),
            lsp_summary: None,
            skill_count,
            skill_diagnostics,
            plugin_count,
            plugin_enabled,
            plugin_diagnostics,
            hook_count,
            hook_enabled,
            hook_error,
            configured_editor: self.external_editor.clone(),
        };
        let (tx, rx) = mpsc::channel();
        self.doctor_reply = Some(rx);
        let spawned = thread::Builder::new()
            .name("pp-doctor".into())
            .spawn(move || {
                let mut runtime = runtime;
                runtime.lsp_summary = lsp_registry.map(|reg| reg.discovery_summary());
                let report = pp_runtime::doctor::collect(pp_runtime::doctor::Input {
                    cwd: &cwd,
                    config_dir: config_dir.as_deref(),
                    runtime: Some(&runtime),
                });
                let _ = tx.send(report);
            });
        if let Err(err) = spawned {
            self.doctor_reply = None;
            self.doctor_panel = None;
            self.notify(Level::Error, format!("Cannot start diagnostics: {err}"));
        }
    }

    pub(crate) fn receive_doctor(&mut self) -> bool {
        let Some(rx) = &self.doctor_reply else {
            return false;
        };
        match rx.try_recv() {
            Ok(report) => {
                self.doctor_reply = None;
                if let Some(panel) = &mut self.doctor_panel {
                    panel.set_report(report);
                }
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.doctor_reply = None;
                if self.doctor_panel.is_some() {
                    self.doctor_panel = None;
                    self.show_toast(Level::Warning, "Diagnostics worker exited unexpectedly.");
                }
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }

    pub(crate) fn close_doctor(&mut self) {
        self.doctor_panel = None;
        self.doctor_reply = None;
        self.menu_dismissed = true;
    }

    pub(crate) fn copy_doctor_report(&mut self) {
        let Some(text) = self
            .doctor_panel
            .as_ref()
            .and_then(doctor::Panel::report)
            .map(|report| report.format_text(false))
        else {
            return;
        };
        self.start_clipboard_copy(text, "Copied doctor report to clipboard.".into());
    }
}
