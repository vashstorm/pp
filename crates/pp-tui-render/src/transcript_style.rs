use pp_config::config::{IconMode, ToolStyle};
use pp_core::model::ThinkLevel;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use serde_json::Value;
use std::borrow::Cow;

use crate::{theme, transcript::card::tone::mix_rgb};

pub const MCP_LABEL: &str = "mcp";
/// Appearance-only tool key for user-typed `!command` cards; the executed tool is still `bash`.
pub const USER_SHELL_TOOL: &str = "user_shell";

pub(crate) fn is_mcp_tool(name: &str) -> bool {
    name == "mcp_call" || name.starts_with("mcp__")
}

pub fn accent() -> Color {
    theme::palette().accent
}
pub fn text() -> Color {
    theme::palette().text
}
pub fn activity() -> Color {
    theme::palette().activity
}
pub fn muted() -> Color {
    theme::palette().muted
}
pub fn dim() -> Color {
    theme::palette().dim
}
pub fn code() -> Color {
    theme::palette().code
}
pub fn code_block() -> Color {
    theme::palette().code_block
}
pub fn link() -> Color {
    theme::palette().link
}
pub fn added() -> Color {
    theme::palette().added
}
pub fn md_bg() -> Color {
    theme::palette().md_bg
}
pub fn md_text() -> Color {
    theme::palette().md_text
}
pub fn md_heading() -> Color {
    theme::palette().md_heading
}
pub fn md_code() -> Color {
    theme::palette().md_code
}
pub fn md_strong() -> Color {
    theme::palette().md_strong
}
pub fn md_bullet() -> Color {
    theme::palette().md_bullet
}
pub fn md_border() -> Color {
    theme::palette().md_border
}
pub fn todo_active() -> Color {
    theme::palette().todo_active
}
pub fn error_border() -> Color {
    theme::palette().error_border
}
pub fn removed() -> Color {
    theme::palette().removed
}
pub fn attachment_color() -> Color {
    theme::palette().attachment_color
}
pub fn tool_border() -> Color {
    theme::palette().tool_border
}
pub fn eval_title() -> Color {
    theme::palette().eval_title
}
pub fn eval_py_title() -> Color {
    theme::palette().eval_py_title
}
pub fn eval_js_title() -> Color {
    theme::palette().eval_js_title
}
pub fn mcp_server() -> Color {
    theme::palette().mcp_server
}
pub fn mcp_tool() -> Color {
    theme::palette().mcp_tool
}
pub fn tool_pending_bg() -> Color {
    theme::palette().tool_pending_bg
}
pub fn tool_success_bg() -> Color {
    theme::palette().tool_success_bg
}
pub fn tool_error_bg() -> Color {
    theme::palette().tool_error_bg
}
pub fn ask_bg() -> Color {
    theme::palette().ask_bg
}
pub fn ask_border() -> Color {
    theme::palette().ask_border
}
pub fn ask_tab_bg() -> Color {
    theme::palette().ask_tab_bg
}
pub fn read_text() -> Color {
    theme::palette().read_text
}
pub fn read_summary_path() -> Color {
    theme::palette().accent
}
pub fn read_summary_meta() -> Color {
    theme::palette().read_summary_meta
}
pub fn rg_title() -> Color {
    theme::palette().rg_title
}
pub fn rg_text() -> Color {
    theme::palette().rg_text
}
pub fn rg_meta() -> Color {
    theme::palette().rg_meta
}
pub fn tool_command() -> Color {
    theme::palette().tool_command
}
pub fn edit_text() -> Color {
    theme::palette().edit_text
}
pub fn edit_meta() -> Color {
    theme::palette().edit_meta
}
pub fn edit_added() -> Color {
    theme::palette().edit_added
}
pub fn edit_removed() -> Color {
    theme::palette().edit_removed
}
pub fn edit_keyword() -> Color {
    theme::palette().edit_keyword
}
pub fn edit_type() -> Color {
    theme::palette().edit_type
}
pub fn edit_string() -> Color {
    theme::palette().edit_string
}
pub fn edit_number() -> Color {
    theme::palette().edit_number
}
pub fn syntax_keyword() -> Color {
    theme::palette().syntax_keyword
}
pub fn syntax_comment() -> Color {
    theme::palette().syntax_comment
}
pub fn syntax_function() -> Color {
    theme::palette().syntax_function
}

#[cfg(any(test, feature = "test-support"))]
pub const WAITING_CLOCK_FRAMES: [char; 12] = [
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

pub fn waiting_clock(milliseconds: u128) -> &'static str {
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
    const UNICODE_FRAMES: [&str; 4] = ["◴", "◷", "◶", "◵"];
    const ASCII_FRAMES: [&str; 4] = ["|", "/", "-", "\\"];
    let frames: &[&str] = match theme::current_icons() {
        IconMode::Nerd => &NERD_FRAMES,
        IconMode::Unicode => &UNICODE_FRAMES,
        IconMode::Ascii => &ASCII_FRAMES,
    };
    frames[(milliseconds / 120 % frames.len() as u128) as usize]
}

#[derive(Clone, Copy)]
pub struct ClassicToolTheme {
    pub title: Color,
    pub icon: Color,
    pub border: Color,
    pub bg: Color,
}

fn classic_light_background() -> bool {
    matches!(theme::palette().tool_bg, Color::Rgb(r, g, b) if r.min(g).min(b) >= 128)
}

pub fn classic_title_colors(title: Color, icon: Color) -> (Color, Color) {
    if classic_light_background() {
        let shade = |color| mix_rgb(color, Color::Rgb(0, 0, 0), 7, 12);
        (shade(title), shade(icon))
    } else {
        (title, icon)
    }
}

pub fn classic_tool_theme(name: &str) -> ClassicToolTheme {
    use Color::Rgb;

    let p = theme::palette();
    // Each pair assigns the name and the icon independent colors.
    let (title, icon) = match name {
        "read" => (Rgb(137, 190, 249), Rgb(255, 166, 76)),
        "edit" => (Rgb(252, 194, 103), Rgb(86, 194, 255)),
        "write" => (Rgb(178, 210, 115), Rgb(255, 145, 216)),
        "bash" => (Rgb(249, 157, 93), Rgb(73, 221, 179)),
        "bash_task" => (Rgb(246, 142, 126), Rgb(145, 172, 255)),
        // Shares the input box shell-mode color so manual commands read as user input, not AI work.
        USER_SHELL_TOOL => (p.shell_mode, p.shell_mode),
        "eval" => (Rgb(160, 168, 252), Rgb(255, 211, 69)),
        "rg" => (Rgb(105, 220, 166), Rgb(211, 154, 255)),
        "find" => (Rgb(222, 185, 226), Rgb(119, 220, 89)),
        "glob" => (Rgb(204, 170, 235), Rgb(255, 157, 111)),
        "web_search" => (Rgb(100, 201, 239), Rgb(255, 139, 151)),
        "ask" => (Rgb(249, 171, 194), Rgb(73, 216, 244)),
        "task" => (Rgb(187, 146, 252), Rgb(118, 223, 137)),
        "todo" => (Rgb(199, 194, 102), Rgb(255, 140, 181)),
        "wait" => (Rgb(242, 132, 210), Rgb(176, 222, 70)),
        "lsp" => (Rgb(136, 165, 247), Rgb(255, 192, 56)),
        "plan_search" => (Rgb(95, 193, 183), Rgb(255, 174, 99)),
        "plan_find" => (Rgb(155, 179, 198), Rgb(226, 220, 83)),
        "plan_submit" => (Rgb(135, 201, 124), Rgb(75, 215, 230)),
        name if is_mcp_tool(name) => (Rgb(211, 149, 178), Rgb(114, 216, 152)),
        _ => (Rgb(187, 189, 195), Rgb(99, 191, 255)),
    };
    let (title, icon) = classic_title_colors(title, icon);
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

pub fn classic_mcp_target_color(title: Color) -> Color {
    let ink = if classic_light_background() {
        Color::Rgb(0, 0, 0)
    } else {
        Color::Rgb(255, 255, 255)
    };
    mix_rgb(title, ink, 2, 5)
}

pub fn tool_accent(name: &str) -> Color {
    if matches!(
        theme::current_tool_style(),
        ToolStyle::Classic | ToolStyle::Classic2
    ) {
        return classic_tool_theme(name).title;
    }
    let p = theme::palette();
    match name {
        "read" => p.read_title,
        "ast_grep" | "rg" | "plan_search" | "web_search" => p.search_title,
        "find" | "glob" | "plan_find" => p.glob_title,
        "edit" => p.edit_title,
        "write" => p.write_title,
        "bash" | "bash_task" => p.shell_title,
        USER_SHELL_TOOL => p.shell_mode,
        "eval" => p.eval_title,
        "ask" => p.ask_title,
        "task" => p.status_subagents,
        "todo" | "plan_submit" => p.todo_title,
        name if is_mcp_tool(name) => p.mcp_title,
        _ => p.activity,
    }
}

// Matches the bottom status bar: single-column Nerd Font private use glyphs by default; Unicode uses standard single-column BMP symbols; ASCII switches to printable ASCII characters.
// rg takes the Font Awesome magnifier (nf-fa-search, U+F002); everything else in Nerd mode uses Material Design glyphs.
pub fn tool_icon_for(name: &str, icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => match name {
            "read" => "\u{f0219}",
            "edit" => "\u{f03eb}",
            "write" => "\u{f0193}",
            "bash" => "\u{f01c1}",
            "bash_task" => "\u{f08d6}",
            USER_SHELL_TOOL => "\u{f0004}",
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
        IconMode::Unicode => match name {
            "read" => "▤",
            "edit" => "✎",
            "write" => "⊞",
            "bash" => "▸",
            "bash_task" => "↠",
            USER_SHELL_TOOL => "!",
            "eval" => "λ",
            "rg" => "⌕",
            "web_search" => "⊕",
            "find" | "glob" => "✻",
            "ask" => "?",
            "task" => "◆",
            "wait" => "◷",
            "lsp" => "⌘",
            "plan_search" => "⌖",
            "plan_find" => "✧",
            "plan_submit" => "⚑",
            "todo" => "≡",
            name if is_mcp_tool(name) => "◈",
            _ => "▪",
        },
        IconMode::Ascii => match name {
            "read" => "R",
            "edit" => "E",
            "write" => "W",
            "bash" => "$",
            "bash_task" => "&",
            USER_SHELL_TOOL => "!",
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

pub fn tool_icon(name: &str) -> &'static str {
    tool_icon_for(name, theme::current_icons())
}

pub fn done_icon(icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => "\u{f00c}",
        IconMode::Unicode => "✓",
        IconMode::Ascii => "+",
    }
}

pub fn fail_icon(icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => "\u{f00d}",
        IconMode::Unicode => "✗",
        IconMode::Ascii => "x",
    }
}

pub fn file_icon(path: &str, icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => {
            if path.ends_with(".rs") {
                "\u{f1617} "
            } else {
                "\u{f022e} "
            }
        }
        IconMode::Unicode => {
            if path.ends_with(".rs") {
                "▪ "
            } else {
                "▫ "
            }
        }
        IconMode::Ascii => "- ",
    }
}

pub fn tool_label(name: &str) -> Cow<'_, str> {
    match name {
        "ast_grep" => "AST Search".into(),
        "ast_edit" => "AST Edit".into(),
        "rg" => "Grep".into(),
        "bash_task" => "Bash task".into(),
        USER_SHELL_TOOL => "User shell".into(),
        "web_search" => "Web Search".into(),
        "plan_search" => "Plan search".into(),
        "plan_find" => "Plan find".into(),
        "plan_submit" => "Plan submit".into(),
        "lsp" => "LSP".into(),
        _ => match mcp_display_parts(name, &Value::Null) {
            Some((server, tool)) => format!("{MCP_LABEL} · {server} · {tool}").into(),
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

pub fn mcp_display_parts<'a>(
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

pub fn mcp_label(server: &str, tool: &str) -> String {
    format!("{server}/{tool}")
}

pub fn mcp_target_spans(
    server: Cow<'_, str>,
    tool: Cow<'_, str>,
    tool_color: Color,
) -> [Span<'static>; 3] {
    let title = Style::default().add_modifier(Modifier::BOLD);
    let separator = Style::default().fg(activity());
    [
        Span::styled(server.into_owned(), title.fg(mcp_server())),
        Span::styled("/", separator),
        Span::styled(tool.into_owned(), title.fg(tool_color)),
    ]
}

// Thinking levels use Nerd Font icons in Nerd mode, standard Unicode circle ladder in Unicode mode, and step characters in ASCII mode.
pub fn think_icon_for(level: ThinkLevel, icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => match level {
            ThinkLevel::None => "\u{f0766}",
            ThinkLevel::Low => "\u{f0a9f}",
            ThinkLevel::Medium => "\u{f0aa1}",
            ThinkLevel::High => "\u{f0aa3}",
            ThinkLevel::Xhigh => "\u{f0aa5}",
            ThinkLevel::Max => "\u{f06d}",
        },
        IconMode::Unicode => match level {
            ThinkLevel::None => "○",
            ThinkLevel::Low => "◔",
            ThinkLevel::Medium => "◑",
            ThinkLevel::High => "◕",
            ThinkLevel::Xhigh => "●",
            ThinkLevel::Max => "★",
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

pub fn think_icon(level: ThinkLevel) -> &'static str {
    think_icon_for(level, theme::current_icons())
}

pub fn search_icon() -> &'static str {
    match theme::current_icons() {
        IconMode::Nerd => "\u{f0349}",
        IconMode::Unicode => "⌕",
        IconMode::Ascii => "/",
    }
}

pub fn status_dot_for(active: bool, icons: IconMode) -> &'static str {
    match (active, icons) {
        (true, IconMode::Nerd) => "\u{f0765}",
        (false, IconMode::Nerd) => "\u{f0766}",
        (true, IconMode::Unicode) => "●",
        (false, IconMode::Unicode) => "○",
        (true, IconMode::Ascii) => "*",
        (false, IconMode::Ascii) => "o",
    }
}

pub fn status_dot(active: bool) -> &'static str {
    status_dot_for(active, theme::current_icons())
}

pub fn favorite_icon(icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => "",
        IconMode::Unicode => "★",
        IconMode::Ascii => "*",
    }
}

pub fn default_icon(icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => "",
        IconMode::Unicode => "⚑",
        IconMode::Ascii => "#",
    }
}

pub fn current_icon(icons: IconMode) -> &'static str {
    match icons {
        IconMode::Nerd => "",
        IconMode::Unicode => "✓",
        IconMode::Ascii => "+",
    }
}

/// Static badge suffix combining optional `(favorite, default, current)` icons for `Menu` items.
pub fn model_badges_suffix(
    favorite: bool,
    is_default: bool,
    is_current: bool,
    icons: IconMode,
) -> Option<&'static str> {
    const NERD: [Option<&'static str>; 8] = [
        None,
        Some(" "),
        Some(" "),
        Some("  "),
        Some(" "),
        Some("  "),
        Some("  "),
        Some("   "),
    ];
    const UNICODE: [Option<&'static str>; 8] = [
        None,
        Some(" ✓"),
        Some(" ⚑"),
        Some(" ⚑ ✓"),
        Some(" ★"),
        Some(" ★ ✓"),
        Some(" ★ ⚑"),
        Some(" ★ ⚑ ✓"),
    ];
    const ASCII: [Option<&'static str>; 8] = [
        None,
        Some(" +"),
        Some(" #"),
        Some(" # +"),
        Some(" *"),
        Some(" * +"),
        Some(" * #"),
        Some(" * # +"),
    ];
    let idx = ((favorite as usize) << 2) | ((is_default as usize) << 1) | (is_current as usize);
    match icons {
        IconMode::Nerd => NERD[idx],
        IconMode::Unicode => UNICODE[idx],
        IconMode::Ascii => ASCII[idx],
    }
}
