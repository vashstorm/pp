//! Subagent pre-branch: `wait`, `task` and URI result reads for `read`/`write`.
use super::*;

impl Tools {
    /// Returns the handled tool result; `None` means hand off to normal match dispatch.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::tools) fn dispatch_subagent(
        &self,
        name: &str,
        arguments: &str,
        call_id: &str,
        policy: &ToolPolicy<'_>,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
        wait_keepalive: Option<&mut wait::KeepaliveHandler<'_>>,
    ) -> Result<Option<Value>> {
        if name == "wait" {
            return self
                .run_wait_with_keepalive(arguments, call_id, cancellation, emit, wait_keepalive)
                .map(Some);
        }
        if let Some(binding) = &self.subagent {
            if name == "task" {
                let plan = matches!(policy, ToolPolicy::Plan { .. });
                return binding
                    .execute_task(arguments, plan, cancellation)
                    .map(Some);
            }
            if matches!(name, "read" | "write") {
                let value: Value = serde_json::from_str(arguments)?;
                if let Some(path) = value["path"].as_str().filter(|p| {
                    crate::is_subagent_uri(p) && !(name == "read" && p.starts_with("agent://"))
                }) {
                    let result =
                        binding.uri(name, path, value["content"].as_str(), cancellation)?;
                    return Ok(Some(result));
                }
            }
        }
        Ok(None)
    }
}
