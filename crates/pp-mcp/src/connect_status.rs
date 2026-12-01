//! Progress snapshots and tip text for startup background connection.
//!
//! Connections happen on an `McpManager` background thread; the UI and CLI only read the snapshots here
//! and never touch the network while drawing or inside the event loop; tip text has a single implementation in runtime to avoid drift.

use pp_core::text::display_text;
use std::time::{Duration, Instant};

/// Connection phase of a single server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectPhase {
    Pending,
    Connecting,
    Connected,
    Failed,
}

/// Connection result of a single server; `elapsed` freezes once the connection finishes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerConnect {
    pub name: String,
    pub phase: ConnectPhase,
    pub elapsed: Option<Duration>,
    pub error: Option<String>,
}

impl ServerConnect {
    /// Per-server result line (shared by the tip line and line-mode per-item output): `context7 connected (874ms) ✓`.
    pub fn describe(&self) -> String {
        let elapsed = self
            .elapsed
            .map_or_else(|| "(?)".to_string(), duration_text);
        match self.phase {
            ConnectPhase::Pending => format!("{} pending", self.name),
            ConnectPhase::Connecting => format!("{} connecting…", self.name),
            ConnectPhase::Connected => format!("{} connected ({elapsed}) ✓", self.name),
            ConnectPhase::Failed => format!("{} failed ({elapsed}) ✗", self.name),
        }
    }

    /// Redacted reason for a failed server; returns `None` when it did not fail or has no concrete reason.
    pub fn reason(&self) -> Option<&str> {
        (self.phase == ConnectPhase::Failed)
            .then_some(self.error.as_deref())
            .flatten()
            .filter(|reason| !reason.is_empty())
    }
}

/// Read-only projection of `McpManager::connect_snapshot`: takes no lock and triggers no connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectSnapshot {
    pub servers: Vec<ServerConnect>,
    pub finished: bool,
    pub elapsed: Duration,
    pub error: Option<String>,
}

impl ConnectSnapshot {
    /// Single-line tip: while connecting it shows the elapsed times of finished servers and the current one; afterwards the overall status.
    /// Returns `None` when no server is configured, so callers do not print a blank line.
    pub fn tip(&self) -> Option<String> {
        if let Some(error) = &self.error {
            return Some(format!("MCP unavailable: {error}"));
        }
        if self.servers.is_empty() {
            return None;
        }
        if !self.finished {
            let parts: Vec<String> = self.servers.iter().map(ServerConnect::describe).collect();
            return Some(format!("MCP: {}", parts.join(", ")));
        }
        let succeeded = self
            .servers
            .iter()
            .filter(|server| server.phase == ConnectPhase::Connected)
            .count();
        let failed = self
            .servers
            .iter()
            .filter(|server| server.phase == ConnectPhase::Failed)
            .count();
        let total = duration_text(self.elapsed);
        if failed == 0 {
            Some(format!(
                "Connected to MCP servers: {succeeded} succeeded ({total})"
            ))
        } else {
            Some(format!(
                "Connected to MCP servers: {succeeded} succeeded, {failed} failed ({total})"
            ))
        }
    }

    /// Multi-line tip: one line per server (earlier status is not overwritten), failures show their reason indented on the next line,
    /// and a total status line is appended once everything finishes.
    /// Returns an empty list when no server is configured, so callers do not print a blank line.
    pub fn tip_lines(&self) -> Vec<String> {
        if let Some(error) = &self.error {
            return vec![format!("MCP unavailable: {error}")];
        }
        if self.servers.is_empty() {
            return Vec::new();
        }
        let mut lines = Vec::new();
        for server in &self.servers {
            lines.push(format!("MCP: {}", server.describe()));
            if let Some(reason) = server.reason() {
                lines.push(format!("  {reason}"));
            }
        }
        if self.finished
            && let Some(summary) = self.tip()
        {
            lines.push(summary);
        }
        lines
    }
}

fn sanitize_reason(message: &str) -> Option<String> {
    let cleaned = display_text(message);
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then_some(collapsed)
}

fn duration_text(duration: Duration) -> String {
    if duration < Duration::from_secs(1) {
        format!("{}ms", duration.as_millis())
    } else {
        format!("{:.1}s", duration.as_secs_f64())
    }
}

/// Mutable progress of the background connect; updated only under the `State` lock, while snapshots are used outside it.
#[derive(Debug)]
pub(crate) struct Progress {
    servers: Vec<ServerConnect>,
    started: Option<Instant>,
    total: Option<Duration>,
    finished: bool,
    // The overall status has already been printed in line mode: later tasks in the same process do not print it again.
    reported: bool,
    // Per-server reported cursor: moves forward only and is reset by a new begin/reserve round.
    claimed: usize,
    error: Option<String>,
}

impl Default for Progress {
    // Instances that never started connecting (tests, mocks, no config) count as finished, so `await_connect` returns immediately.
    fn default() -> Self {
        Self {
            servers: Vec::new(),
            started: None,
            total: None,
            finished: true,
            reported: false,
            claimed: 0,
            error: None,
        }
    }
}

impl Progress {
    pub(crate) fn is_finished(&self) -> bool {
        self.finished
    }

    /// Synchronously marks "this round in progress" before spawning the thread: `await_connect` must not slip through before the worker registers.
    pub(crate) fn reserve(&mut self) {
        self.servers.clear();
        self.started = Some(Instant::now());
        self.total = None;
        self.reported = false;
        self.claimed = 0;
        self.error = None;
        self.finished = false;
    }

    /// Registers this round's target servers and clears the previous round's results; an empty list finishes immediately.
    pub(crate) fn begin(&mut self, names: Vec<String>) {
        self.servers = names
            .into_iter()
            .map(|name| ServerConnect {
                name,
                phase: ConnectPhase::Pending,
                elapsed: None,
                error: None,
            })
            .collect();
        self.started = Some(Instant::now());
        self.total = None;
        self.reported = false;
        self.claimed = 0;
        self.error = None;
        self.finished = self.servers.is_empty();
        if self.finished {
            self.total = Some(Duration::ZERO);
        }
    }

    pub(crate) fn connecting(&mut self, name: &str) {
        if let Some(server) = self.servers.iter_mut().find(|server| server.name == name) {
            server.phase = ConnectPhase::Connecting;
        }
    }

    pub(crate) fn complete(
        &mut self,
        name: &str,
        connected: bool,
        elapsed: Duration,
        error: Option<&str>,
    ) {
        if let Some(server) = self.servers.iter_mut().find(|server| server.name == name) {
            server.phase = if connected {
                ConnectPhase::Connected
            } else {
                ConnectPhase::Failed
            };
            server.elapsed = Some(elapsed);
            server.error = if connected {
                None
            } else {
                error.and_then(sanitize_reason)
            };
        }
    }

    /// Overall failure such as config load failure: ends this round and shows the redacted reason in the tip line.
    pub(crate) fn fail(&mut self, message: &str) {
        self.error = Some(display_text(message).into_owned());
        self.finish();
    }

    /// Targets that have not started connecting: callers use this to reset their entry status to retryable.
    pub(crate) fn unfinished(&self) -> Vec<String> {
        self.servers
            .iter()
            .filter(|server| {
                matches!(
                    server.phase,
                    ConnectPhase::Pending | ConnectPhase::Connecting
                )
            })
            .map(|server| server.name.clone())
            .collect()
    }

    pub(crate) fn finish(&mut self) {
        for server in &mut self.servers {
            if matches!(
                server.phase,
                ConnectPhase::Pending | ConnectPhase::Connecting
            ) {
                server.phase = ConnectPhase::Failed;
            }
        }
        self.total = Some(
            self.started
                .map_or(Duration::ZERO, |started| started.elapsed()),
        );
        self.finished = true;
    }

    pub(crate) fn snapshot(&self) -> ConnectSnapshot {
        let elapsed = self.total.unwrap_or_else(|| {
            self.started
                .map_or(Duration::ZERO, |started| started.elapsed())
        });
        ConnectSnapshot {
            servers: self.servers.clone(),
            finished: self.finished,
            elapsed,
            error: self.error.clone(),
        }
    }

    /// Line mode claims newly finished contiguous servers in one go: already claimed ones are not repeated, and continuing after a
    /// cancellation interruption does not reprint lines already emitted. It stops at the first unfinished server to keep output order contiguous.
    pub(crate) fn take_claimed(&mut self) -> Vec<ServerConnect> {
        let mut claimed = Vec::new();
        while let Some(server) = self.servers.get(self.claimed) {
            if server.elapsed.is_none() {
                break;
            }
            claimed.push(server.clone());
            self.claimed += 1;
        }
        claimed
    }

    /// Line mode takes the overall status once: later tasks in the same process do not print it again.
    pub(crate) fn take_report(&mut self) -> Option<String> {
        if !self.finished || self.reported {
            return None;
        }
        self.reported = true;
        self.snapshot().tip()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn claimed_services_reported_once_and_progress_snapshots() {
        let mut progress = Progress::default();
        progress.begin(names(&["a", "b", "c"]));
        // A later server finishing first does not jump ahead of an unfinished one: output order matches config order.
        progress.complete("b", true, Duration::from_millis(20), None);
        assert!(progress.take_claimed().is_empty());
        progress.complete("a", true, Duration::from_millis(10), None);
        let claimed: Vec<String> = progress
            .take_claimed()
            .into_iter()
            .map(|server| server.name)
            .collect();
        assert_eq!(claimed, names(&["a", "b"]));
        // Already claimed servers are not repeated: continuing the same round after a cancellation does not reprint them.
        assert!(progress.take_claimed().is_empty());
        progress.complete("c", true, Duration::from_millis(30), None);
        progress.finish();
        let claimed: Vec<String> = progress
            .take_claimed()
            .into_iter()
            .map(|server| server.name)
            .collect();
        assert_eq!(claimed, names(&["c"]));
        assert!(progress.take_claimed().is_empty());
        // A new begin round resets the cursor: newly finished servers can be claimed again.
        progress.begin(names(&["a"]));
        progress.complete("a", true, Duration::from_millis(5), None);
        assert_eq!(progress.take_claimed().len(), 1);
        assert!(progress.take_claimed().is_empty());

        // Snapshots stay silent without configured servers, expose the still-unresolved targets, and
        // sanitize failure reasons before they reach a terminal.
        let empty = Progress::default();
        assert_eq!(empty.snapshot().tip(), None);
        assert!(empty.snapshot().tip_lines().is_empty());
        let mut pending = Progress::default();
        pending.begin(names(&["a", "b"]));
        pending.connecting("a");
        pending.complete("a", true, Duration::from_millis(10), None);
        assert_eq!(pending.unfinished(), names(&["b"]));
        pending.complete(
            "b",
            false,
            Duration::from_millis(20),
            Some("boom\n\x1b[31mred"),
        );
        pending.finish();
        assert!(pending.unfinished().is_empty());
        let lines = pending.snapshot().tip_lines();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines.iter().any(|line| line.contains('\u{fffd}')));
        assert!(!lines.iter().any(|line| line.contains('\u{1b}')));
    }
}
