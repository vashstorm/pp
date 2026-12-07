#![allow(dead_code)]

use axum::{body::Body, response::Response};
use pp_test_support::{CapturedRequest, SseWriter, TestServer};
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Child, Command, Output, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

#[path = "cli_agent/auth.rs"]
mod auth;
#[path = "cli_agent/shell_cli.rs"]
mod shell_cli;
#[path = "cli_agent/slash_commands.rs"]
mod slash_commands;
#[path = "cli_agent/stats.rs"]
mod stats;
#[path = "cli_agent/stats_hooks.rs"]
mod stats_hooks;

#[path = "cli_agent/ask.rs"]
mod ask;
#[path = "cli_agent/hooks.rs"]
mod hooks;
#[path = "cli_agent/lsp.rs"]
mod lsp;
#[path = "cli_agent/mcp.rs"]
mod mcp;
#[path = "cli_agent/mcp_remote.rs"]
mod mcp_remote;
#[path = "cli_agent/non_interactive.rs"]
mod non_interactive;
#[path = "cli_agent/non_interactive_v2.rs"]
mod non_interactive_v2;
#[path = "cli_agent/permission.rs"]
mod permission;
#[path = "cli_agent/sandbox.rs"]
mod sandbox;
#[path = "cli_agent/subagents.rs"]
mod subagents;
#[path = "cli_agent/web_search_cases.rs"]
mod web_search_cases;

// Every `/test-*` command is registered only in debug-assertions builds, so these tests compile
// behind the same profile boundary and release test builds no longer require the commands.
#[cfg(debug_assertions)]
#[path = "cli_agent/mock_test.rs"]
mod mock_test;

fn config_path(home: &std::path::Path, name: &str) -> std::path::PathBuf {
    let dir = home.join(".pp/agent");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

// The fixture lets MCP settings arrive alongside other settings; the on-disk file is always separate JSON.
fn write_settings(home: &std::path::Path, text: impl AsRef<str>) -> std::io::Result<()> {
    let text = text.as_ref();
    if let Ok(mut value) = serde_json::from_str::<Value>(text)
        && let Some(servers) = value
            .as_object_mut()
            .and_then(|map| map.remove("mcpServers"))
    {
        std::fs::write(
            config_path(home, "mcp.json"),
            json!({"mcpServers":servers}).to_string(),
        )?;
        return std::fs::write(config_path(home, "settings.yml"), value.to_string());
    }
    std::fs::write(config_path(home, "settings.yml"), text)
}

// User-level hooks live in `~/.pp/agent` next to settings.yml; JSON is valid YAML too.
fn write_hooks(home: &std::path::Path, text: impl AsRef<str>) -> std::io::Result<()> {
    std::fs::write(config_path(home, "hooks.yml"), text.as_ref())
}

// A user Markdown command under the isolated HOME's commands directory.
fn install_command(home: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let dir = config_path(home, "commands");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    path
}

struct Cli(Option<Child>);
impl Cli {
    fn start_with(
        cwd: &std::path::Path,
        prompt: Option<&str>,
        settings: &str,
        models: &str,
    ) -> Self {
        Self::start_with_mode(cwd, prompt, settings, models, &["--yolo"])
    }
    fn start_with_mode(
        cwd: &std::path::Path,
        prompt: Option<&str>,
        settings: &str,
        models: &str,
        extra_args: &[&str],
    ) -> Self {
        write_settings(cwd, settings).unwrap();
        std::fs::write(config_path(cwd, "models.yml"), models).unwrap();
        Self::start_with_existing_files_args(cwd, prompt, extra_args)
    }
    fn start_with_existing_files(cwd: &std::path::Path, prompt: Option<&str>) -> Self {
        Self::start_with_existing_files_args(cwd, prompt, &[])
    }
    fn start_with_existing_files_args(
        cwd: &std::path::Path,
        prompt: Option<&str>,
        extra_args: &[&str],
    ) -> Self {
        let mut args = extra_args.to_vec();
        if let Some(prompt) = prompt {
            args.extend(["--allowed-tools", "*,Task", "-p", prompt]);
        }
        Self::start_env(cwd, cwd, &args, &[])
    }
    // Entry point for an isolated HOME and working directory, or for injecting environment variables
    // such as proxies into a line-mode child process.
    fn start_env(
        cwd: &std::path::Path,
        home: &std::path::Path,
        args: &[&str],
        envs: &[(&str, &str)],
    ) -> Self {
        let non_interactive = args.iter().any(|arg| *arg == "-p" || *arg == "--print");
        let mut command = Command::new(env!("CARGO_BIN_EXE_pp"));
        command
            .current_dir(cwd)
            .env("HOME", home)
            .args(args)
            .envs(envs.iter().copied())
            .stdin(if non_interactive {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Self(Some(command.spawn().unwrap()))
    }
    fn start(server: &TestServer, cwd: &std::path::Path, prompt: Option<&str>) -> Self {
        Self::start_with(cwd, prompt, fixture_settings(), &fixture_models(server))
    }
    fn spawn(cwd: &std::path::Path, args: &[&str], envs: &[(&str, &str)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pp"));
        command
            .current_dir(cwd)
            .env("HOME", cwd)
            .args(args)
            .envs(envs.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Self(Some(command.spawn().unwrap()))
    }
    fn input(&mut self, text: &str) {
        self.0
            .as_mut()
            .unwrap()
            .stdin
            .as_mut()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }
    fn pid(&self) -> u32 {
        self.0.as_ref().unwrap().id()
    }
    fn finish(self) -> Output {
        self.finish_within(Duration::from_secs(5))
    }
    // Mock scenarios run several real agent turns and tool calls; the grace period applies only to these
    // explicit entry points.
    fn finish_within(mut self, timeout: Duration) -> Output {
        self.0.as_mut().unwrap().stdin.take();
        let deadline = Instant::now() + timeout;
        loop {
            if self.0.as_mut().unwrap().try_wait().unwrap().is_some() {
                return self.0.take().unwrap().wait_with_output().unwrap();
            }
            assert!(
                Instant::now() < deadline,
                "CLI did not exit within {timeout:?}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for Cli {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn fixture_settings() -> &'static str {
    "# Application settings for this test process\nrate_limit_retry_budget_seconds: 0\ntools:\n  sandbox:\n    mode: off\n"
}

fn fixture_settings_with_tools(tools_yaml: &str) -> String {
    format!(
        "# Application settings for this test process\nrate_limit_retry_budget_seconds: 0\ntools:\n  sandbox:\n    mode: off\n{tools_yaml}"
    )
}

const FIXTURE_FAST_ROLE: &str = "model_roles:\n  fast: {model: fixture/primary, effort: none}\n";

fn task_fixture_settings() -> String {
    format!("{}{FIXTURE_FAST_ROLE}", fixture_settings())
}

fn task_fixture_settings_with_tools(tools_yaml: &str) -> String {
    format!(
        "{}{FIXTURE_FAST_ROLE}",
        fixture_settings_with_tools(tools_yaml)
    )
}

fn fixture_models(server: &TestServer) -> String {
    format!(
        "# Loopback service for this test process\nproviders:\n  fixture:\n    protocol: completion\n    api_key: fixture-key\n    base_url: http://{}/v1\n    models:\n      primary:\n        model: fixture-model\n",
        server.addr()
    )
}

fn server() -> Arc<TestServer> {
    Arc::new(TestServer::start().unwrap())
}
fn receive(server: &TestServer) -> (CapturedRequest, Value) {
    receive_at(server, "/v1/chat/completions")
}
fn receive_raw(server: &TestServer) -> (CapturedRequest, Value) {
    receive_raw_within(server, Duration::from_secs(10))
}
fn receive_raw_within(server: &TestServer, timeout: Duration) -> (CapturedRequest, Value) {
    // The default parallel profile runs several real binaries and PTYs at once; cold start can exceed
    // 5s while the request still has to arrive deterministically.
    let request = server
        .recv_timeout(timeout)
        .unwrap()
        .expect("missing CLI request");
    let body = request.json().unwrap();
    (request, body)
}
fn task_title_instructions(body: &Value) -> Option<&str> {
    body["instructions"]
        .as_str()
        .or_else(|| body["messages"][0]["content"].as_str())
        .filter(|text| text.starts_with("Generate a short task title"))
}
fn is_task_title(body: &Value) -> bool {
    task_title_instructions(body).is_some()
}
fn receive_at(server: &TestServer, path: &str) -> (CapturedRequest, Value) {
    let (request, body) = receive_raw(server);
    assert_eq!(request.target(), path);
    (request, body)
}

fn chat_chunk(delta: Value, finish: Option<&str>) -> Value {
    json!({
        "id":"chatcmpl-fixture", "object":"chat.completion.chunk",
        "created":1, "model":"fixture-model",
        "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
    })
}

fn try_reply(request: CapturedRequest, mut message: Value) -> std::io::Result<()> {
    let finish_reason = if message.get("tool_calls").is_some() {
        "tool_calls"
    } else {
        "stop"
    };
    if let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) {
        for (index, call) in calls.iter_mut().enumerate() {
            call["index"] = json!(index);
        }
    }
    let mut stream = request.start_sse()?;
    stream.event(&chat_chunk(message, None))?;
    stream.event(&chat_chunk(json!({}), Some(finish_reason)))?;
    stream.frame("[DONE]")?;
    stream.finish();
    Ok(())
}

fn reply(request: CapturedRequest, message: Value) {
    try_reply(request, message).unwrap();
}
fn final_reply(request: CapturedRequest, text: &str) {
    reply(request, json!({"role":"assistant","content":text}));
}
fn call(id: &str, name: &str, args: Value) -> Value {
    json!({"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}})
}
fn calls_reply(request: CapturedRequest, calls: Value) {
    reply(
        request,
        json!({"role":"assistant","content":null,"tool_calls":calls}),
    );
}
fn result(message: &Value, id: &str) -> Value {
    assert_eq!(message["role"], "tool");
    assert_eq!(message["tool_call_id"], id);
    serde_json::from_str(message["content"].as_str().unwrap()).unwrap()
}
fn no_more(server: &TestServer) {
    assert!(
        server
            .recv_timeout(Duration::from_millis(100))
            .unwrap()
            .is_none(),
        "unexpected extra model request"
    );
}

fn no_more_after_exit(server: &TestServer) {
    // An exited CLI cannot produce a late request; snapshot the already captured queue instead of sleeping.
    assert!(
        server.try_recv().unwrap().is_none(),
        "unexpected extra model request after process exit"
    );
}

fn authorization(request: &CapturedRequest) -> String {
    request
        .headers()
        .get("authorization")
        .expect("authenticated requests must carry Authorization")
        .to_str()
        .unwrap()
        .to_owned()
}

fn response_models(server: &TestServer, protocol: Option<&str>) -> String {
    let mut provider = json!({
        "api_key": "fixture-key",
        "base_url": format!("http://{}/v1", server.addr()),
        "models": {"primary": { "model": "fixture-model"}}
    });
    if let Some(protocol) = protocol {
        provider["protocol"] = json!(protocol);
    }
    json!({"providers": {"fixture": provider}}).to_string()
}

fn response_body(output: Value) -> Value {
    // Required fields follow async-openai 0.42.2 types/responses/response.rs.
    json!({
        "id": "resp-fixture",
        "object": "response",
        "created_at": 1,
        "model": "fixture-model",
        "status": "completed",
        "output": output
    })
}

fn try_response_reply(request: CapturedRequest, output: Value) -> std::io::Result<()> {
    let mut stream = request.start_sse()?;
    let mut sequence = 0;
    for (output_index, item) in output.as_array().unwrap().iter().enumerate() {
        if let Some(parts) = item["content"].as_array() {
            for (content_index, part) in parts.iter().enumerate() {
                let (event_type, text) = match part["type"].as_str() {
                    Some("output_text") => ("response.output_text.delta", part["text"].as_str()),
                    Some("refusal") => ("response.refusal.delta", part["refusal"].as_str()),
                    _ => continue,
                };
                stream.event(&json!({
                    "type":event_type, "sequence_number":sequence,
                    "item_id":item["id"], "output_index":output_index,
                    "content_index":content_index, "delta":text.unwrap(),
                    "logprobs":[]
                }))?;
                sequence += 1;
                stream.event(&json!({
                    "type":"response.content_part.done", "sequence_number":sequence,
                    "item_id":item["id"], "output_index":output_index,
                    "content_index":content_index, "part":part
                }))?;
                sequence += 1;
            }
        }
        stream.event(&json!({
            "type":"response.output_item.done", "sequence_number":sequence,
            "output_index":output_index, "item":item
        }))?;
        sequence += 1;
    }
    stream.event(&json!({
        "type":"response.completed", "sequence_number":sequence,
        "response":response_body(output)
    }))?;
    stream.finish();
    Ok(())
}

fn response_reply(request: CapturedRequest, output: Value) {
    try_response_reply(request, output).unwrap();
}

fn response_message(id: &str, content: Value) -> Value {
    json!({
        "type": "message",
        "id": id,
        "role": "assistant",
        "phase": "final_answer",
        "status": "completed",
        "content": content
    })
}

fn response_text(text: &str) -> Value {
    json!({"type": "output_text", "text": text, "annotations": [], "logprobs": null})
}

fn response_final(request: CapturedRequest, text: &str) {
    response_reply(
        request,
        json!([response_message("msg-final", json!([response_text(text)]))]),
    );
}

fn response_call(id: &str, name: &str, args: Value) -> Value {
    json!({
        "type": "function_call",
        "id": format!("fc-{id}"),
        "call_id": id,
        "name": name,
        "arguments": args.to_string(),
        "status": "completed"
    })
}

fn response_result(item: &Value, id: &str) -> Value {
    assert_eq!(item["type"], "function_call_output");
    assert_eq!(item["call_id"], id);
    serde_json::from_str(item["output"].as_str().unwrap()).unwrap()
}

fn response_user(item: &Value, expected: &str) {
    assert_eq!(item["role"], "user");
    match &item["content"] {
        Value::String(text) => assert_eq!(text, expected),
        Value::Array(parts) => {
            assert_eq!(parts.len(), 1);
            assert_eq!(parts[0]["type"], "input_text");
            assert_eq!(parts[0]["text"], expected);
        }
        content => panic!("unexpected user content: {content}"),
    }
}

fn slash_provider(server: &TestServer, id: &str, protocol: &str, models: Value) -> Value {
    json!({
        "protocol": protocol,
        "api_key": format!("{id}-key"),
        "base_url": format!("http://{}/v1", server.addr()),
        "models": models
    })
}

fn slash_message_text(item: &Value) -> String {
    match &item["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|part| match part["type"].as_str().unwrap() {
                "input_text" | "output_text" => part["text"].as_str().unwrap(),
                "refusal" => part["refusal"].as_str().unwrap(),
                other => panic!("unexpected text content type: {other}"),
            })
            .collect(),
        content => panic!("unexpected message content: {content}"),
    }
}

fn slash_assert_message(item: &Value, role: &str, text: &str) {
    assert_eq!(item["role"], role);
    assert_eq!(slash_message_text(item), text);
}

fn slash_assert_portable(input: &[Value]) {
    for item in input {
        assert_ne!(item["type"], "reasoning");
        for field in [
            "id",
            "status",
            "namespace",
            "caller",
            "async",
            "phase",
            "encrypted_content",
        ] {
            assert!(
                item.get(field).is_none_or(Value::is_null),
                "nonportable {field}: {item}"
            );
        }
    }
}

fn slash_response_batch() -> Value {
    let mut commentary = response_message(
        "msg-commentary",
        json!([response_text("response commentary")]),
    );
    commentary["phase"] = json!("commentary");
    json!([
        commentary,
        response_call("response-write", "write", json!({"path":"response.txt","content":"beta"})),
        {
            "type": "reasoning",
            "id": "reasoning-private-id",
            "summary": [
                {"type":"summary_text","text":"summary one"},
                {"type":"summary_text","text":"summary two"}
            ],
            "content": [{"type":"reasoning_text","text":"reasoning plain"}],
            "encrypted_content": "opaque-switch-marker",
            "status": "completed"
        },
        response_message("msg-mixed", json!([
            response_text("before"),
            {"type":"refusal","refusal":"refused"},
            response_text("after")
        ])),
        response_call("response-read", "read", json!({"path":"response.txt"}))
    ])
}

fn slash_assert_response_calls(items: &[Value], calls: &Value) {
    assert_eq!(items.len(), calls.as_array().unwrap().len());
    for (item, call) in items.iter().zip(calls.as_array().unwrap()) {
        assert_eq!(item["type"], "function_call");
        assert_eq!(item["call_id"], call["id"]);
        assert_eq!(item["name"], call["function"]["name"]);
        assert_eq!(item["arguments"], call["function"]["arguments"]);
    }
}

fn slash_assert_merged_response_batch(message: &Value) {
    slash_assert_message(
        message,
        "assistant",
        "response commentary\nsummary one\nsummary two\nreasoning plain\nbeforerefusedafter",
    );
    assert_eq!(
        message["tool_calls"],
        json!([
            call(
                "response-write",
                "write",
                json!({"path":"response.txt","content":"beta"})
            ),
            call("response-read", "read", json!({"path":"response.txt"}))
        ])
    );
}

const PROCESS_DEADLINE: Duration = Duration::from_secs(10);

// Wait for bash to write the PID marker files: the deterministic barrier into the execution stage.
// CLI and TUI tests share it; background and cancellation paths use it as a process-level barrier.
fn cancel_wait_pid_files(project: &std::path::Path, names: &[&str]) {
    let deadline = Instant::now() + PROCESS_DEADLINE;
    loop {
        if names.iter().all(|name| project.join(name).is_file()) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "bash PID marker did not appear: {names:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn cancel_wait_pid_dead(path: &std::path::Path) {
    let pid: i32 = std::fs::read_to_string(path)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    let deadline = Instant::now() + PROCESS_DEADLINE;
    while rustix::process::test_kill_process(pid).is_ok() {
        assert!(
            Instant::now() < deadline,
            "process {pid:?} is still running"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

// The bash scratch directory is created under the task cwd; finishing or cancelling must clean it up.
fn cancel_assert_no_scratch(project: &std::path::Path) {
    let deadline = Instant::now() + PROCESS_DEADLINE;
    loop {
        let leftover: Vec<_> = std::fs::read_dir(project)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(".pp-tmp-"))
            .collect();
        if leftover.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "bash scratch directory was not cleaned up: {leftover:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

// Session logs are written one shared-value table per line; these helpers are the test side's only
// decode/encode entry points, so assertions must inspect logical records, never raw disk lines.
fn session_text(path: &std::path::Path) -> String {
    let mut reader = pp_core::session_jsonl::Reader::new(std::io::BufReader::new(
        std::fs::File::open(path).unwrap(),
    ));
    let mut line = Vec::new();
    let mut result = Vec::new();
    while reader.read_record(&mut line).unwrap() != 0 {
        result.extend_from_slice(&line);
    }
    String::from_utf8(result).unwrap()
}

// A trailing record without a final newline is the only tolerated corruption and is dropped on read.
fn records(path: &std::path::Path) -> Vec<Value> {
    let text = session_text(path);
    let terminated = match text.rfind('\n') {
        Some(index) if !text.ends_with('\n') => &text[..index + 1],
        _ => text.as_str(),
    };
    terminated
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("invalid record line: {error}"))
        })
        .collect()
}

// Rewrite the whole log: keep the header line verbatim and re-encode the remaining logical lines with
// the new shared-value table as concatenated Zstd frames.
fn write_session_text(path: &std::path::Path, text: &str) {
    use pp_core::jsonl_frame::FrameEncoder;

    let mut storage = pp_core::session_jsonl::Storage::default();
    let mut encoder = FrameEncoder::new();
    let mut output = Vec::new();
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let mut record = Vec::new();
        if index == 0 {
            record.extend_from_slice(line.as_bytes());
        } else if let Ok(value) = serde_json::from_str::<Value>(line) {
            record.extend(storage.encode(&value).unwrap());
            if line.ends_with('\n') {
                record.push(b'\n');
            }
        } else {
            record.extend_from_slice(line.as_bytes());
        }
        if line.ends_with('\n') {
            output.extend_from_slice(encoder.encode(&record).unwrap());
        } else {
            // Preserve an incomplete trailing record as a truncated Zstd frame so readers drop it.
            record.push(b'\n');
            let frame = encoder.encode(&record).unwrap();
            let keep = frame.len().saturating_sub(2).max(5);
            output.extend_from_slice(&frame[..keep]);
        }
    }
    std::fs::write(path, output).unwrap();
}

// Outside-workspace fixture: directories under the managed temp root (`/tmp`) are still writable targets
// for the save layer, so escape assertions must land outside both managed roots; `/var/tmp` is writable
// on macOS and Linux and sits outside them.
fn outside_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new().tempdir_in("/var/tmp").unwrap()
}

#[path = "cli_agent/context.rs"]
mod context;
#[path = "cli_agent/project_instructions.rs"]
mod project_instructions;
#[path = "cli_agent/streaming.rs"]
mod streaming;
#[path = "cli_agent/system_prompt.rs"]
mod system_prompt;
#[path = "cli_agent/think.rs"]
mod think;
#[cfg(unix)]
#[path = "cli_agent/tui.rs"]
mod tui;

#[path = "cli_agent/skills.rs"]
mod skills;

#[path = "cli_agent/session.rs"]
mod session;

#[path = "cli_agent/resume_cli.rs"]
mod resume_cli;

#[path = "cli_agent/logging.rs"]
mod logging;

#[path = "cli_agent/todo.rs"]
mod todo;

#[path = "cli_agent/command_cases.rs"]
mod command_cases;

#[path = "cli_agent/model_switch_cases.rs"]
mod model_switch_cases;

#[path = "cli_agent/model_arg_cases.rs"]
mod model_arg_cases;

#[path = "cli_agent/response_cases.rs"]
mod response_cases;

#[path = "cli_agent/tool_cases.rs"]
mod tool_cases;

#[path = "cli_agent/retry_cases.rs"]
mod retry_cases;

#[path = "cli_agent/config_model_cases.rs"]
mod config_model_cases;

#[path = "cli_agent/config_error_cases.rs"]
mod config_error_cases;

#[path = "cli_agent/sqlite.rs"]
mod sqlite;

#[path = "cli_agent/fallback_cases.rs"]
mod fallback_cases;
#[path = "cli_agent/plugins.rs"]
mod plugins;
