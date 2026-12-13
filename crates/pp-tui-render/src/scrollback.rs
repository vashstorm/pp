use crossterm::{
    queue,
    style::{ContentStyle, PrintStyledContent},
};
use ratatui::{
    backend::IntoCrossterm,
    buffer::{Buffer, Cell},
    layout::Rect,
    style::Style,
    text::Span,
};
use std::io::{self, Write};

#[cfg(any(test, feature = "test-support"))]
pub fn write_rows(writer: &mut impl Write, buffer: &Buffer, area: Rect) -> io::Result<()> {
    for y in area.y..area.bottom() {
        write_row(writer, buffer, Rect::new(area.x, y, area.width, 1))?;
        writer.write_all(b"\r\n")?;
    }
    Ok(())
}

pub fn write_row(writer: &mut impl Write, buffer: &Buffer, area: Rect) -> io::Result<()> {
    if area.width == 0 {
        return Ok(());
    }
    let start = buffer.index_of(area.x, area.y);
    let cells = &buffer.content[start..start + usize::from(area.width)];
    let mut text = String::new();
    write_cells(writer, cells, area.width, &mut text)
}

/// Write a single native-history cell slice clipped to `width`, reusing `scratch` to avoid
/// per-row buffer and string allocations.
pub fn write_cells(
    writer: &mut impl Write,
    cells: &[Cell],
    width: u16,
    scratch: &mut String,
) -> io::Result<()> {
    let limit = cells.len().min(usize::from(width));
    let mut x = 0usize;
    let mut style = Style::default();
    let mut pending_empty = 0usize;
    scratch.clear();
    while x < limit {
        let cell = &cells[x];
        if *cell == Cell::EMPTY {
            pending_empty += 1;
            x += 1;
            continue;
        }
        let symbol = cell.symbol();
        let cell_width = if symbol.len() == 1 && !symbol.as_bytes()[0].is_ascii_control() {
            1
        } else {
            Span::raw(symbol).width().max(1)
        };
        if x + cell_width > usize::from(width) {
            break;
        }
        if pending_empty > 0 {
            let default_style = Style::default();
            if style != default_style {
                write_run(writer, style, scratch)?;
                scratch.clear();
                style = default_style;
            }
            scratch.extend(std::iter::repeat_n(' ', pending_empty));
            pending_empty = 0;
        }
        if cell.style() != style {
            write_run(writer, style, scratch)?;
            scratch.clear();
            style = cell.style();
        }
        // Terminal control characters inside a cell are never replayed, and wide-character placeholder cells are not emitted twice.
        if symbol.len() == 1 && !symbol.as_bytes()[0].is_ascii_control() {
            scratch.push_str(symbol);
        } else {
            scratch.extend(symbol.chars().filter(|ch| !ch.is_control()));
        }
        x = x.saturating_add(cell_width);
    }
    write_run(writer, style, scratch)?;
    Ok(())
}

fn write_run(writer: &mut impl Write, style: Style, text: &str) -> io::Result<()> {
    if !text.is_empty() {
        let style: ContentStyle = style.into_crossterm();
        queue!(writer, PrintStyledContent(style.apply(text)))?;
    }
    Ok(())
}
