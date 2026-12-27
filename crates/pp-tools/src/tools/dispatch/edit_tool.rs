//! `edit` branch: snapshot validation, commit under the write lock and post-save diagnostics linkage.

use super::*;

impl Tools {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::tools) fn run_edit(
        &self,
        arguments: &str,
        call_id: &str,
        cancellation: &CancellationToken,
        emit: &mut dyn FnMut(AgentEvent),
        permissions: pp_config::config::PermissionMode,
        sandbox: Option<pp_sandbox::SandboxView<'_>>,
        hook_ask: Option<&str>,
    ) -> Result<Value> {
        let request = edit::Request::parse(self.edit_mode, arguments)?;
        let path = request.path().to_owned();
        ensure!(!path.starts_with("artifact://"), "artifacts are read-only");
        self.check_mutation_instructions("edit", arguments)?;
        self.commit_file_mutation(
            &FileMutationContext {
                tool: "edit",
                call_id,
                permissions,
                sandbox,
                hook_ask,
                cancellation,
            },
            &path,
            false,
            emit,
            |registry| registry.settings().diagnostics_on_edit,
            |target, normalized_path| {
                let bytes = target.read()?;
                let source = std::str::from_utf8(&bytes).context("edit requires a UTF-8 file")?;
                if let edit::Request::Hashline(patch) = &request
                    && let Err(error) = self.snapshots.borrow_mut().validate(
                        normalized_path,
                        &patch.tag,
                        source,
                        &patch.edits,
                    )
                {
                    // Evict read dedup so a follow-up `read` requested by the error message returns fresh text.
                    self.invalidate_read_dedup_path(normalized_path);
                    return Err(error);
                }
                let edit::Staged { output, count } = match request.stage(source) {
                    Ok(staged) => staged,
                    Err(error) => {
                        // Evict read dedup so the model's follow-up `read` is never short-circuited by a stale cache hit.
                        self.invalidate_read_dedup_path(normalized_path);
                        return Err(error);
                    }
                };
                pp_core::cancellation::check(cancellation)?;
                let saved_warning = target.save_if_unchanged(&bytes, output.as_bytes())?;
                let final_bytes = output.into_bytes();
                let bytes_written = final_bytes.len();
                Ok(StagedFileCommit {
                    original: diff::Original::Bytes(bytes),
                    final_bytes,
                    created: false,
                    saved_warning,
                    result: json!({"ok":true,"edits_applied":count,"bytes_written":bytes_written}),
                })
            },
        )
    }
}
