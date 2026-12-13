use super::*;
use pp_core::events::{AgentEvent, DiffHunk, DiffLine, DiffLineKind, FileDiff, OutputStream};
use pp_tui_render::transcript::Transcript;
use ratatui::{Frame, buffer::Buffer, layout::Rect, style::Style};
use serde_json::json;

pub(super) struct AppearanceGuard(Appearance);

impl AppearanceGuard {
    pub(super) fn push(appearance: Appearance) -> Self {
        let prev = current_appearance();
        set_active_appearance(appearance.theme, appearance.icons, appearance.tools);
        Self(prev)
    }
}

impl Drop for AppearanceGuard {
    fn drop(&mut self) {
        set_active_appearance(self.0.theme, self.0.icons, self.0.tools);
    }
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    p: &Palette,
    appearance: Appearance,
    scroll: &mut PreviewScroll,
    cache: &mut Option<PreviewCache>,
) {
    if area.width < 12 || area.height < 5 {
        scroll.total = 0;
        scroll.visible = 0;
        return;
    }

    let margin = u16::from(area.width >= 24);
    let viewport = Rect::new(
        area.x + margin,
        area.y + 1,
        area.width.saturating_sub(margin * 2),
        area.height.saturating_sub(1),
    );
    if viewport.width < 8 || viewport.height < 3 {
        scroll.total = 0;
        scroll.visible = 0;
        return;
    }
    frame
        .buffer_mut()
        .set_style(viewport, Style::default().bg(p.md_bg).fg(p.md_text));

    let pad = u16::from(viewport.width >= 20);
    let body = Rect::new(
        viewport.x + pad,
        viewport.y,
        viewport.width.saturating_sub(pad * 2),
        viewport.height,
    );
    if body.width < 8 || body.height < 2 {
        scroll.total = 0;
        scroll.visible = 0;
        return;
    }

    let same_model = cache
        .as_ref()
        .is_some_and(|c| c.tools && c.appearance == appearance);
    if same_model {
        if let Some(cached) = cache.as_mut()
            && cached.width != body.width
        {
            let _guard = AppearanceGuard::push(appearance);
            cached.buffer = render_tools_buffer(&mut cached.transcript, body.width, p);
            cached.width = body.width;
        }
    } else {
        let _guard = AppearanceGuard::push(appearance);
        let mut transcript = build_tools_transcript(appearance.theme);
        let buffer = render_tools_buffer(&mut transcript, body.width, p);
        *cache = Some(PreviewCache {
            tools: true,
            appearance,
            width: body.width,
            transcript,
            buffer,
        });
    }

    let scrollbar_area = (margin > 0).then(|| Rect::new(area.right() - 1, body.y, 1, body.height));
    if let Some(cached) = cache.as_ref() {
        super::preview::blit_scrolled_buffer(
            frame,
            body,
            scrollbar_area,
            &cached.buffer,
            p,
            scroll,
        );
    }

    super::preview::draw_header_bar(
        frame,
        Rect::new(area.x, area.y, area.width, 1),
        p,
        appearance.tools.label(),
        appearance.icons.label(),
        appearance.icons,
        Some(scroll),
    );
}

fn build_tools_transcript(theme: Theme) -> Transcript {
    let mut transcript = Transcript::new();
    add_read_group_sample(&mut transcript);
    add_edit_sample(&mut transcript, theme);
    add_bash_sample(&mut transcript);
    add_eval_python_sample(&mut transcript);
    add_rg_sample(&mut transcript);
    add_glob_sample(&mut transcript);
    add_write_sample(&mut transcript, theme);
    add_mcp_sample(&mut transcript);
    add_bash_failed_sample(&mut transcript);
    transcript
}

fn render_tools_buffer(transcript: &mut Transcript, width: u16, p: &Palette) -> Buffer {
    let total_height = transcript
        .measure_height_sync(width)
        .max(1)
        .min(usize::from(u16::MAX)) as u16;
    let buf_area = Rect::new(0, 0, width, total_height);
    let mut buffer = Buffer::empty(buf_area);
    buffer.set_style(buf_area, Style::default().bg(p.md_bg).fg(p.md_text));
    transcript.render_to_buffer_sync(&mut buffer, buf_area, 0);
    buffer
}

pub(super) fn add_read_group_sample(t: &mut Transcript) {
    for (id, path, lines) in [
        ("r1", "crates/pp-config/src/config/theme.rs", 42),
        ("r2", "crates/pp-ui/src/tui/themes.rs", 120),
    ] {
        t.progress(AgentEvent::ToolStarted {
            id: id.into(),
            name: "read".into(),
            arguments: json!({"path": path, "offset": 1, "limit": lines}).to_string(),
        });
        t.progress(AgentEvent::ToolFinished {
            id: id.into(),
            result: json!({"ok": true, "source": path, "lines_read": lines, "content": "ok"}),
        });
    }
}

pub(super) fn add_bash_sample(t: &mut Transcript) {
    t.progress(AgentEvent::ToolStarted {
        id: "b1".into(),
        name: "bash".into(),
        arguments: json!({"command": "cargo nextest run -p pp-ui"}).to_string(),
    });
    t.progress(AgentEvent::ToolOutput {
        id: "b1".into(),
        stream: OutputStream::Stdout,
        text: "running 12 tests\ntest result: ok. 12 passed\n".into(),
    });
    t.progress(AgentEvent::ToolFinished {
        id: "b1".into(),
        result: json!({
            "ok": true,
            "exit_code": 0,
            "stdout": "running 12 tests\ntest result: ok. 12 passed\n",
            "stderr": ""
        }),
    });
}

pub(super) fn add_bash_failed_sample(t: &mut Transcript) {
    t.progress(AgentEvent::ToolStarted {
        id: "b2".into(),
        name: "bash".into(),
        arguments: json!({"command": "cargo check --locked"}).to_string(),
    });
    t.progress(AgentEvent::ToolOutput {
        id: "b2".into(),
        stream: OutputStream::Stderr,
        text: "error[E0308]: mismatched types\n".into(),
    });
    t.progress(AgentEvent::ToolFinished {
        id: "b2".into(),
        result: json!({
            "ok": false,
            "exit_code": 101,
            "stdout": "",
            "stderr": "error[E0308]: mismatched types\n"
        }),
    });
}

pub(super) fn add_eval_python_sample(t: &mut Transcript) {
    let code = "def contrast(l1, l2):\n    return round((l1 + 0.05) / (l2 + 0.05), 2)\nprint(contrast(0.85, 0.04))";
    t.progress(AgentEvent::ToolStarted {
        id: "ev1".into(),
        name: "eval".into(),
        arguments: json!({
            "language": "python",
            "title": "Contrast check",
            "code": code
        })
        .to_string(),
    });
    t.progress(AgentEvent::ToolFinished {
        id: "ev1".into(),
        result: json!({
            "ok": true,
            "language": "python",
            "execution_count": 1,
            "stdout": "9.89\n",
            "stderr": ""
        }),
    });
}

pub(super) fn add_eval_js_sample(t: &mut Transcript, theme: Theme) {
    let code = format!(
        "const preview = {{ theme: \"{}\", fps: 60 }};\nconsole.log(preview.theme);",
        theme.as_str()
    );
    t.progress(AgentEvent::ToolStarted {
        id: "ev2".into(),
        name: "eval".into(),
        arguments: json!({
            "language": "javascript",
            "title": "Theme summary",
            "code": code
        })
        .to_string(),
    });
    t.progress(AgentEvent::ToolFinished {
        id: "ev2".into(),
        result: json!({
            "ok": true,
            "language": "javascript",
            "execution_count": 2,
            "stdout": format!("{}\n", theme.as_str()),
            "stderr": ""
        }),
    });
}

pub(super) fn add_rg_sample(t: &mut Transcript) {
    t.progress(AgentEvent::ToolStarted {
        id: "g1".into(),
        name: "rg".into(),
        arguments: json!({"pattern": "ToolStyle::ALL", "path": "crates"}).to_string(),
    });
    t.progress(AgentEvent::ToolFinished {
        id: "g1".into(),
        result: json!({
            "ok": true,
            "content": "# crates/pp-config/src/config/tool_style.rs\n*16: pub const ALL: [Self; 7]",
            "details": {
                "outputMode": "content",
                "matchCount": 1,
                "fileCount": 1,
                "fileMatches": [{"path": "crates/pp-config/src/config/tool_style.rs"}]
            }
        }),
    });
}

pub(super) fn add_glob_sample(t: &mut Transcript) {
    t.progress(AgentEvent::ToolStarted {
        id: "gl1".into(),
        name: "glob".into(),
        arguments: json!({"pattern": "crates/pp-ui/src/tui/themes/*.rs"}).to_string(),
    });
    t.progress(AgentEvent::ToolFinished {
        id: "gl1".into(),
        result: json!({
            "ok": true,
            "content": "crates/pp-ui/src/tui/themes/preview.rs\ncrates/pp-ui/src/tui/themes/render.rs\ncrates/pp-ui/src/tui/themes/tools_preview.rs",
            "details": {
                "fileCount": 3
            }
        }),
    });
}

pub(super) fn add_write_sample(t: &mut Transcript, theme: Theme) {
    let content = format!(
        "// Generated preview config\npub const ACTIVE_THEME: &str = \"{}\";\n",
        theme.as_str()
    );
    t.progress(AgentEvent::ToolStarted {
        id: "w1".into(),
        name: "write".into(),
        arguments: json!({
            "path": "src/tui/themes/sample.rs",
            "content": content
        })
        .to_string(),
    });
    t.progress(AgentEvent::ToolFinished {
        id: "w1".into(),
        result: json!({
            "ok": true,
            "bytes_written": content.len()
        }),
    });
}

pub(super) fn add_mcp_sample(t: &mut Transcript) {
    t.progress(AgentEvent::ToolStarted {
        id: "m1".into(),
        name: "mcp__memory__search".into(),
        arguments: json!({"query": "themes"}).to_string(),
    });
    t.progress(AgentEvent::ToolFinished {
        id: "m1".into(),
        result: json!({
            "ok": true,
            "result": {"content": [{"type": "text", "text": "matched 3 nodes in pp-ui"}]}
        }),
    });
}

pub(super) fn add_edit_sample(t: &mut Transcript, theme: Theme) {
    t.progress(AgentEvent::ToolStarted {
        id: "e1".into(),
        name: "edit".into(),
        arguments: json!({"path": "src/tui/themes.rs"}).to_string(),
    });
    let lines = vec![
        DiffLine {
            kind: DiffLineKind::Removed,
            old_line: Some(12),
            new_line: None,
            text: "const THEME: &str = \"old\";\n".into(),
        },
        DiffLine {
            kind: DiffLineKind::Added,
            old_line: None,
            new_line: Some(12),
            text: format!("let theme = \"{}\";\n", theme.as_str()),
        },
    ];
    t.progress(AgentEvent::FileChanged {
        id: "e1".into(),
        path: "src/tui/themes.rs".into(),
        diff: FileDiff::Text {
            created: false,
            deleted: false,
            added: 1,
            removed: 1,
            hunks: vec![DiffHunk { lines }],
        },
    });
    t.progress(AgentEvent::ToolFinished {
        id: "e1".into(),
        result: json!({"ok": true}),
    });
}
