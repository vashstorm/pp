use pp_config::config::{IconMode, ToolStyle};
use pp_core::model::ThinkLevel;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use serde_json::Value;
use std::borrow::Cow;

use super::themes;

pub(super) const MCP_LABEL: &str = "mcp";
const MCP_SEPARATOR: &str = " · ";

fn is_mcp_tool(name: &str) -> bool {
    name == "mcp_call" || name.starts_with("mcp__")
}

pub(super) fn accent() -> Color {
    themes::palette().accent
}
pub(super) fn text() -> Color {
    themes::palette().text
}
pub(super) fn activity() -> Color {
    themes::palette().activity
}
pub(super) fn muted() -> Color {
    themes::palette().muted
}
pub(super) fn dim() -> Color {
    themes::palette().dim
}
pub(super) fn code() -> Color {
    themes::palette().code
}
pub(super) fn code_block() -> Color {
    themes::palette().code_block
}
pub(super) fn link() -> Color {
    themes::palette().link
}
pub(super) fn added() -> Color {
    themes::palette().added
}
pub(super) fn md_bg() -> Color {
    themes::palette().md_bg
}
pub(super) fn md_text() -> Color {
    themes::palette().md_text
}
pub(super) fn md_heading() -> Color {
    themes::palette().md_heading
}
pub(super) fn md_code() -> Color {
    themes::palette().md_code
}
pub(super) fn md_strong() -> Color {
    themes::palette().md_strong
}
pub(super) fn md_bullet() -> Color {
    themes::palette().md_bullet
}
pub(super) fn md_border() -> Color {
    themes::palette().md_border
}
pub(super) fn todo_active() -> Color {
    themes::palette().todo_active
}
pub(super) fn error_border() -> Color {
    themes::palette().error_border
}
pub(super) fn removed() -> Color {
    themes::palette().removed
}
pub(super) fn attachment_color() -> Color {
    themes::palette().attachment_color
}
pub(super) fn tool_border() -> Color {
    themes::palette().tool_border
}
pub(super) fn eval_title() -> Color {
    themes::palette().eval_title
}
pub(super) fn eval_py_title() -> Color {
    themes::palette().eval_py_title
}
pub(super) fn eval_js_title() -> Color {
    themes::palette().eval_js_title
}
pub(super) fn mcp_server() -> Color {
    themes::palette().mcp_server
}
pub(super) fn mcp_tool() -> Color {
    themes::palette().mcp_tool
}
pub(super) fn tool_pending_bg() -> Color {
    themes::palette().tool_pending_bg
}
pub(super) fn tool_success_bg() -> Color {
    themes::palette().tool_success_bg
}
pub(super) fn tool_error_bg() -> Color {
    themes::palette().tool_error_bg
}
pub(super) fn ask_bg() -> Color {
    themes::palette().ask_bg
}
pub(super) fn ask_border() -> Color {
    themes::palette().ask_border
}
pub(super) fn ask_tab_bg() -> Color {
    themes::palette().ask_tab_bg
}
pub(super) fn read_text() -> Color {
    themes::palette().read_text
}
pub(super) fn read_summary_path() -> Color {
    themes::palette().accent
}
pub(super) fn read_summary_meta() -> Color {
    themes::palette().read_summary_meta
}
pub(super) fn rg_title() -> Color {
    themes::palette().rg_title
}
pub(super) fn rg_text() -> Color {
    themes::palette().rg_text
}
pub(super) fn rg_meta() -> Color {
    themes::palette().rg_meta
}
pub(super) fn tool_command() -> Color {
    themes::palette().tool_command
}
pub(super) fn edit_text() -> Color {
    themes::palette().edit_text
}
pub(super) fn edit_meta() -> Color {
    themes::palette().edit_meta
}
pub(super) fn edit_added() -> Color {
    themes::palette().edit_added
}
pub(super) fn edit_removed() -> Color {
    themes::palette().edit_removed
}
pub(super) fn edit_keyword() -> Color {
    themes::palette().edit_keyword
}
pub(super) fn edit_type() -> Color {
    themes::palette().edit_type
}
pub(super) fn edit_string() -> Color {
    themes::palette().edit_string
}
pub(super) fn edit_number() -> Color {
    themes::palette().edit_number
}
pub(super) fn syntax_keyword() -> Color {
    themes::palette().syntax_keyword
}
pub(super) fn syntax_comment() -> Color {
    themes::palette().syntax_comment
}
pub(super) fn syntax_function() -> Color {
    themes::palette().syntax_function
}

#[cfg(test)]
pub(super) const WAITING_CLOCK_FRAMES: [char; 12] = [
    '\u{f1456}',
    '\u{f144b}',
    '\u{f144c}',
    '\u{f144d}',
    '\u{f144e}',
    '\u{f144f}',
    '\u{f1450}',
    '\u{f1451}',
    '\u{f1452}',
    '\u{f1453}',
    '\u{f1454}',
    '\u{f1455}',
];

pub(super) fn waiting_clock(milliseconds: u128) -> &'static str {
    const NERD_FRAMES: [&str; 12] = [
        "\u{f1456}",
        "\u{f144b}",
        "\u{f144c}",
        "\u{f144d}",
        "\u{f144e}",
        "\u{f144f}",
        "\u{f1450}",
        "\u{f1451}",
        "\u{f1452}",
        "\u{f1453}",
        "\u{f1454}",
        "\u{f1455}",
    ];
    const ASCII_FRAMES: [&str; 4] = ["|", "/", "-", "\\"];
    if themes::is_ascii() {
        ASCII_FRAMES[(milliseconds / 120 % ASCII_FRAMES.len() as u128) as usize]
    } else {
        NERD_FRAMES[(milliseconds / 120 % NERD_FRAMES.len() as u128) as usize]
    }
}

#[derive(Clone, Copy)]
pub(super) struct ClassicToolTheme {
    pub title: Color,
    pub icon: Color,
    pub border: Color,
    pub bg: Color,
}

pub(super) fn classic_title_colors(accent: Color) -> (Color, Color) {
    use super::transcript::card::tone::mix_rgb;

    // Shift the icon farther toward neutral ink for a stronger lightness difference within the same hue.
    let light = matches!(themes::palette().tool_bg, Color::Rgb(r, g, b) if r.min(g).min(b) >= 128);
    let ink = if light {
        Color::Rgb(0, 0, 0)
    } else {
        Color::Rgb(255, 255, 255)
    };
    let title = if light {
        mix_rgb(accent, ink, 7, 12)
    } else {
        accent
    };
    (title, mix_rgb(title, ink, 3, 5))
}

pub(super) fn classic_tool_theme(name: &str) -> ClassicToolTheme {
    use super::transcript::card::tone::mix_rgb;

    let p = themes::palette();
    // Keep tool hues distinct even in themes that reuse the same color for several roles.
    let accent = match name {
        "read" => Color::Rgb(137, 190, 249),
        "edit" => Color::Rgb(252, 194, 103),
        "write" => Color::Rgb(178, 210, 115),
        "bash" => Color::Rgb(249, 157, 93),
        "bash_task" => Color::Rgb(246, 142, 126),
        "eval" => Color::Rgb(160, 168, 252),
        "rg" => Color::Rgb(105, 220, 166),
        "find" => Color::Rgb(222, 185, 226),
        "glob" => Color::Rgb(204, 170, 235),
        "web_search" => Color::Rgb(100, 201, 239),
        "ask" => Color::Rgb(249, 171, 194),
        "task" => Color::Rgb(187, 146, 252),
        "todo" => Color::Rgb(199, 194, 102),
        "wait" => Color::Rgb(242, 132, 210),
        "lsp" => Color::Rgb(136, 165, 247),
        "plan_search" => Color::Rgb(95, 193, 183),
        "plan_find" => Color::Rgb(155, 179, 198),
        "plan_submit" => Color::Rgb(135, 201, 124),
        name if is_mcp_tool(name) => Color::Rgb(211, 149, 178),
        _ => Color::Rgb(187, 189, 195),
    };
    let (title, icon) = classic_title_colors(accent);
    let (base_bg, base_border) = if name == "eval" {
        (p.eval_bg, p.eval_border)
    } else {
        (p.tool_bg, p.tool_border)
    };
    let border = mix_rgb(base_border, title, 2, 3);
    let bg = mix_rgb(base_bg, title, 1, 10);
    ClassicToolTheme {
        title,
        icon,
        border,
        bg,
    }
}

pub(super) fn tool_accent(name: &str) -> Color {
    if matches!(
        themes::current_tool_style(),
        ToolStyle::Classic | ToolStyle::Classic2
    ) {
        return classic_tool_theme(name).title;
    }
    let p = themes::palette();
    match name {
        "read" => p.read_title,
        "rg" | "plan_search" | "web_search" => p.search_title,
        "find" | "glob" | "plan_find" => p.glob_title,
        "edit" => p.edit_title,
        "write" => p.write_title,
        "bash" | "bash_task" => p.shell_title,
        "eval" => p.eval_title,
        "ask" => p.ask_title,
        "task" => p.status_subagents,
        "todo" | "plan_submit" => p.todo_title,
        name if is_mcp_tool(name) => p.mcp_title,
        _ => p.activity,
    }
}

// Matches the bottom status bar: single-column Nerd Font private use glyphs by default; ASCII mode switches to printable ASCII characters.
// rg takes the Font Awesome magnifier (nf-fa-search, U+F002); everything else uses Material Design glyphs.
pub(super) fn tool_icon_for(name: &str, icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => match name {
            "read" => "\u{f0219}",
            "edit" => "\u{f03eb}",
            "write" => "\u{f0193}",
            "bash" => "\u{f01c1}",
            "bash_task" => "\u{f08d6}",
            "eval" => "\u{f0169}",
            "rg" => "\u{f002}",
            "web_search" => "\u{f059f}",
            "find" | "glob" => "\u{f024b}",
            "ask" => "\u{f02d7}",
            "task" => "\u{f0641}",
            "wait" => "\u{f051b}",
            "lsp" => "\u{f0a48}",
            "plan_search" => "\u{f0232}",
            "plan_find" => "\u{f018b}",
            "plan_submit" => "\u{f012c}",
            "todo" => "\u{f0756}",
            name if is_mcp_tool(name) => "\u{f06a5}",
            _ => "\u{f1064}",
        },
        IconMode::Ascii => match name {
            "read" => "R",
            "edit" => "E",
            "write" => "W",
            "bash" => "$",
            "bash_task" => "&",
            "eval" => "E",
            "rg" => "/",
            "web_search" => "S",
            "find" | "glob" => "*",
            "ask" => "?",
            "task" => "T",
            "wait" => "~",
            "lsp" => "L",
            "plan_search" => "/",
            "plan_find" => "*",
            "plan_submit" => "P",
            "todo" => "#",
            name if is_mcp_tool(name) => "@",
            _ => "$",
        },
    }
}

pub(super) fn tool_icon(name: &str) -> &'static str {
    tool_icon_for(name, themes::current_icons())
}

pub(super) fn done_icon(icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => "\u{f00c}",
        IconMode::Ascii => "+",
    }
}

pub(super) fn fail_icon(icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => "\u{f00d}",
        IconMode::Ascii => "x",
    }
}

pub(super) fn file_icon(path: &str, icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => {
            if path.ends_with(".rs") {
                "\u{f1617} "
            } else {
                "\u{f022e} "
            }
        }
        IconMode::Ascii => "- ",
    }
}

pub(super) fn tool_label(name: &str) -> Cow<'_, str> {
    match name {
        "rg" => "Grep".into(),
        "bash_task" => "Bash task".into(),
        "web_search" => "Web Search".into(),
        "plan_search" => "Plan search".into(),
        "plan_find" => "Plan find".into(),
        "plan_submit" => "Plan submit".into(),
        "lsp" => "LSP".into(),
        _ => match mcp_display_parts(name, &Value::Null) {
            Some((server, tool)) => mcp_label(&server, &tool).into(),
            None => capitalized_name(name),
        },
    }
}

fn capitalized_name(name: &str) -> Cow<'_, str> {
    let name = pp_core::text::display_text(name);
    if let Some(first) = name.chars().next().filter(|c| c.is_lowercase()) {
        return format!("{}{}", first.to_uppercase(), &name[first.len_utf8()..]).into();
    }
    name
}

pub(super) fn mcp_display_parts<'a>(
    name: &'a str,
    arguments: &'a Value,
) -> Option<(Cow<'a, str>, Cow<'a, str>)> {
    let (server, tool) = if name == "mcp_call" {
        let target = arguments["tool"].as_str()?.trim();
        split_mcp_name(target).unwrap_or_else(|| {
            let server = arguments["server"]
                .as_str()
                .map(str::trim)
                .filter(|server| !server.is_empty())
                .unwrap_or("?");
            (server, target)
        })
    } else {
        split_mcp_name(name)?
    };
    (!tool.is_empty()).then(|| (mcp_name_text(server), mcp_name_text(tool)))
}

fn split_mcp_name(name: &str) -> Option<(&str, &str)> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then_some((server, tool))
}

fn mcp_name_text(name: &str) -> Cow<'_, str> {
    let name = pp_core::text::display_text(name);
    if name.contains(['\n', '\t']) {
        return name.replace(['\n', '\t'], " ").into();
    }
    name
}

pub(super) fn mcp_label(server: &str, tool: &str) -> String {
    format!("{MCP_LABEL}{MCP_SEPARATOR}{server}{MCP_SEPARATOR}{tool}")
}

pub(super) fn mcp_target_spans(
    server: Cow<'_, str>,
    tool: Cow<'_, str>,
    tool_color: Color,
) -> [Span<'static>; 4] {
    let title = Style::default().add_modifier(Modifier::BOLD);
    let separator = Style::default().fg(activity());
    [
        Span::styled(MCP_SEPARATOR, separator),
        Span::styled(server.into_owned(), title.fg(mcp_server())),
        Span::styled(MCP_SEPARATOR, separator),
        Span::styled(tool.into_owned(), title.fg(tool_color)),
    ]
}

// Thinking levels use Nerd Font icons throughout and the status bar and role panel share the same glyph set; ASCII mode uses step characters.
pub(super) fn think_icon_for(level: ThinkLevel, icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => match level {
            ThinkLevel::None => "\u{f0766}",
            ThinkLevel::Low => "\u{f0a9f}",
            ThinkLevel::Medium => "\u{f0aa1}",
            ThinkLevel::High => "\u{f0aa3}",
            ThinkLevel::Xhigh => "\u{f0aa5}",
            ThinkLevel::Max => "\u{f06d}",
        },
        IconMode::Ascii => match level {
            ThinkLevel::None => ".",
            ThinkLevel::Low => "1",
            ThinkLevel::Medium => "2",
            ThinkLevel::High => "3",
            ThinkLevel::Xhigh => "4",
            ThinkLevel::Max => "!",
        },
    }
}

pub(super) fn think_icon(level: ThinkLevel) -> &'static str {
    think_icon_for(level, themes::current_icons())
}
