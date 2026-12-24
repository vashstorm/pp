pub mod allowed_tools;
pub mod ports;
pub mod project_instructions;
mod tools;

pub use allowed_tools::AllowedTools;
pub use ports::{
    HookHalt, PlanSubmitGate, PostToolCall, PostToolOutcome, PreToolOutcome, SubagentHost,
    ToolHookCall, is_subagent_uri, validate_output, validate_schema, yield_definition,
};
pub use tools::*;

/// Redacted summary of a discovered eval runtime (Python or JavaScript).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct EvalRuntimeInfo {
    pub kind: String,
    pub path: String,
}

/// Summary of `eval` runtime availability without starting persistent kernels.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct EvalProbeSummary {
    pub enabled: bool,
    pub python: std::result::Result<EvalRuntimeInfo, String>,
    pub js: std::result::Result<EvalRuntimeInfo, String>,
}

/// Probes Python and JavaScript runtimes for diagnostics without spawning persistent kernels.
pub fn probe_eval_runtimes(
    cwd: &std::path::Path,
    settings: &pp_config::config::EvalSettings,
) -> EvalProbeSummary {
    if !settings.enabled {
        let disabled = Err("Disabled by settings (eval.enabled = false).".to_owned());
        return EvalProbeSummary {
            enabled: false,
            python: disabled.clone(),
            js: disabled,
        };
    }
    let python = pp_eval::probe_python(cwd, settings.interpreter.as_deref())
        .map(|rt| {
            let kind = if rt.venv_path.is_some() {
                "python (venv)"
            } else {
                "python"
            };
            EvalRuntimeInfo {
                kind: kind.to_owned(),
                path: rt.python_path.display().to_string(),
            }
        })
        .map_err(|error| pp_core::text::display_text(&format!("{error:#}")).into_owned());
    let js = pp_eval::probe_js(cwd, settings.js_runtime.as_deref())
        .map(|rt| EvalRuntimeInfo {
            kind: rt.kind.display_name().to_owned(),
            path: rt.executable.display().to_string(),
        })
        .map_err(|error| pp_core::text::display_text(&format!("{error:#}")).into_owned());
    EvalProbeSummary {
        enabled: true,
        python,
        js,
    }
}
