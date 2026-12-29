//! initialize handshake, client capability declarations and `Failure` → anyhow conversion.

use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;

use crate::config::ServerDefinition;
use crate::transport::{Failure, Transport};
use crate::types::ServerCapabilities;
use crate::uri::path_to_uri;
use pp_core::cancellation::CancellationToken;

pub(super) fn convert_unit(result: Result<(), Failure>, what: &str) -> Result<()> {
    result.map_err(|failure| failure.into_error(what))
}

pub(super) fn convert(result: Result<Value, Failure>, what: &str) -> Result<Value> {
    result.map_err(|failure| failure.into_error(what))
}

/// initialize handshake: negotiate UTF-16, store initialized and push the initial configuration.
pub(super) fn initialize_handshake(
    transport: &Transport,
    definition: &ServerDefinition,
    cwd: &Path,
    deadline: Instant,
    cancellation: &CancellationToken,
) -> Result<ServerCapabilities> {
    let result = transport
        .request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "clientInfo": {"name": "pp", "version": env!("CARGO_PKG_VERSION")},
                "rootUri": path_to_uri(cwd),
                "rootPath": cwd.display().to_string(),
                "workspaceFolders": [{
                    "uri": path_to_uri(cwd),
                    "name": cwd.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| cwd.display().to_string()),
                }],
                "capabilities": client_capabilities(definition.is_rust_analyzer()),
                "initializationOptions": definition.init_options,
                "trace": "off",
            }),
            deadline,
            cancellation,
        )
        .map_err(|failure| failure.into_error("initialize"))?;
    let raw_capabilities = result.get("capabilities").cloned().unwrap_or(Value::Null);
    // Top-level parsing (including `diagnosticProvider`, `executeCommandProvider` and
    // `workspace.workspaceFolders.changeNotifications`) all lives in ServerCapabilities::parse;
    // no patch-up from raw JSON happens here, avoiding two competing capability conventions.
    let capabilities = ServerCapabilities::parse(raw_capabilities);
    if let Some(encoding) = capabilities.position_encoding.as_deref()
        && !encoding.eq_ignore_ascii_case("utf-16")
    {
        bail!(
            "language server {} selected unsupported position encoding `{}`",
            definition.name,
            encoding
        );
    }
    convert_unit(transport.notify("initialized", json!({})), "initialized")?;
    convert_unit(
        transport.notify(
            "workspace/didChangeConfiguration",
            json!({"settings": definition.settings}),
        ),
        "workspace/didChangeConfiguration",
    )?;
    Ok(capabilities)
}

/// Teardown after a failed initialization: the original error is returned only when reaping succeeded; when reaping fails the
/// `CleanupError` is kept (so the registry writes no negative cache and can retry the slot) together with the initialization reason text.
pub(super) fn startup_failure(startup: anyhow::Error, cleanup: Result<()>) -> anyhow::Error {
    match cleanup {
        Ok(()) => startup,
        Err(cleanup) => {
            let cleanup: anyhow::Error = pp_core::cancellation::CleanupError(cleanup).into();
            cleanup.context(format!("language server failed to start: {startup:#}"))
        }
    }
}

fn client_capabilities(rust_analyzer: bool) -> Value {
    let mut capabilities = json!({
        "general": {
            "positionEncodings": ["utf-16"],
            "markdown": {"parser": "none"},
        },
        "textDocument": {
            "synchronization": {
                "dynamicRegistration": false,
                "willSave": false,
                "willSaveWaitUntil": false,
                "didSave": true,
            },
            "definition": {"dynamicRegistration": false, "linkSupport": true},
            "typeDefinition": {"dynamicRegistration": false, "linkSupport": true},
            "implementation": {"dynamicRegistration": false, "linkSupport": true},
            "references": {"dynamicRegistration": false},
            "hover": {"dynamicRegistration": false, "contentFormat": ["markdown", "plaintext"]},
            "documentSymbol": {
                "dynamicRegistration": false,
                "hierarchicalDocumentSymbolSupport": true,
            },
            "rename": {"dynamicRegistration": false, "prepareSupport": true},
            "codeAction": {
                "dynamicRegistration": false,
                "codeActionLiteralSupport": {
                    "codeActionKind": {
                        "valueSet": [
                            "quickfix",
                            "refactor",
                            "refactor.extract",
                            "refactor.inline",
                            "refactor.rewrite",
                            "source",
                            "source.organizeImports",
                            "source.fixAll",
                        ],
                    },
                },
                "resolveSupport": {"properties": ["edit"]},
            },
            "publishDiagnostics": {
                "relatedInformation": true,
                "versionSupport": true,
                "tagSupport": {"valueSet": [1, 2]},
                "codeDescriptionSupport": true,
                "dataSupport": true,
            },
            "diagnostic": {"dynamicRegistration": true},
        },
        "window": {"workDoneProgress": true},
        "workspace": {
            "applyEdit": false,
            "workspaceEdit": {
                "documentChanges": true,
                "resourceOperations": ["create", "rename", "delete"],
                            },
            "configuration": true,
            "workspaceFolders": true,
            "symbol": {"dynamicRegistration": false},
            "fileOperations": {
                "dynamicRegistration": false,
                "willCreate": false,
                "didCreate": false,
                "willRename": true,
                "didRename": false,
                "willDelete": false,
                "didDelete": false,
            },
        },
    });
    if rust_analyzer {
        capabilities["experimental"] = json!({"serverStatusNotification": true});
    }
    capabilities
}
