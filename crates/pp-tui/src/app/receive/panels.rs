//! Panel and session events: tree, session list, subagent root, MCP and LSP.

use crate::{App, Level, State, WorkerEvent, editor};

impl App {
    /// Panel/session event family: it only affects local panels and snapshots; all I/O still
    /// runs in the worker.
    pub(super) fn on_panel_event(&mut self, event: WorkerEvent) -> bool {
        let mut changed = false;
        match event {
            WorkerEvent::SessionStarted(id) => {
                self.notify(Level::Normal, format!("Session: {id}"));
                self.session_id = Some(id);
                changed = true;
            }

            WorkerEvent::ContextInspected(result) => {
                if matches!(self.state, State::InspectingContext) {
                    self.state = State::Ready;
                }
                match result {
                    Ok(mut report) => {
                        if let Some(settings) = &self.cached_settings {
                            report.auto_compact = settings.auto_compact;
                            report.threshold_percent = settings.auto_compact_threshold_percent;
                        }
                        if let Some(panel) = &mut self.context_panel {
                            panel.set_report(report);
                        }
                    }
                    Err(error) => {
                        let message = format!("Failed to inspect context: {error:#}");
                        if let Some(panel) = &mut self.context_panel {
                            panel.set_error(message.clone());
                        }
                        self.notify(Level::Error, message);
                    }
                }
                changed = true;
            }

            WorkerEvent::TreeRead(result) => {
                self.state = State::Ready;
                match result {
                    Ok(view) if view.tree.nodes.is_empty() => {
                        self.tree_panel = None;
                        self.notify(Level::Normal, "No entries found in session tree.".into());
                    }
                    Ok(view) => {
                        if let Some(panel) = &mut self.tree_panel {
                            panel.set_tree(view);
                        }
                    }
                    Err(error) => {
                        self.tree_panel = None;
                        self.notify(
                            Level::Error,
                            format!("Failed to read session tree: {error:#}"),
                        );
                    }
                }
                changed = true;
            }
            WorkerEvent::TreeNavigated(result) => {
                self.state = State::Ready;
                match result {
                    Ok(navigation) => {
                        let draft = std::mem::replace(&mut self.input, editor());
                        let empty = draft.lines().iter().all(|line| line.trim().is_empty());
                        let error = self.adopt_history(navigation.replay);
                        self.input = draft;
                        if empty && let Some(text) = navigation.draft {
                            self.input.insert_str(text);
                        }
                        self.tree_panel = None;
                        self.usage = None;
                        self.token_speed.clear();
                        if let Some(error) = error {
                            self.notify(Level::Error, error);
                        }
                    }
                    Err(error) => {
                        if let Some(panel) = &mut self.tree_panel {
                            panel.pending = false;
                        }
                        self.notify(
                            Level::Error,
                            format!("Failed to navigate session tree: {error:#}"),
                        );
                    }
                }
                changed = true;
            }

            WorkerEvent::SessionDeleted(result) => {
                // Deletion still goes through the Agent worker's session lock and JSONL removal;
                // the derived index is synced only after success.
                self.state = State::Ready;
                let mut refresh = None;
                if let Some(panel) = &mut self.session_panel {
                    panel.delete_finished(result.is_ok());
                    if result.is_ok() {
                        let (request_id, cwd, query) = panel.refresh_request();
                        refresh = Some((panel.generation(), request_id, cwd, query));
                    }
                }
                match result {
                    Ok(()) => {
                        // Report the deletion first, then show index refresh errors; a failed
                        // refresh clears the stale rows.
                        self.notify(Level::Normal, "Session deleted.".into());
                        if let Some((generation, request_id, cwd, query)) = refresh
                            && !self.history_sync_and_search(generation, request_id, cwd, query)
                            && let Some(panel) = &mut self.session_panel
                        {
                            panel.fail(
                                request_id,
                                "Session was deleted, but the session list could not be refreshed; reopen /resume to retry.".into(),
                            );
                        }
                    }
                    Err(error) => {
                        self.notify(Level::Error, format!("Failed to delete session: {error:#}"))
                    }
                }
                changed = true;
            }
            WorkerEvent::SessionResumed(result) => {
                self.state = State::Ready;
                match result {
                    Ok(state) => {
                        self.session_id = Some(state.id.clone());
                        self.session_panel = None;
                        // History, cost and usage were already taken over by ExecutionPrepared;
                        // this only adds the notification.
                        self.token_speed.clear();
                        match self.resume_note.take() {
                            Some(error) => self.notify(Level::Error, error),
                            None => {
                                self.notify(Level::Normal, format!("Resumed session: {}", state.id))
                            }
                        }
                    }
                    Err(error) => {
                        // Resume failed: the list, selection and old conversation are kept so the
                        // user can pick again or cancel.
                        if let Some(panel) = &mut self.session_panel {
                            panel.restore_failed();
                        }
                        self.notify(Level::Error, format!("Failed to resume session: {error:#}"));
                    }
                }
                changed = true;
            }

            WorkerEvent::SubagentsEnsured(result) => {
                self.subagents_ensured(result);
                changed = true;
            }

            WorkerEvent::McpSnapshot(view) => {
                self.mcp_view = view;
                changed = true;
            }
            WorkerEvent::SandboxStatus(result) => {
                match result {
                    Ok((status, updated)) => {
                        self.append("Sandbox", &status.summary());
                        if updated {
                            self.notify(
                                Level::Normal,
                                format!("Sandbox mode set to {}", status.effective.as_str()),
                            );
                        }
                    }
                    Err(error) => self.notify(Level::Error, format!("{error:#}")),
                }
                changed = true;
            }
            WorkerEvent::Dumped(result) => {
                match result {
                    Ok(output) => {
                        self.append("Dump", &output.summary());
                        self.notify(Level::Normal, output.notification());
                    }
                    Err(error) => self.notify(Level::Error, format!("{error:#}")),
                }
                changed = true;
            }
            WorkerEvent::CopiedText(result) => {
                match result {
                    Ok((mode, payload, blocks)) => {
                        let chars = payload.chars().count();
                        let summary = match mode {
                            crate::commands::CopyMode::Response => {
                                format!("Copied latest response to clipboard ({chars} chars).")
                            }
                            crate::commands::CopyMode::Code => {
                                let noun = if blocks == 1 { "block" } else { "blocks" };
                                format!("Copied {blocks} code {noun} to clipboard ({chars} chars).")
                            }
                        };
                        self.start_clipboard_copy(payload, summary);
                    }
                    Err(error) => self.notify(Level::Error, format!("{error:#}")),
                }
                changed = true;
            }
            WorkerEvent::SessionRenamed { requested, result } => {
                match result {
                    Ok(Some(title)) => {
                        let message = if requested {
                            format!("Session renamed to: {title}")
                        } else {
                            format!("Session name: {title}")
                        };
                        self.append("Session", &message);
                    }
                    Ok(None) => {
                        self.append(
                            "Session",
                            "Session has no custom name. Usage: /rename <name>",
                        );
                    }
                    Err(error) => self.notify(Level::Error, format!("{error:#}")),
                }
                changed = true;
            }
            WorkerEvent::McpManaged { result, view, show } => {
                self.mcp_view = view;
                self.active_cancellation = None;
                self.secondary_status = None;
                self.state = State::Ready;
                match result {
                    Ok(()) => {
                        if show {
                            self.mcp_panel = Some(crate::mcp::Panel::list(&self.mcp_view));
                            self.menu = None;
                        } else {
                            self.notify(
                                Level::Normal,
                                "MCP state updated; use /mcp list to view".into(),
                            );
                        }
                    }
                    Err(error) => {
                        if error.is::<pp_core::cancellation::CleanupError>() {
                            self.state = State::Unavailable;
                        }
                        self.notify(Level::Error, format!("{error:#}"));
                    }
                }
                changed = true;
            }
            WorkerEvent::PluginManaged {
                result,
                registry,
                invocable_skills,
                file_commands,
                mcp_view,
                hook_listing,
                show_panel,
                keep_panel,
            } => {
                self.active_cancellation = None;
                self.secondary_status = None;
                self.state = State::Ready;
                if let Some(skills) = invocable_skills {
                    self.invocable_skills = skills;
                    self.cached_skills = None;
                }
                if let Some(cmds) = file_commands {
                    self.file_commands = cmds;
                }
                if let Some(view) = mcp_view {
                    self.mcp_view = view;
                }
                if let Some(listing) = hook_listing {
                    self.hook_listing = Ok(listing);
                }
                if keep_panel && let Some(panel) = &mut self.plugin_panel {
                    panel.apply_snapshot(&registry);
                }
                match result {
                    Ok(message) => {
                        if show_panel {
                            let tab = self
                                .pending_plugin_tab
                                .take()
                                .unwrap_or(crate::plugins::Tab::Discover);
                            let mut panel = crate::plugins::Panel::list(&registry);
                            panel.set_tab(tab);
                            self.plugin_panel = Some(panel);
                            self.menu = None;
                            if self.auto_bootstrap_official
                                && tab == crate::plugins::Tab::Discover
                                && registry.needs_official_bootstrap()
                            {
                                self.submit_plugin_panel_command(
                                    crate::commands::PluginCommand::SyncOfficial { force: false },
                                );
                            }
                        } else if keep_panel {
                            self.notify(
                                Level::Normal,
                                message
                                    .lines()
                                    .next()
                                    .unwrap_or("Plugins updated")
                                    .to_owned(),
                            );
                        } else if message.lines().count() > 1 {
                            self.append("Plugin", &message);
                            self.notify(
                                Level::Normal,
                                message
                                    .lines()
                                    .next()
                                    .unwrap_or("Plugin updated")
                                    .to_owned(),
                            );
                        } else {
                            self.notify(Level::Normal, message);
                        }
                    }
                    Err(error) => {
                        if error.is::<pp_core::cancellation::CleanupError>() {
                            self.state = State::Unavailable;
                        }
                        let msg = format!("{error:#}");
                        if show_panel && !error.is::<pp_core::cancellation::Cancelled>() {
                            let tab = self
                                .pending_plugin_tab
                                .take()
                                .unwrap_or(crate::plugins::Tab::Discover);
                            let mut panel = crate::plugins::Panel::list(&registry);
                            panel.set_tab(tab);
                            panel.set_error(msg.clone());
                            self.plugin_panel = Some(panel);
                            self.menu = None;
                        } else if keep_panel && let Some(panel) = &mut self.plugin_panel {
                            panel.set_error(msg.clone());
                        }
                        self.notify(Level::Error, msg);
                    }
                }
                changed = true;
            }
            WorkerEvent::PluginInstallPrepared {
                batch_id,
                items,
                failed,
                registry,
            } => {
                self.active_cancellation = None;
                self.secondary_status = None;
                self.state = State::Ready;
                if let Some(panel) = &mut self.plugin_panel {
                    panel.apply_snapshot(&registry);
                    panel.open_confirm_install(batch_id, items, failed);
                } else if batch_id != 0 {
                    self.submit_plugin_cancel_install(batch_id);
                }
                changed = true;
            }
            WorkerEvent::HookSaved(result) => {
                self.finish_hook_change(result);
                changed = true;
            }

            WorkerEvent::LspWarmupFailed { server, error } => {
                self.notify(
                    Level::Error,
                    format!(
                        "LSP {} unavailable: {}",
                        pp_core::text::display_text(&server),
                        pp_core::text::display_text(&error)
                    ),
                );
                changed = true;
            }
            WorkerEvent::LspPollFailed(error) => {
                self.notify(
                    Level::Error,
                    format!("LSP diagnostics: {}", pp_core::text::display_text(&error)),
                );
                changed = true;
            }
            _ => {}
        }
        changed
    }
}
