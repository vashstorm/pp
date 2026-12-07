pub mod cli;
pub mod commands;
pub mod plugin_cli;
pub mod shortcuts;
pub mod stats;
pub mod tips;

/// Display form of the rate-limit wait: whole seconds without decimals, otherwise one
/// decimal place.
pub fn format_wait(wait_ms: u64) -> String {
    if wait_ms.is_multiple_of(1000) {
        format!("{}s", wait_ms / 1000)
    } else {
        format!("{:.1}s", wait_ms as f64 / 1000.0)
    }
}
