use super::{
    COLUMN_COUNT, COLUMNS, CostSnapshot, Range, RequestRow, Store, analytics::Aggregate, row,
    tool::stats_tool_name,
};
use anyhow::{Context, Result};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Project {
    totals: Aggregate,
    buckets: BTreeMap<i64, Aggregate>,
    models: BTreeMap<String, (String, String, Aggregate)>,
    sessions: BTreeSet<String>,
    no_session: u64,
    recent: Vec<Value>,
    name: String,
}
impl Project {
    fn push(&mut self, r: &RequestRow, cost: Option<&CostSnapshot>, timestamp: i64) -> Result<()> {
        self.name.clone_from(&r.project);
        self.totals.push(r, cost);
        self.buckets.entry(timestamp).or_default().push(r, cost);
        self.models
            .entry(r.model_reference.clone())
            .or_insert_with(|| (r.model.clone(), r.provider.clone(), Aggregate::default()))
            .2
            .push(r, cost);
        if let Some(session) = r.session_file.as_ref().filter(|s| !s.is_empty()) {
            self.sessions.insert(session.clone());
        } else {
            self.no_session += 1;
        }
        if self.recent.len() < 10 {
            self.recent.push(r.value()?);
        }
        Ok(())
    }
    fn value(&self, key: &str) -> Value {
        let mut v = self.totals.value();
        v["key"] = json!(key);
        v["project"] = json!(self.name);
        v["sessions"] = json!(self.sessions.len());
        v["requests_without_session"] = json!(self.no_session);
        v["recent"] = json!(self.recent);
        v["buckets"] = super::analytics::series(&self.buckets);
        v["models"] = json!(
            self.models
                .iter()
                .map(|(key, (name, provider, a))| {
                    let mut m = a.value();
                    m["key"] = json!(key);
                    m["model"] = json!(name);
                    m["provider"] = json!(provider);
                    m
                })
                .collect::<Vec<_>>()
        );
        v
    }
}

#[derive(Default)]
struct Tool {
    calls: u64,
    args: u64,
    tokens: Option<f64>,
    output: Option<f64>,
    usage_known: u64,
    cost: f64,
    priced: u64,
    last: i64,
    buckets: BTreeMap<i64, u64>,
    recent: Vec<Value>,
}
impl Tool {
    fn push(
        &mut self,
        r: &RequestRow,
        args_chars: u64,
        count: usize,
        timestamp: i64,
        cost: Option<f64>,
    ) {
        self.calls += 1;
        self.args += args_chars;
        self.last = self.last.max(r.timestamp);
        *self.buckets.entry(timestamp).or_default() += 1;
        if let Some((i, o)) = r.input_tokens.zip(r.output_tokens) {
            self.tokens = Some(self.tokens.unwrap_or(0.0) + (i as f64 + o as f64) / count as f64);
            self.output = Some(self.output.unwrap_or(0.0) + o as f64 / count as f64);
            self.usage_known += 1;
        }
        if let Some(cost) = cost {
            self.cost += cost / count as f64;
            self.priced += 1;
        }
        if self.recent.len() < 10 && self.recent.last().is_none_or(|v| v["id"] != r.id) {
            self.recent.push(json!({"id":r.id,"model":r.model,"provider":r.provider,"timestamp":r.timestamp,"status":r.status,"stop_reason":r.stop_reason}));
        }
    }
    fn value(&self) -> Value {
        json!({"calls":self.calls,"args_chars":self.args,"tokens":if self.calls == 0 {Some(0.0)} else {self.tokens},"output_tokens":if self.calls == 0 {Some(0.0)} else {self.output},
            "usage_known":self.usage_known,"cost":if self.priced > 0 || self.calls == 0 {Some(self.cost)} else {None},
            "priced":self.priced,"unpriced":self.calls-self.priced,"last_seen":self.last,
            "errors":null,"cancelled":null,"executions":null,"result_chars":null,"result_calls":0,"avg_duration_ms":null,
            "buckets":self.buckets.iter().map(|(t, c)| json!({"timestamp":t,"requests":c})).collect::<Vec<_>>(),
            "recent":self.recent})
    }
}

/// Statistics of recorded tool executions; `recorded == 0` means the range has no execution records,
/// which must not be treated as zero errors.
#[derive(Default)]
struct Execution {
    recorded: u64,
    errors: u64,
    cancelled: u64,
    duration: f64,
    result_chars: u64,
    result_calls: u64,
    error_buckets: BTreeMap<i64, u64>,
}
impl Execution {
    fn push(&mut self, status: &str, duration: f64, bucket: i64, result_chars: Option<u64>) {
        self.recorded += 1;
        self.duration += duration;
        if let Some(chars) = result_chars {
            self.result_chars += chars;
            self.result_calls += 1;
        }
        match status {
            "error" => {
                self.errors += 1;
                *self.error_buckets.entry(bucket).or_default() += 1;
            }
            "cancelled" => self.cancelled += 1,
            _ => {}
        }
    }
    fn apply(&self, value: &mut Value) {
        if self.recorded == 0 {
            return;
        }
        value["executions"] = json!(self.recorded);
        value["errors"] = json!(self.errors);
        value["cancelled"] = json!(self.cancelled);
        value["avg_duration_ms"] = json!(self.duration / self.recorded as f64);
        value["result_calls"] = json!(self.result_calls);
        value["result_chars"] = json!((self.result_calls > 0).then_some(self.result_chars));
        value["error_buckets"] = json!(
            self.error_buckets
                .iter()
                .map(|(t, c)| json!({"timestamp":t,"errors":c}))
                .collect::<Vec<_>>()
        );
    }
}
impl Store {
    pub(super) fn projects(&self, range: Range, now: i64) -> Result<Value> {
        let mut statement = self.conn.prepare(&format!("SELECT {COLUMNS} FROM requests WHERE timestamp>=?1 AND timestamp<=?2 ORDER BY timestamp DESC,id DESC"))?;
        let rows = statement.query_map(params![range.since(now), now], row)?;
        let mut summary = Aggregate::default();
        let mut projects = BTreeMap::<String, Project>::new();
        let mut buckets = crate::range::BucketCache::default();
        for r in rows {
            let r = r?;
            let cost = r.cost();
            summary.push(&r, cost.as_ref());
            let bucket = buckets.bucket(range, r.timestamp)?;
            if let Some(project) = projects.get_mut(r.cwd.as_str()) {
                project.push(&r, cost.as_ref(), bucket)?;
            } else {
                let mut project = Project::default();
                project.push(&r, cost.as_ref(), bucket)?;
                projects.insert(r.cwd.clone(), project);
            }
        }
        Ok(
            json!({"summary":summary.value(),"projects":projects.iter().map(|(k, p)| p.value(k)).collect::<Vec<_>>(),
            "updated_at":now,"range":range.label()}),
        )
    }

    pub(super) fn tools(&self, range: Range, now: i64) -> Result<Value> {
        let columns = COLUMNS
            .split(',')
            .map(|c| format!("r.{c}"))
            .collect::<Vec<_>>()
            .join(",");
        let mut statement = self.conn.prepare(&format!("SELECT {columns},t.tool,t.args_chars FROM requests r JOIN request_tools t ON t.request_id=r.id WHERE r.timestamp>=?1 AND r.timestamp<=?2 ORDER BY r.timestamp DESC,r.id DESC"))?;
        let mut rows = statement.query(params![range.since(now), now])?;
        let mut all = Tool::default();
        let mut tools = BTreeMap::<String, Tool>::new();
        let mut models = BTreeMap::<(String, String), (String, String, Tool)>::new();
        let mut requests = 0u64;
        let mut partial = 0u64;
        let mut requests_by_key = BTreeMap::<String, (String, String, String)>::new();
        let mut model_meta = BTreeMap::<String, (String, String)>::new();
        let mut bucket_cache = crate::range::BucketCache::default();
        // Each tool call of the same request occupies its own row and is ordered adjacently by id; token
        // and cost are split evenly by the call count once a batch is assembled.
        let mut push_request = |r: RequestRow, calls: &[(String, u64)]| -> Result<()> {
            let count = calls.len();
            requests += 1;
            requests_by_key.insert(
                r.request_key.clone(),
                (
                    r.model_reference.clone(),
                    r.model.clone(),
                    r.provider.clone(),
                ),
            );
            if !model_meta.contains_key(r.model_reference.as_str()) {
                model_meta.insert(
                    r.model_reference.clone(),
                    (r.model.clone(), r.provider.clone()),
                );
            }
            partial += u64::from(r.status != "ok");
            let timestamp = bucket_cache.bucket(range, r.timestamp)?;
            let cost = r.cost().map(|c| c.total());
            for (name, args_chars) in calls {
                all.push(&r, *args_chars, count, timestamp, cost);
                if let Some(tool) = tools.get_mut(name.as_str()) {
                    tool.push(&r, *args_chars, count, timestamp, cost);
                } else {
                    let mut tool = Tool::default();
                    tool.push(&r, *args_chars, count, timestamp, cost);
                    tools.insert(name.clone(), tool);
                }
                models
                    .entry((name.clone(), r.model_reference.clone()))
                    .or_insert_with(|| (r.model.clone(), r.provider.clone(), Tool::default()))
                    .2
                    .push(&r, *args_chars, count, timestamp, cost);
            }
            Ok(())
        };
        let mut pending: Option<(RequestRow, Vec<(String, u64)>)> = None;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let name = stats_tool_name(r.get_ref(COLUMN_COUNT)?.as_str()?).to_owned();
            let args_chars: i64 = r.get(COLUMN_COUNT + 1)?;
            let args_chars =
                u64::try_from(args_chars).context("tool argument length is negative")?;
            match pending.as_mut() {
                Some((current, calls)) if current.id == id => calls.push((name, args_chars)),
                _ => {
                    if let Some((current, calls)) = pending.take() {
                        push_request(current, &calls)?;
                    }
                    pending = Some((row(r)?, vec![(name, args_chars)]));
                }
            }
        }
        if let Some((current, calls)) = pending.take() {
            push_request(current, &calls)?;
        }
        let mut executions = BTreeMap::<String, Execution>::new();
        let mut model_executions = BTreeMap::<(String, String), Execution>::new();
        let mut execution_summary = Execution::default();
        let mut tool_statement = self.conn.prepare(
            "SELECT t.tool,t.request_key,t.status,t.duration_ms,t.timestamp,t.result_chars,r.model_reference,r.model,r.provider
             FROM tool_calls t
             LEFT JOIN requests r ON r.request_key=t.request_key
             WHERE t.timestamp>=?1 AND t.timestamp<=?2",
        )?;
        let mut tool_rows = tool_statement.query(params![range.since(now), now])?;
        while let Some(tool_row) = tool_rows.next()? {
            let tool = stats_tool_name(tool_row.get_ref(0)?.as_str()?).to_owned();
            let key: Option<String> = tool_row.get(1)?;
            let status: String = tool_row.get(2)?;
            let duration: f64 = tool_row.get(3)?;
            let slot = bucket_cache.bucket(range, tool_row.get(4)?)?;
            let result_chars = tool_row
                .get::<_, Option<i64>>(5)?
                .map(u64::try_from)
                .transpose()
                .context("tool result length is negative")?;
            let joined_reference: Option<String> = tool_row.get(6)?;
            let joined_model: Option<String> = tool_row.get(7)?;
            let joined_provider: Option<String> = tool_row.get(8)?;
            execution_summary.push(&status, duration, slot, result_chars);
            executions
                .entry(tool.clone())
                .or_default()
                .push(&status, duration, slot, result_chars);
            let meta = key
                .as_ref()
                .and_then(|key| requests_by_key.get(key).cloned())
                .or_else(|| Some((joined_reference?, joined_model?, joined_provider?)));
            if let Some((reference, model, provider)) = meta {
                model_meta
                    .entry(reference.clone())
                    .or_insert((model, provider));
                model_executions.entry((tool, reference)).or_default().push(
                    &status,
                    duration,
                    slot,
                    result_chars,
                );
            }
        }
        let all_tools: BTreeSet<&str> = tools
            .keys()
            .chain(executions.keys())
            .map(String::as_str)
            .collect();
        let empty_tool = Tool::default();
        let tools: Vec<_> = all_tools
            .into_iter()
            .map(|name| {
                let t = tools.get(name).unwrap_or(&empty_tool);
                let mut v = t.value();
                if let Some(execution) = executions.get(name) {
                    execution.apply(&mut v);
                }
                v["key"] = json!(name);
                v["tool"] = json!(name);
                let model_keys: BTreeSet<&str> = models
                    .range((name.to_owned(), String::new())..)
                    .take_while(|((tool, _), _)| tool == name)
                    .map(|((_, key), _)| key.as_str())
                    .chain(
                        model_executions
                            .range((name.to_owned(), String::new())..)
                            .take_while(|((tool, _), _)| tool == name)
                            .map(|((_, key), _)| key.as_str()),
                    )
                    .collect();
                v["models"] = json!(
                    model_keys
                        .into_iter()
                        .map(|key| {
                            let (model, provider, metric) =
                                match models.get(&(name.to_owned(), key.to_owned())) {
                                    Some((model, provider, t)) => {
                                        (model.as_str(), provider.as_str(), t)
                                    }
                                    None => {
                                        let (model, provider) = &model_meta[key];
                                        (model.as_str(), provider.as_str(), &empty_tool)
                                    }
                                };
                            let mut m = metric.value();
                            if let Some(execution) =
                                model_executions.get(&(name.to_owned(), key.to_owned()))
                            {
                                execution.apply(&mut m);
                            }
                            m["key"] = json!(key);
                            m["model"] = json!(model);
                            m["provider"] = json!(provider);
                            m
                        })
                        .collect::<Vec<_>>()
                );
                v
            })
            .collect();
        let mut summary = all.value();
        execution_summary.apply(&mut summary);
        Ok(
            json!({"summary":summary,"tools":tools,"requests_with_tools":requests,"partial_requests":partial,
            "updated_at":now,"range":range.label()}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::*;
    use super::*;
    use crate::Rates;
    use std::fs;
    use std::path::Path;

    #[test]
    fn tools_group_malformed_names_without_losing_call_or_error_counts() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = open_store(&dir.path().join("stats.db")).unwrap();
        let session = dir.path().join("session.jsonl");
        let now = 10_000;
        let request = fixture("request", now);
        let legacy_command = "/bin/bash -lc \"mkdir -p /tmp/example\"";
        store
            .insert(
                &request,
                &json!({ "tool_calls": [
                    { "function": { "name": "bash", "arguments": "{}" } },
                    { "function": { "name": "mcp__test-server__read", "arguments": "{}" } },
                    { "function": { "name": "bash command: pwd", "arguments": "{}" } }
                ] }),
            )
            .unwrap();
        let mut response = fixture("response", now);
        response.api = "responses".into();
        store
            .insert(
                &response,
                &json!([{ "type": "function_call", "name": "rg -n", "arguments": "abc" }]),
            )
            .unwrap();
        let mut failed = tool_call(
            &session,
            "failed",
            "rg -n",
            crate::ToolStatus::Error,
            None,
            now,
            2.0,
        );
        failed.request_key = Some("response");
        store.tool(&failed).unwrap();
        // Insert raw names as older versions did, bypassing current collection.
        store
            .conn
            .execute(
                "INSERT INTO request_tools (request_id, tool, args_chars)
                 SELECT id, ?1, 5 FROM requests WHERE request_key='request'",
                [legacy_command],
            )
            .unwrap();
        store
            .conn
            .execute(
                "INSERT INTO tool_calls (request_key,session_file,call_id,tool,timestamp,status,duration_ms)
                 VALUES ('request',?1,'legacy',?2,?3,'error',4.0)",
                params![session.to_str().unwrap(), legacy_command, now],
            )
            .unwrap();

        let report = store.tools(Range::Hour, now).unwrap();
        let tools = report["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 3);
        for name in ["bash", "mcp__test-server__read"] {
            let tool = tools.iter().find(|row| row["tool"] == name).unwrap();
            assert_eq!(tool["calls"], 1);
            assert!(tool["errors"].is_null());
        }
        let invalid = tools
            .iter()
            .find(|row| row["tool"] == "Invalid tool name")
            .unwrap();
        assert_eq!(invalid["calls"], 3);
        assert_eq!(invalid["args_chars"], 10);
        assert_eq!(invalid["errors"], 2);
        assert_eq!(invalid["avg_duration_ms"], 3.0);
        assert_eq!(invalid["models"][0]["calls"], 3);
        assert_eq!(invalid["models"][0]["errors"], 2);
        assert_eq!(report["summary"]["calls"], 5);
        assert_eq!(report["summary"]["errors"], 2);
        assert_eq!(
            store
                .conn
                .query_row(
                    "SELECT
                        (SELECT COUNT(*) FROM request_tools WHERE tool='Invalid tool name'),
                        (SELECT COUNT(*) FROM tool_calls WHERE tool='Invalid tool name')",
                    [],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )
                .unwrap(),
            (2, 1)
        );
    }

    #[test]
    fn stats_insights_tool_results_protocols_and_exec_only_tools() {
        {
            let dir = tempfile::tempdir().unwrap();
            let mut store = open_store(&dir.path().join("stats.db")).unwrap();
            let now = chrono::Utc::now().timestamp_millis();
            let session = dir.path().join("session.jsonl");
            for (key, model) in [("one", "first"), ("two", "second")] {
                let mut request = fixture(key, now - 1000);
                request.model_reference = model.into();
                store
                    .insert(
                        &request,
                        &json!({"tool_calls":[
                            {"function":{"name":"read","arguments":"{}"}},
                            {"function":{"name":"read","arguments":"{}"}}
                        ]}),
                    )
                    .unwrap();
            }
            for (id, key, chars) in [
                ("zero", "one", Some(0)),
                ("updated", "one", Some(99)),
                ("updated", "one", Some(12)),
                ("legacy", "two", None),
                ("error", "two", Some(18)),
            ] {
                let mut call = tool_call(
                    &session,
                    id,
                    "read",
                    crate::ToolStatus::Error,
                    None,
                    now,
                    1.0,
                );
                call.request_key = Some(key);
                call.result_chars = chars;
                store.tool(&call).unwrap();
            }
            let mut old = tool_call(
                &session,
                "old",
                "read",
                crate::ToolStatus::Ok,
                None,
                now - 3_600_001,
                1.0,
            );
            old.result_chars = Some(999);
            store.tool(&old).unwrap();
            let data = store.tools(Range::Hour, now).unwrap();
            assert_eq!(data["summary"]["result_chars"], 30);
            assert_eq!(data["summary"]["result_calls"], 3);
            let read = &data["tools"][0];
            assert_eq!(read["calls"], 4);
            assert_eq!(read["executions"], 4);
            assert_eq!(read["result_chars"], 30);
            assert_eq!(read["result_calls"], 3);
            assert_eq!(read["models"][0]["result_chars"], 12);
            assert_eq!(read["models"][0]["result_calls"], 2);
            assert_eq!(read["models"][1]["result_chars"], 18);
            assert_eq!(read["models"][1]["result_calls"], 1);
            store
                .conn
                .execute("UPDATE tool_calls SET result_chars=NULL", [])
                .unwrap();
            let legacy = store.tools(Range::Hour, now).unwrap();
            assert!(legacy["summary"]["result_chars"].is_null());
            assert_eq!(legacy["tools"][0]["result_calls"], 0);
            assert!(legacy["tools"][0]["models"][0]["result_chars"].is_null());
            let empty = store.tools(Range::Hour, now - 7_200_000).unwrap();
            assert!(empty["summary"]["result_chars"].is_null());
            assert_eq!(empty["summary"]["result_calls"], 0);
        }
        {
            let dir = tempfile::tempdir().unwrap();
            fs::write(
                dir.path().join("models.yml"),
                models_with_cost(json!({"input":2.0,"cacheRead":0.2,"output":8.0})),
            )
            .unwrap();
            let mut store = open_store(&dir.path().join("stats.db")).unwrap();
            let now = chrono::Utc::now().timestamp_millis();
            let rates = Rates::load(&store.models_path);
            let completion = json!({"tool_calls":[
                {"function":{"name":"read","arguments":"private-arguments"}},
                {"function":{"name":"bash","arguments":"{}"}}
            ]});
            let mut first = fixture("one", now - 1000);
            first.session_file = Some("/missing/session.jsonl".into());
            snapshot_for(&rates, &mut first);
            store.insert(&first, &completion).unwrap();
            store
                .link("one", Path::new("/missing/session.jsonl"))
                .unwrap();
            let responses = json!([{"type":"function_call","name":"read","arguments":"{}"}]);
            for n in 0..501 {
                let mut r = fixture(&format!("response-{n}"), now);
                r.api = "responses".into();
                r.cwd = "/other/project".into();
                r.model_reference = "other/primary".into();
                r.input_tokens = None;
                r.output_tokens = None;
                r.cached_tokens = None;
                snapshot_for(&rates, &mut r);
                store.insert(&r, &responses).unwrap();
            }
            let mut failed = fixture("failed", now);
            failed.status = "aborted".into();
            snapshot_for(&rates, &mut failed);
            store
                .insert(
                    &failed,
                    &json!({"output":[{"type":"function_call","name":"rg","arguments":"中😀"}]}),
                )
                .unwrap();
            store
                .insert(&fixture("future", now + 1), &responses)
                .unwrap();
            store
                .insert(&fixture("old", now - 3_600_001), &responses)
                .unwrap();
            let tools = store.tools(Range::Hour, now).unwrap();
            assert_eq!(tools["summary"]["calls"], 504);
            assert_eq!(tools["requests_with_tools"], 503);
            assert_eq!(tools["partial_requests"], 1);
            assert_eq!(tools["summary"]["priced"], 3);
            assert_eq!(tools["summary"]["unpriced"], 501);
            assert_eq!(tools["summary"]["tokens"], 240.0);
            assert!((tools["summary"]["cost"].as_f64().unwrap() - 0.000432).abs() < 1e-12);
            let read = tools["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|g| g["tool"] == "read")
                .unwrap();
            assert_eq!(read["calls"], 502);
            assert_eq!(read["tokens"], 60.0);
            assert_eq!(read["models"].as_array().unwrap().len(), 2);
            assert!(tools["summary"]["errors"].is_null());
            assert!(!tools.to_string().contains("private-arguments"));
            assert!(!tools.to_string().contains("private-output"));
            let projects = store.projects(Range::Hour, now).unwrap();
            assert_eq!(projects["summary"]["requests"], 503);
            assert_eq!(projects["projects"].as_array().unwrap().len(), 2);
            let p = projects["projects"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["key"] == "/tmp/project")
                .unwrap();
            assert_eq!(p["sessions"], 1);
            assert_eq!(p["requests_without_session"], 1);
            assert_eq!(p["requests"], 2);
            assert!(!projects.to_string().contains("private-output"));
            let empty = store.tools(Range::Hour, now - 7_200_000).unwrap();
            assert_eq!(empty["summary"]["cost"], 0.0);
            assert_eq!(empty["summary"]["tokens"], 0.0);
            assert!(empty["tools"].as_array().unwrap().is_empty());
        }
        {
            let dir = tempfile::tempdir().unwrap();
            let mut store = open_store(&dir.path().join("stats.db")).unwrap();
            let now = chrono::Utc::now().timestamp_millis();
            let req = fixture("exec-only-req", now - 1000);
            store.insert(&req, &Value::Null).unwrap();
            store
                .tool(&crate::ToolCall {
                    request_key: Some("exec-only-req"),
                    session_file: Path::new("/tmp/session.jsonl"),
                    call_id: "call-exec",
                    tool: "eval",
                    status: crate::ToolStatus::Error,
                    error_message: Some("boom"),
                    timestamp: now - 500,
                    duration_ms: 42.0,
                    result_chars: Some(128),
                })
                .unwrap();
            let report = store.tools(Range::Hour, now).unwrap();
            let tools = report["tools"].as_array().unwrap();
            let eval_row = tools.iter().find(|t| t["tool"] == "eval").unwrap();
            assert_eq!(eval_row["executions"], 1);
            assert_eq!(eval_row["errors"], 1);
            assert_eq!(eval_row["calls"], 0);
            assert_eq!(eval_row["models"].as_array().unwrap().len(), 1);
            assert_eq!(eval_row["models"][0]["executions"], 1);
        }
    }
}
