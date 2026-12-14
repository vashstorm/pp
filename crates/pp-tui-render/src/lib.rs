pub mod attachment_marker;
pub mod edit_diff;
pub mod external_editor;
pub mod frame_clock;
pub mod input;
pub mod input_shim;
pub mod key_hint;
pub mod lsp;
pub mod markdown;
pub mod menu;
pub mod notification;
pub mod render_worker;
pub mod retry_notice;
pub mod scrollback;
pub mod statusline;
pub mod stream_buffer;
pub mod surface;
pub mod text;
pub mod theme;
pub mod tool_display;
pub mod transcript;
pub mod transcript_style;

#[cfg(test)]
fn test_terminal_parser(rows: u16, columns: u16, scrollback: usize) -> vt100::Parser {
    use std::num::NonZeroU16;

    vt100::Parser::new(
        NonZeroU16::new(rows).expect("terminal has at least one row"),
        NonZeroU16::new(columns).expect("terminal has at least one column"),
        scrollback,
    )
}
