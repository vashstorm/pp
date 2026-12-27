//! LSP support: server discovery, managed stdio clients, the `lsp` tool, save linkage and diagnostic delivery.
//!
//! Upper layers stay synchronous: each language server has its own I/O thread, and the agent/TUI never pull in Tokio.
//! LSP only provides information and suggested edits; file modifications go through the regular tools; language-server processes have no filesystem sandbox of their own.

pub(crate) mod adapters;
pub(crate) mod client;
pub(crate) mod config;
pub mod diagnostics;
pub(crate) mod edits;
pub(crate) mod format_options;
pub(crate) mod position;
mod registry;
pub mod tool;
pub(crate) mod transport;
pub(crate) mod types;
pub mod uri;
pub mod writethrough;

#[cfg(test)]
#[path = "tests.rs"]
mod integration;

pub(crate) use client::Client;
pub use registry::{
    Cleanup, LspDiscoverySummary, LspServerSummary, Registry, UntrustedProjectServer,
};
pub(crate) use registry::{ClientState, acquire_mutex};

// Built-in server definitions come from oh-my-pi's packages/coding-agent/src/lsp/defaults.json, under the MIT License.
