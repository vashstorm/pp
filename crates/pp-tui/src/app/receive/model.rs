//! Model catalog and routing events: reload snapshots, switching, default saving and role
//! saving.

use crate::{App, Level, Selection, State, WorkerEvent};

impl App {
    /// Model event family; `ModelState` is marked dirty only when the revision matches.
    pub(super) fn on_model_event(&mut self, event: WorkerEvent) -> bool {
        let mut changed = false;
        match event {
            WorkerEvent::ModelsReloaded(result) => {
                self.model_refresh_pending = false;
                match result {
                    Ok(listing) => {
                        self.choices = listing.choices;
                        self.default_model_reference = Some(listing.default_reference);
                        self.favorite_models = listing.favorites;
                        self.model_usage = listing.usage;
                        self.model_roles = listing.roles;
                        self.default_think_level = listing.default_effort;
                        self.current_source = Some(listing.source);
                        self.override_selection = listing.override_selection;
                        let choices = self.choices.clone();
                        let favorites = self.favorite_models.clone();
                        let override_sel = self.override_selection.clone();
                        if let Some(panel) = self.roles_panel_mut() {
                            panel.update_choices(choices);
                            panel.update_favorites(favorites);
                            panel.update_override(override_sel);
                        }
                        self.refresh_candidates(false);
                    }
                    Err(error) => {
                        self.notify(Level::Error, format!("Could not refresh models: {error:#}"))
                    }
                }
                changed = true;
            }

            WorkerEvent::ModelSwitched(result) => {
                match result {
                    Ok((choice, level)) => {
                        self.current_model = Some(choice);
                        self.think_level = level;
                        // Capacity follows the model; wait for the snapshot that immediately
                        // follows instead of showing the old denominator.
                        self.usage = None;
                        self.token_speed.clear();
                    }
                    Err(error) => self.notify(Level::Error, format!("{error:#}")),
                }
                self.state = State::Ready;
                changed = true;
            }

            WorkerEvent::ModelState {
                revision,
                model,
                effort,
                source,
            } => {
                if revision >= self.model_revision {
                    if self
                        .current_model
                        .as_ref()
                        .is_none_or(|current| current.reference != model.reference)
                    {
                        self.usage = None;
                        self.token_speed.clear();
                    }
                    self.model_revision = revision;
                    self.current_model = Some(model.clone());
                    self.think_level = effort;
                    self.current_source = Some(source);
                    self.override_selection = match source {
                        pp_core::model::ModelSource::Override => Some(Selection {
                            reference: model.reference,
                            effort,
                        }),
                        pp_core::model::ModelSource::Default => None,
                        // Role/fallback only override the current route and leave the manual
                        // override slot untouched.
                        pp_core::model::ModelSource::Role
                        | pp_core::model::ModelSource::Fallback => self.override_selection.clone(),
                    };
                    let override_sel = self.override_selection.clone();
                    if let Some(panel) = self.roles_panel_mut() {
                        panel.update_override(override_sel);
                    }
                    if self
                        .pending_model
                        .as_ref()
                        .is_some_and(|(pending, _)| *pending <= revision)
                    {
                        self.pending_model = None;
                    }
                    if self
                        .pending_think
                        .as_ref()
                        .is_some_and(|(pending, _)| *pending > 0 && *pending <= revision)
                    {
                        self.pending_think = None;
                    }
                    changed = true;
                }
            }

            WorkerEvent::ModelRolesSaved(result) => {
                if let Some(panel) = self.roles_panel_mut() {
                    panel.busy = false;
                }
                match result {
                    Ok((roles, default, effort)) => {
                        self.model_roles = roles;
                        self.default_model_reference = Some(default);
                        self.default_think_level = effort;
                        if let Some(panel) = self.roles_panel_mut() {
                            panel.saved();
                        }
                        self.notify(Level::Normal, "Role configuration saved".into());
                    }
                    Err(error) => {
                        self.notify(Level::Error, format!("Failed to save role: {error:#}"))
                    }
                }
                self.state = State::Ready;
                changed = true;
            }

            WorkerEvent::DefaultThinkLevelSaved(result) => {
                match result {
                    Ok(level) => {
                        self.default_think_level = level;
                        self.notify(
                            Level::Normal,
                            format!(
                                "Default thinking effort saved: {} (takes effect next launch)",
                                level.label()
                            ),
                        );
                    }
                    Err(error) => self.notify(
                        Level::Error,
                        format!("Failed to save default thinking effort: {error:#}"),
                    ),
                }
                self.state = State::Ready;
                changed = true;
            }

            WorkerEvent::FavoriteModelsSaved(result) => {
                if let Some(panel) = self.roles_panel_mut() {
                    panel.busy = false;
                }
                match result {
                    Ok(favorites) => {
                        self.favorite_models = favorites;
                        let favorites = self.favorite_models.clone();
                        if let Some(panel) = self.roles_panel_mut() {
                            panel.update_favorites(favorites);
                        }
                    }
                    Err(error) => self.notify(
                        Level::Error,
                        format!("Failed to save favorite models: {error:#}"),
                    ),
                }
                self.state = State::Ready;
                changed = true;
            }

            WorkerEvent::DefaultModelSaved(result) => {
                match result {
                    Ok(reference) => {
                        self.notify(Level::Normal, format!("Default model saved: {reference}"));
                        self.default_model_reference = Some(reference);
                    }
                    Err(error) => self.notify(
                        Level::Error,
                        format!("Failed to save default model: {error:#}"),
                    ),
                }
                self.state = State::Ready;
                changed = true;
            }
            WorkerEvent::DefaultModelApplyFailed(error) => {
                self.notify(
                    Level::Error,
                    format!("Could not apply the default model: {error:#}"),
                );
                changed = true;
            }
            _ => {}
        }
        changed
    }
}
