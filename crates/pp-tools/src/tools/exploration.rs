//! Tool-side intents. Only the runtime owns native message snapshots.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct State {
    enabled: bool,
    active: std::cell::Cell<bool>,
    pending: RefCell<Option<ExplorationRequest>>,
    paths: RefCell<BTreeSet<PathBuf>>,
    external: std::cell::Cell<bool>,
    answers: RefCell<Vec<String>>,
}
pub enum ExplorationRequest {
    Checkpoint(String),
    Rewind(String),
}

pub(super) fn definitions() -> [FunctionObject; 2] {
    [
        tool_def(
            "checkpoint",
            "Mark one investigation in this task. Call alone before exploring. Only conversation history is checkpointed.",
            object_schema(
                json!({"goal":{"type":"string","minLength":1,"maxLength":512}}),
                &["goal"],
            ),
        ),
        tool_def(
            "rewind",
            "Finish exploration with a concise report. Call alone. Drops intervening model context but retains user steering and known changes. Never undoes file or command effects.",
            object_schema(
                json!({"report":{"type":"string","minLength":1,"maxLength":4096}}),
                &["report"],
            ),
        ),
    ]
}
impl Tools {
    pub fn configure_code_tools(
        &mut self,
        settings: &pp_config::config::ToolsSettings,
        main: bool,
    ) {
        self.ast_enabled = settings.ast.enabled;
        self.find_settings = settings.find;
        self.exploration.enabled = main && settings.checkpoint.enabled;
        self.touch_definitions();
    }
    pub fn find_rerank_enabled(&self) -> bool {
        self.find_settings.enabled && self.find_settings.rerank
    }
    pub(super) fn exploration_enabled(&self) -> bool {
        self.exploration.enabled
            && self
                .allowed_tools
                .as_ref()
                .is_none_or(|a| a.allows("checkpoint") && a.allows("rewind"))
    }
    pub fn take_exploration_request(&self) -> Option<ExplorationRequest> {
        self.exploration.pending.take()
    }
    pub fn set_checkpoint_active(&self, active: bool) {
        self.exploration.active.set(active);
        self.exploration.paths.borrow_mut().clear();
        self.exploration.external.set(false);
        self.exploration.pending.take();
        self.exploration.answers.borrow_mut().clear();
        if !active {
            self.ast_preview.take();
        }
    }
    pub fn take_exploration_answers(&self) -> Vec<String> {
        self.exploration.answers.take()
    }
    pub(super) fn remember_answer(&self, args: &str, result: &Value) {
        if self.exploration.active.get() {
            self.exploration
                .answers
                .borrow_mut()
                .push(json!({"question":args,"answer":result}).to_string());
        }
    }
    pub(super) fn note_change(&self, path: &Path) {
        if self.exploration.active.get() {
            self.exploration.paths.borrow_mut().insert(path.to_owned());
        }
    }
    pub(super) fn note_effect(&self, name: &str) {
        if self.exploration.active.get()
            && (matches!(name, "bash" | "eval" | "task" | "mcp_call") || name.starts_with("mcp__"))
        {
            self.exploration.external.set(true);
        }
    }
    pub fn exploration_changes(&self) -> Value {
        json!({"changed_files":*self.exploration.paths.borrow(),"untracked_effects_possible":self.exploration.external.get()})
    }
    pub(super) fn exploration_request(&self, call: &ExecuteCall<'_, '_, '_>) -> Result<Value> {
        let args: Value = serde_json::from_str(call.arguments)?;
        let checkpoint = call.name == "checkpoint";
        let field = if checkpoint { "goal" } else { "report" };
        let input = args[field].as_str().context("Expected exploration text")?;
        ensure!(
            args.as_object().is_some_and(|v| v.len() == 1)
                && !input.trim().is_empty()
                && input.chars().count() <= if checkpoint { 512 } else { 4096 },
            "Invalid {field}"
        );
        if self.exploration.active.get() == checkpoint {
            let code = if checkpoint {
                "checkpoint_active"
            } else {
                "no_checkpoint"
            };
            return Ok(json!({"ok":false,"code":code,"error":code}));
        }
        let request = if checkpoint {
            ExplorationRequest::Checkpoint(input.into())
        } else {
            ExplorationRequest::Rewind(input.into())
        };
        self.exploration.pending.replace(Some(request));
        Ok(json!({"ok":true,"pending":true,"changes":self.exploration_changes()}))
    }
}
