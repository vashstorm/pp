mod journal_cases;
mod recompress_cases;
mod replay_cases;
mod workflow_cases;

use super::*;
use pp_core::session_jsonl::Reader as SessionReader;
use std::fs;
use std::io::BufReader;

fn plan_workflow() -> WorkflowState {
    WorkflowState {
        mode: WorkMode::Plan,
        plan: Some(pp_core::plan::PlanDocument {
            id: "0123456789abcdef0123456789abcdef".into(),
            file_name: None,
            location: pp_core::plan::PlanLocation::Drafts,
            approved_tasks: None,
            title: "Create file".into(),
            content: "- [ ] Create hello.txt; done when bytes match.\n".into(),
            status: pp_core::plan::PlanStatus::Ready,
            origin_prompt: "Create hello.txt".into(),
        }),
        ..Default::default()
    }
}

fn test_metadata(dir: &std::path::Path) -> Metadata<'_> {
    Metadata {
        role_route: None,
        cwd: dir,
        model_reference: "fixture/primary",
        think_level: ThinkLevel::None,
        edit_mode: EditMode::Replace,
        tool_limits: ToolLimits::default(),
        base_system: "system",
        prompt_source: None,
    }
}

pub(super) fn rewrite_records(path: &Path, mutate: impl Fn(&mut serde_json::Value)) {
    let mut out = String::new();
    for line in read_log(path).lines() {
        let mut record: serde_json::Value = serde_json::from_str(line).unwrap();
        mutate(&mut record);
        if record.is_null() {
            continue;
        }
        out.push_str(&record.to_string());
        out.push('\n');
    }
    write_log(path, &out);
}

fn read_only(path: &Path, journal: &mut SessionJournal) {
    journal.use_read_only_file(path);
}

// Tests observe logical records; physical bytes and cursor assertions still read the file
// directly.
pub(crate) fn read_log(path: &Path) -> String {
    let mut reader = SessionReader::new(BufReader::new(File::open(path).unwrap()));
    let mut line = Vec::new();
    let mut result = Vec::new();
    while reader.read_record(&mut line).unwrap() != 0 {
        result.extend_from_slice(&line);
    }
    String::from_utf8(result).unwrap()
}

pub(super) fn encode_zstd_log(text: &str) -> Vec<u8> {
    let mut storage = Storage::default();
    let mut encoder = FrameEncoder::new();
    let mut output = Vec::new();
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if !line.ends_with('\n') {
            let mut framed = line.as_bytes().to_vec();
            framed.push(b'\n');
            let frame = encoder.encode(&framed).unwrap();
            output.extend_from_slice(&frame[..frame.len() / 2]);
            continue;
        }
        let raw = match serde_json::from_str::<serde_json::Value>(line) {
            Ok(mut value) => {
                let mut bytes = if index == 0 {
                    if value["version"] == 3 {
                        value.as_object_mut().unwrap().remove("version");
                    }
                    serde_json::to_vec(&value).unwrap()
                } else {
                    storage.encode(&value).unwrap()
                };
                bytes.push(b'\n');
                bytes
            }
            Err(_) => line.as_bytes().to_vec(),
        };
        let frame = encoder.encode(&raw).unwrap();
        output.extend_from_slice(frame);
    }
    output
}

pub(crate) fn write_log(path: &Path, text: &str) {
    fs::write(path, encode_zstd_log(text)).unwrap();
}
