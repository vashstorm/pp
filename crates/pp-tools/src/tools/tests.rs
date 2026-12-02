use super::*;
use pp_core::plan::PlanLocation;
use std::{fs, sync::mpsc::sync_channel};
mod artifact_cases;
mod background_cases;
mod definition_revision_cases;
mod edit_cases;
mod embedded_shell;
mod eval_cases;
mod file_cases;
mod lsp_cases;
mod lsp_save_cases;
mod pipeline;
mod policy_cases;
mod sandbox_cases;
mod shell_display_cases;
mod streaming_cases;
mod todo_cases;
mod wait_cases;
mod web_search_cases;

fn execute(tools: &Tools, name: &str, args: Value) -> Value {
    let workflow = WorkflowState::default();
    let token = CancellationToken::new();
    let execution = tools.execute(
        name,
        &args.to_string(),
        "test-call",
        ToolPolicy::Execute {
            workflow: &workflow,
        },
        &token,
        &mut |_| {},
    );
    assert!(
        execution.stop_error.is_none(),
        "unexpected cleanup failure: {:?}",
        execution.stop_error
    );
    serde_json::from_str(&execution.output).unwrap()
}
fn read_content(tools: &Tools, path: &str) -> (String, bool) {
    let read = execute(tools, "read", json!({"path": path}));
    assert_eq!(read["ok"], true, "{read}");
    (
        read["content"].as_str().unwrap().to_owned(),
        read["truncated"].as_bool().unwrap(),
    )
}

// The escape fixture must sit outside both the workspace and the managed temp root (`/tmp`), otherwise the save layer
// treats it as a temp-root target and allows the write; `/var/tmp` is writable on macOS and Linux and lies outside both
// managed roots.
pub(super) fn outside_dir() -> tempfile::TempDir {
    tempfile::Builder::new().tempdir_in("/var/tmp").unwrap()
}

fn row_text(content: &str) -> Vec<&str> {
    content
        .lines()
        .filter(|line| !line.starts_with('['))
        .map(|line| line.split_once(':').unwrap().1)
        .collect()
}

fn hashline_args(content: &str, operations: &str) -> Value {
    json!({"input":format!("{}\n{operations}", content.lines().next().unwrap())})
}

fn background_wait(tools: &Tools, id: &str, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let snapshot = execute(tools, "bash_task", json!({"task_id":id,"action":"status"}));
        if ready(&snapshot) {
            return snapshot;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "background task did not reach expected state: {snapshot}"
        );
        thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn background_marker(path: &Path) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && !text.is_empty()
        {
            return text;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "missing marker: {}",
            path.display()
        );
        thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn wait_until_gone(pid: u32, what: &str) {
    use rustix::process::{Pid, test_kill_process};
    let pid = Pid::from_raw(pid as i32).expect("positive pid");
    for _ in 0..1000 {
        if test_kill_process(pid).is_err() {
            return;
        }
        thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("{what} (pid {pid}) still alive after cancellation");
}

fn plan_document() -> pp_core::plan::PlanDocument {
    pp_core::plan::PlanDocument::new().unwrap()
}

fn assert_started_finished_pairs(events: &[AgentEvent], expected_calls: usize) {
    let mut started = Vec::new();
    let mut finished = Vec::new();
    for event in events {
        match event {
            AgentEvent::ToolStarted { id, .. } => started.push(id.clone()),
            AgentEvent::ToolFinished { id, .. } => finished.push(id.clone()),
            _ => panic!("unexpected event during denied tool call"),
        }
    }
    assert_eq!(started.len(), expected_calls, "{started:?}");
    assert_eq!(started, finished);
}

struct ChunkedReader<'a> {
    remaining: &'a [u8],
    chunk_size: usize,
}

impl Read for ChunkedReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.remaining.len().min(buffer.len()).min(self.chunk_size);
        buffer[..count].copy_from_slice(&self.remaining[..count]);
        self.remaining = &self.remaining[count..];
        Ok(count)
    }
}

fn stream_capture(bytes: &[u8], chunk_size: usize) -> (String, bool, usize) {
    let mut reader = ChunkedReader {
        remaining: bytes,
        chunk_size,
    };
    let (sender, receiver) = sync_channel(16);
    let mut text = String::new();
    let mut captured = StreamText::default();
    let mut received = 0;
    let truncated = thread::scope(|scope| {
        let reader = &mut reader;
        let worker = scope.spawn(move || {
            drain_pipe(
                reader,
                OutputStream::Stdout,
                sender,
                &std::sync::atomic::AtomicBool::new(false),
            )
        });
        for (stream, bytes) in receiver {
            assert!(matches!(stream, OutputStream::Stdout));
            assert!(bytes.len() <= PIPE_CHUNK_SIZE);
            received += bytes.len();
            text.push_str(&captured.append_delta(&bytes));
        }
        text.push_str(&captured.finish_delta());
        worker.join().unwrap().unwrap()
    });
    assert!(
        reader.remaining.is_empty(),
        "over-limit bytes must be drained"
    );
    (text, truncated, received)
}

// ---------------------------------------------------------------------
// todo routing policy, plan adapter and finished-plan detach
// ---------------------------------------------------------------------

/// Registered executing/finished plan fixture: canonical entry under an isolated plan home,
/// matching file on disk, and a workflow binding the document with its projected todos.
fn plan_todo_fixture(
    dir: &tempfile::TempDir,
    file_name: &str,
    status: PlanStatus,
    content: &str,
) -> (Tools, pp_core::plan::PlanDocument, WorkflowState) {
    let mut tools = Tools::new(dir.path().into(), EditMode::Replace).unwrap();
    tools.set_plan_home(dir.path()).unwrap();
    let location = if status == PlanStatus::Completed {
        PlanLocation::Done
    } else {
        PlanLocation::Drafts
    };
    let mut document = pp_core::plan::PlanDocument::new().unwrap();
    document.revision = 1;
    document.title = "Todo integration".into();
    document.content = content.to_owned();
    document.origin_prompt = "original task".into();
    document.file_name = Some(file_name.to_owned());
    document.location = location;
    document.status = status;
    document.approved_tasks = Some(
        pp_core::plan::plan_tasks(content)
            .iter()
            .map(|task| task.text.clone())
            .collect(),
    );
    let workspace = tools.plan_store().open_or_create().unwrap();
    {
        let _lock = plan_catalog::PlanCatalogLock::acquire(&workspace).unwrap();
        let snapshot = plan_catalog::load_catalog(&workspace).unwrap();
        let mut catalog = snapshot.catalog;
        catalog.entries.push(plan_catalog::PlanCatalogEntry {
            id: document.id.clone(),
            file_name: file_name.to_owned(),
            location,
            deleted: false,
            deleted_file_identity: None,
        });
        plan_catalog::save_catalog(&workspace, snapshot.raw.as_deref(), &catalog).unwrap();
    }
    let path = pp_core::plan::path_for(file_name, location);
    let target = workspace.target(std::path::Path::new(&path), true).unwrap();
    target.save_new(content.as_bytes()).unwrap();
    let workflow = WorkflowState {
        mode: WorkMode::Execute,
        plan: Some(document.clone()),
        review: None,
        todos: todo::project_plan_todos(&document, &[], false).unwrap(),
        todo_plan_id: Some(document.id.clone()),
    };
    (tools, document, workflow)
}

fn todo_call(tools: &Tools, workflow: &WorkflowState, arguments: Value) -> ToolExecution {
    let token = CancellationToken::new();
    tools.execute(
        "todo",
        &arguments.to_string(),
        "todo-call",
        ToolPolicy::Execute { workflow },
        &token,
        &mut |_| {},
    )
}
