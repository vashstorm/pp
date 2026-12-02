//! Permission approval card and the background I/O worker for permission rules.

use std::{
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

use anyhow::{Context, Result};

mod prompt;
mod reason;
pub(super) use prompt::Prompt;

pub(super) fn is_prompt(call_id: &str) -> bool {
    call_id == "permission-dialog"
        || call_id.starts_with("subagent-") && call_id.ends_with("-permission")
}

pub(super) enum RuleRequest {
    List(pp_permission::Gate),
    SaveBash {
        gate: pp_permission::Gate,
        rule: pp_permission::BashRule,
    },
    Revoke {
        gate: pp_permission::Gate,
        target: String,
    },
}

pub(super) struct Worker {
    requests: Sender<RuleRequest>,
    pub(super) replies: Receiver<Result<String>>,
}

impl Worker {
    /// A dedicated background thread performs the `permission.toml` read and the lock-held revoke; it is detached on purpose
    /// so another process holding `permission.lock` for long cannot block TUI exit or cancellation.
    pub(super) fn new() -> Result<Self> {
        let (requests, receiver) = mpsc::channel::<RuleRequest>();
        let (sender, replies) = mpsc::channel();
        thread::Builder::new()
            .name("pp-permissions".into())
            .spawn(move || {
                while let Ok(request) = receiver.recv() {
                    let reply = match request {
                        RuleRequest::List(gate) => gate.list_rules(),
                        RuleRequest::SaveBash { gate, rule } => {
                            let pattern = rule.display_pattern();
                            gate.save_bash_rule(rule)
                                .map(|()| format!("Saved bash permission rule: {pattern}"))
                        }
                        RuleRequest::Revoke { gate, target } => gate
                            .revoke_rule(&target)
                            .map(|()| "Saved permission revoked.".into()),
                    };
                    if sender.send(reply).is_err() {
                        break;
                    }
                }
            })
            .context("starting permission rules worker")?;
        Ok(Self { requests, replies })
    }

    pub(super) fn send(&self, request: RuleRequest) -> Result<()> {
        self.requests
            .send(request)
            .map_err(|_| anyhow::anyhow!("permission rules worker stopped"))
    }
}
