//! `write` branch: plan saving in Plan mode, baseline commits and post-save diagnostics linkage.

use super::*;

impl Tools {
    pub(in crate::tools) fn run_write(
        &self,
        call: &mut ExecuteCall<'_, '_, '_>,
        permissions: pp_config::config::PermissionMode,
        sandbox: Option<pp_sandbox::SandboxView<'_>>,
        hook_ask: Option<&str>,
    ) -> Result<(Value, Option<PlanChange>, Option<todo::TodoChange>)> {
        let policy = call.policy;
        let name = call.name;
        let arguments = call.arguments;
        let call_id = call.call_id;
        let cancellation = call.cancellation;
        let emit = &mut *call.emit;
        if let ToolPolicy::Plan {
            document, input, ..
        } = policy
        {
            return plan::run(&self.plan_store, document, input, name, arguments)
                .map(|(value, change)| (value, change, None));
        }
        let args: WriteArgs = serde_json::from_str(arguments).context("invalid write arguments")?;
        ensure!(
            !args.path.starts_with(LEGACY_PIPE_URI),
            "{LEGACY_PIPE_ERROR}"
        );
        ensure!(
            !args.path.starts_with("artifact://"),
            "artifacts are read-only"
        );
        ensure!(!args.path.trim().is_empty(), "path must not be blank");
        self.check_mutation_instructions("write", arguments)?;
        let result = self.commit_file_mutation(
            &FileMutationContext {
                tool: "write",
                call_id,
                permissions,
                sandbox,
                hook_ask,
                cancellation,
            },
            &args.path,
            true,
            emit,
            |registry| registry.settings().diagnostics_on_write,
            |target, _| {
                // Exact baseline: a readable target is committed only while its content is unchanged,
                // never overwriting external edits unconditionally.
                let baseline = match target.read_optional() {
                    Ok(Some(bytes)) => WriteBaseline::Existing(bytes),
                    Ok(None) => WriteBaseline::Missing,
                    // A snapshot failure does not block the commit; the diff must truthfully be marked unavailable.
                    Err(_) => WriteBaseline::Unavailable,
                };
                pp_core::cancellation::check(cancellation)?;
                let created = matches!(&baseline, WriteBaseline::Missing);
                let saved_warning = match &baseline {
                    WriteBaseline::Existing(bytes) => {
                        target.save_if_unchanged(bytes, args.content.as_bytes())
                    }
                    WriteBaseline::Missing => {
                        target.save_new_with_conflict(args.content.as_bytes(), WRITE_NEW_CONFLICT)
                    }
                    WriteBaseline::Unavailable => target.save(args.content.as_bytes()),
                }?;
                let final_bytes = args.content.into_bytes();
                let bytes_written = final_bytes.len();
                let original = match baseline {
                    WriteBaseline::Existing(bytes) => diff::Original::Bytes(bytes),
                    WriteBaseline::Missing => diff::Original::Missing,
                    WriteBaseline::Unavailable => diff::Original::Unavailable,
                };
                Ok(StagedFileCommit {
                    original,
                    final_bytes,
                    created,
                    saved_warning,
                    result: json!({"ok":true,"bytes_written":bytes_written}),
                })
            },
        )?;
        Ok((result, None, None))
    }
}
