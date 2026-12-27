use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Python,
    JavaScript,
}

impl Language {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Python => "py",
            Self::JavaScript => "js",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Python => "Python",
            Self::JavaScript => "JavaScript",
        }
    }
}

#[derive(Debug)]
pub(super) enum KernelFrame {
    Started,
    Stdout {
        id: String,
        data: String,
    },
    Stderr {
        id: String,
        data: String,
    },
    RawStdout(Vec<u8>),
    RawStderr(Vec<u8>),
    Image {
        id: String,
        mime_type: String,
        data: String,
    },
    ToolCall {
        id: String,
        call_id: String,
        name: String,
        args: Value,
    },
    Error {
        id: String,
        ename: String,
        evalue: String,
        traceback: Vec<String>,
    },
    Done {
        id: String,
        status: String,
        execution_count: u64,
        cancelled: bool,
    },
    Eof,
}

#[derive(Deserialize)]
struct RawFrame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    image: Option<RawImage>,
    #[serde(default)]
    call_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    args: Option<Value>,
    #[serde(default)]
    ename: Option<String>,
    #[serde(default)]
    evalue: Option<String>,
    #[serde(default)]
    traceback: Option<Vec<String>>,
    #[serde(default)]
    status: Option<String>,
    #[serde(rename = "executionCount", default)]
    execution_count: Option<u64>,
    #[serde(default)]
    cancelled: Option<bool>,
}

#[derive(Deserialize)]
struct RawImage {
    #[serde(rename = "mimeType")]
    mime_type: String,
    data: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedImage {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

pub struct CellRequest<'a> {
    pub language: Language,
    pub cwd: &'a Path,
    pub cache_dir: &'a Path,
    pub interpreter: Option<&'a str>,
    pub code: &'a str,
    pub call_id: &'a str,
    pub timeout_seconds: u64,
    pub reset: bool,
    pub sandbox: Option<Arc<pp_sandbox::Policy>>,
}

pub struct CellOutcome {
    pub value: Value,
    pub images: Vec<CapturedImage>,
}

pub(super) fn parse_frame(line: &str) -> Option<KernelFrame> {
    let raw: RawFrame = serde_json::from_str(line).ok()?;
    Some(match raw.kind.as_str() {
        "started" => KernelFrame::Started,
        "stdout" => KernelFrame::Stdout {
            id: raw.id,
            data: raw.data.unwrap_or_default(),
        },
        "stderr" => KernelFrame::Stderr {
            id: raw.id,
            data: raw.data.unwrap_or_default(),
        },
        "image" => {
            let img = raw.image?;
            KernelFrame::Image {
                id: raw.id,
                mime_type: img.mime_type,
                data: img.data,
            }
        }
        "tool_call" => KernelFrame::ToolCall {
            id: raw.id,
            call_id: raw.call_id?,
            name: raw.name?,
            args: raw.args.unwrap_or_else(|| json!({})),
        },
        "error" => KernelFrame::Error {
            id: raw.id,
            ename: raw.ename.unwrap_or_else(|| "Error".to_owned()),
            evalue: raw.evalue.unwrap_or_default(),
            traceback: raw.traceback.unwrap_or_default(),
        },
        "done" => KernelFrame::Done {
            id: raw.id,
            status: raw.status.unwrap_or_else(|| "ok".to_owned()),
            execution_count: raw.execution_count.unwrap_or(0),
            cancelled: raw.cancelled.unwrap_or(false),
        },
        _ => return None,
    })
}
