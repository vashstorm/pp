//! `agent://`/`history://`/`proc://` URI reads and result file parsing.

use anyhow::{Context, Result, bail, ensure};
use pp_core::cancellation;
use pp_core::cancellation::CancellationToken;
use serde_json::{Value, json};
use std::fs;

use super::{Binding, Run, lock};

impl Binding {
    pub(crate) fn uri(
        &self,
        op: &str,
        path: &str,
        content: Option<&str>,
        token: &CancellationToken,
    ) -> Result<Value> {
        let (scheme, rest) = path.split_once("://").context("invalid URI")?;
        let (id, suffix) = rest.split_once('/').unwrap_or((rest, ""));
        if scheme == "history" && id.is_empty() {
            let state = lock(&self.inner.state);
            let agents=state.disk.agents.values().map(|r|json!({"agent_id":r.id,"name":r.name,"parent":r.parent,"status":r.status,"output_uri":format!("agent://{}",r.id)})).collect::<Vec<_>>();
            return Ok(json!({"ok":true,"agents":agents}));
        }
        if scheme == "proc" {
            let state = lock(&self.inner.state);
            let run = state.disk.runs.get(id).context("unknown run")?;
            if op == "write" {
                ensure!(suffix == "kill", "only proc://run/kill is supported");
                if matches!(run.status.as_str(), "queued" | "running")
                    && let Some(live) = state.live.get(&run.agent_id)
                {
                    live.cancellation.cancel();
                }
                return Ok(json!({"ok":true}));
            }
            return Ok(json!({"ok":true,"run":run}));
        }
        ensure!(
            suffix.is_empty(),
            "agent URI does not support path suffixes"
        );
        let record = lock(&self.inner.state)
            .disk
            .agents
            .get(id)
            .cloned()
            .context("unknown agent")?;
        if op == "write" {
            ensure!(scheme == "agent", "history URI is read-only");
            return self.followup(
                &record,
                content.context("message must not be empty")?,
                token,
            );
        }
        if scheme == "history" {
            use std::collections::VecDeque;
            use std::io::BufReader;
            const HISTORY_LIMIT: usize = 65536;

            let dir = self.inner.directory();
            let path = super::observe::events_log_path(&dir, &record.id);
            let mut window: VecDeque<Vec<u8>> = VecDeque::new();
            let mut total_bytes = 0usize;
            let mut truncated = false;
            match fs::File::open(&path) {
                Ok(file) => {
                    let mut reader = pp_core::jsonl_frame::LineReader::new(BufReader::new(file));
                    let mut line = Vec::new();
                    loop {
                        line.clear();
                        let count = reader.read_line(&mut line)?;
                        if count == 0 || !line.ends_with(b"\n") {
                            break;
                        }
                        total_bytes = total_bytes.saturating_add(line.len());
                        window.push_back(line.clone());
                        while total_bytes > HISTORY_LIMIT {
                            if let Some(front) = window.pop_front() {
                                total_bytes = total_bytes.saturating_sub(front.len());
                                truncated = true;
                            } else {
                                break;
                            }
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            let mut bytes = Vec::with_capacity(total_bytes);
            for line in window {
                bytes.extend_from_slice(&line);
            }
            return Ok(
                json!({"ok":true,"history":String::from_utf8_lossy(&bytes),"truncated":truncated,"source_path":path}),
            );
        }
        bail!("unsupported subagent URI operation")
    }

    pub(crate) fn read_agent_result(
        &self,
        uri: &str,
        token: &CancellationToken,
    ) -> Result<(Value, Option<Value>)> {
        use std::io::{BufReader, Read};
        use std::os::unix::fs::OpenOptionsExt;

        const MAX_RESULT_BYTES: u64 = 16 * 1024 * 1024;

        let rest = uri.strip_prefix("agent://").context("invalid agent URI")?;
        let (id, pinned) = rest
            .split_once('/')
            .map_or((rest, None), |(id, run)| (id, Some(run)));
        let (metadata, published_id) = {
            let state = lock(&self.inner.state);
            let record = state.disk.agents.get(id).context("unknown agent")?;
            let sequence = |run: &&Run| {
                run.id
                    .strip_prefix('r')
                    .and_then(|n| n.parse::<u64>().ok())
                    .unwrap_or(0)
            };
            let runs = || state.disk.runs.values().filter(|run| run.agent_id == id);
            let run = runs().max_by_key(sequence);
            let published = match pinned {
                Some(run_id) => Some(
                    runs()
                        .find(|run| run.id == run_id && run.result.is_some())
                        .context("unknown or unpublished agent run")?,
                ),
                None => runs()
                    .filter(|run| run.result.is_some())
                    .max_by_key(sequence),
            };
            (
                json!({"ok":true,"agent":record,"run":run,"published":published,"superseded":run.map(|r|&r.id)!=published.map(|r|&r.id),"history_uri":format!("history://{id}")}),
                published.map(|run| run.id.clone()),
            )
        };
        let Some(run_id) = published_id else {
            return Ok((metadata, None));
        };
        ensure!(
            run_id
                .strip_prefix('r')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|byte| byte.is_ascii_digit())),
            "invalid stored agent run id"
        );
        cancellation::check(token)?;
        let path = self.directory().join(format!("{run_id}.result.json"));
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(path);
        let result = match file {
            Ok(file) => {
                let info = file.metadata()?;
                ensure!(info.is_file(), "agent result must be a regular file");
                ensure!(
                    info.len() <= MAX_RESULT_BYTES,
                    "agent result exceeds 16 MiB"
                );
                let result: Value =
                    serde_json::from_reader(BufReader::new(file.take(MAX_RESULT_BYTES)))
                        .context("invalid agent result file")?;
                ensure!(result["ok"].is_boolean(), "invalid agent result file");
                result
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A legacy registry or an interrupted restore may have only the inline result. A truncated preview must not pass as the full body.
                let preview = &metadata["published"]["result"];
                ensure!(preview["truncated"] != true, "agent result file is missing");
                preview.clone()
            }
            Err(error) => return Err(error).context("opening agent result file"),
        };
        cancellation::check(token)?;
        Ok((metadata, Some(result)))
    }
}
