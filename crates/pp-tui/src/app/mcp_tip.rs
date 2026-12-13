//! Multi-line startup MCP connect hint state: per-server progress plus the final overall
//! status, rendered by the welcome page.
//!
//! The runtime connects on a background thread; this only polls an in-memory snapshot, so
//! drawing and the event loop never touch the network.
use crate::App;

impl App {
    /// Returns `true` when the connect progress changed so the main loop redraws; the wording
    /// and timings come solely from the runtime.
    pub(crate) fn mcp_tip_tick(&mut self) -> bool {
        if self.mcp_tip_dismissed {
            self.mcp_tip_settled = true;
            if self.mcp_tip.is_empty() {
                return false;
            }
            self.mcp_tip.clear();
            return true;
        }
        if self.mcp_tip_settled {
            return false;
        }
        let Some(bootstrap) = &self.bootstrap else {
            if self.mcp_tip.is_empty() {
                return false;
            }
            self.mcp_tip.clear();
            return true;
        };
        let snapshot = bootstrap.mcp.connect_snapshot();
        let lines = snapshot.tip_lines();
        if snapshot.finished {
            self.mcp_tip_settled = true;
        }
        if lines == self.mcp_tip {
            return false;
        }
        self.mcp_tip = lines;
        true
    }

    /// Yields after the first task is submitted: the overall status is a startup hint only and
    /// never occupies the interface permanently.
    pub(crate) fn dismiss_mcp_tip(&mut self) {
        self.mcp_tip_dismissed = true;
        self.mcp_tip_settled = true;
        self.mcp_tip.clear();
    }
}
