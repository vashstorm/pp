//! Main-screen incremental commit and the alternate screen share a single output entry point.

use crate::transcript::NativeRow;
use base64::{Engine, engine::general_purpose::STANDARD};
use crossterm::{
    SynchronizedUpdate,
    cursor::{Hide, MoveTo, Show},
    event::{
        DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, EnableMouseCapture, KeyboardEnhancementFlags,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute, queue,
    style::{Attribute, Print, ResetColor, SetAttribute},
    terminal::{
        self, Clear, ClearType, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    },
};
use ratatui::{
    backend::{Backend, CrosstermBackend},
    buffer::{Buffer, Cell, CellDiffOption},
    layout::{Position, Rect},
    style::{Color, Modifier},
    text::Span,
};
use std::{
    fs::File,
    io::{self, Write},
    os::fd::AsRawFd,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

static ALTERNATE_ACTIVE: AtomicBool = AtomicBool::new(false);
static ORIGINAL_TERMIOS: Mutex<Option<libc::termios>> = Mutex::new(None);
static RAW_TERMIOS: Mutex<Option<libc::termios>> = Mutex::new(None);
static GRAPHICS: Mutex<GraphicsCleanup> = Mutex::new(GraphicsCleanup {
    areas: Vec::new(),
    kitty: Vec::new(),
});

#[derive(Default, Clone)]
struct GraphicsCleanup {
    areas: Vec<(Rect, bool)>,
    kitty: Vec<(u32, bool)>,
}

impl GraphicsCleanup {
    fn from_frame(buffer: &Buffer, graphics: &[Rect]) -> Self {
        let mut cleanup = Self::default();
        for area in graphics {
            let tmux = buffer
                .cell((area.x, area.y))
                .is_some_and(|cell| cell.symbol().contains("\x1bPtmux;"));
            cleanup.areas.push((*area, tmux));
            if let Some(cell) = buffer.cell((area.x, area.y)) {
                let symbol = cell.symbol();
                if let Some((_, command)) = symbol.split_once("\x1b_G") {
                    let header = command.split(';').next().unwrap_or_default();
                    if let Some(id) = header.split(',').find_map(|part| {
                        part.strip_prefix("i=")
                            .and_then(|id| id.parse::<u32>().ok())
                    }) {
                        cleanup.kitty.push((id, symbol.contains("\x1bPtmux;")));
                    }
                }
            }
        }
        cleanup.kitty.sort_unstable();
        cleanup.kitty.dedup();
        cleanup
    }

    fn clear(&self, writer: &mut impl Write) -> io::Result<()> {
        for (id, tmux) in &self.kitty {
            // Delete only the images owned by the current pp frame, keeping images from other terminal applications.
            if *tmux {
                write!(
                    writer,
                    "\x1bPtmux;\x1b\x1b_Ga=d,d=I,i={id},q=2\x1b\x1b\\\x1b\\"
                )?;
            } else {
                write!(writer, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")?;
            }
        }
        for (area, tmux) in &self.areas {
            for row in area.top()..area.bottom() {
                queue!(
                    writer,
                    ResetColor,
                    SetAttribute(Attribute::Reset),
                    MoveTo(area.x, row)
                )?;
                // ECH only erases the owned rectangle so other thumbnails on the same row are untouched.
                write!(writer, "\x1b[{}X", area.width)?;
                if *tmux {
                    // Native images live outside tmux's character buffer, so erasing over blank cells may be optimized away.
                    write!(writer, "\x1bPtmux;\x1b\x1b[{}X\x1b\\", area.width)?;
                }
            }
        }
        Ok(())
    }
}

fn read_termios(fd: libc::c_int) -> Option<libc::termios> {
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    (unsafe { libc::tcgetattr(fd, &mut termios) } == 0).then_some(termios)
}

fn write_termios(fd: libc::c_int, termios: &libc::termios) -> io::Result<()> {
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, termios) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn initialize() -> io::Result<()> {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
    }));
    *ORIGINAL_TERMIOS
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = read_termios(libc::STDIN_FILENO);
    terminal::enable_raw_mode()?;
    *RAW_TERMIOS
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = read_termios(libc::STDIN_FILENO);
    // Request both extended key protocols: tmux only honors xterm's modifyOtherKeys (`CSI > 4;2m`),
    // and terminals that only support the Kitty protocol ignore it; the Kitty push comes last as the preferred decodable CSI-u.
    // Terminals supporting neither ignore these sequences and can still use Ctrl + J for newlines.
    execute!(
        io::stdout(),
        EnableBracketedPaste,
        EnableMouseCapture,
        Print("\x1b[>4;2m"),
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    )
}

pub fn enable_focus_reporting() -> io::Result<()> {
    execute!(io::stdout(), EnableFocusChange)
}

fn emit_leave_terminal_modes(stdout: &mut io::Stdout) {
    if let Ok(mut graphics) = GRAPHICS.lock() {
        let _ = graphics.clear(stdout);
        *graphics = GraphicsCleanup::default();
    }
    if ALTERNATE_ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = execute!(stdout, LeaveAlternateScreen);
    }
    let _ = execute!(
        stdout,
        EndSynchronizedUpdate,
        Print("\x1b[>4;0m"),
        PopKeyboardEnhancementFlags,
        DisableMouseCapture,
        DisableBracketedPaste,
        DisableFocusChange,
        ResetColor,
        SetAttribute(Attribute::Reset),
        Show
    );
    let _ = stdout.flush();
}

/// RAII guard for temporarily yielding the terminal to a foreground external editor.
pub struct SuspendGuard {
    real_stdin: Option<File>,
    resumed: bool,
}

impl SuspendGuard {
    pub fn real_stdin(&self) -> Option<&File> {
        self.real_stdin.as_ref()
    }

    pub fn resume(mut self) -> io::Result<()> {
        self.resume_inner()
    }

    fn resume_inner(&mut self) -> io::Result<()> {
        if self.resumed {
            return Ok(());
        }
        self.resumed = true;
        if let Some(real) = &self.real_stdin {
            if let Some(raw) = *RAW_TERMIOS
                .lock()
                .unwrap_or_else(|error| error.into_inner())
            {
                write_termios(real.as_raw_fd(), &raw)?;
            }
        } else {
            terminal::enable_raw_mode()?;
        }
        execute!(
            io::stdout(),
            EnableBracketedPaste,
            EnableMouseCapture,
            Print("\x1b[>4;2m"),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES),
            EnableFocusChange
        )?;
        // Drain any stale events queued on the pty before unpausing the real-terminal forwarder.
        while crossterm::event::poll(Duration::ZERO).unwrap_or(false) {
            let _ = crossterm::event::read();
        }
        crate::input_shim::resume();
        Ok(())
    }
}

impl Drop for SuspendGuard {
    fn drop(&mut self) {
        if !self.resumed {
            let _ = self.resume_inner();
        }
    }
}

/// Temporarily restore cooked terminal mode and pause `input_shim` so a foreground child process
/// (such as an external editor) can own the real terminal cleanly.
pub fn suspend() -> io::Result<SuspendGuard> {
    let real_stdin = crate::input_shim::suspend()?;
    let mut stdout = io::stdout();
    emit_leave_terminal_modes(&mut stdout);
    if let Some(real) = &real_stdin {
        if let Some(original) = *ORIGINAL_TERMIOS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
        {
            let _ = write_termios(real.as_raw_fd(), &original);
        }
    } else {
        let _ = terminal::disable_raw_mode();
    }
    Ok(SuspendGuard {
        real_stdin,
        resumed: false,
    })
}

pub fn restore() {
    // Hand the real terminal back to fd 0 first so disabling raw mode and restoring the terminal apply to the original terminal.
    crate::input_shim::restore();
    let mut stdout = io::stdout();
    emit_leave_terminal_modes(&mut stdout);
    let _ = terminal::disable_raw_mode();
}

const VISIBLE_ON_BLANK: Modifier = Modifier::REVERSED
    .union(Modifier::UNDERLINED)
    .union(Modifier::SLOW_BLINK)
    .union(Modifier::RAPID_BLINK)
    .union(Modifier::CROSSED_OUT);

#[inline]
#[allow(deprecated)]
const fn cell_is_skip(cell: &Cell) -> bool {
    matches!(cell.diff_option, CellDiffOption::Skip)
        || (cell.skip && matches!(cell.diff_option, CellDiffOption::None))
}

#[inline]
fn cell_display_width(cell: &Cell) -> usize {
    if let CellDiffOption::ForcedWidth(width) = cell.diff_option {
        return usize::from(width.get());
    }
    let symbol = cell.symbol();
    if symbol.len() == 1 {
        1
    } else {
        let base = Span::raw(symbol).width();
        let sound_marks = symbol
            .chars()
            .filter(|&c| matches!(c, '\u{FF9E}' | '\u{FF9F}'))
            .count();
        base.saturating_add(sound_marks)
    }
}

/// Zero-copy diff supporting vertical scroll shifts, erased graphics rectangles, and forced full
/// redraws without cloning the previous or next `Buffer`.
fn diff_shifted_into(
    prev: Option<&Buffer>,
    next: &Buffer,
    y_shift: usize,
    cleared: &[Rect],
    force_all: bool,
    out: &mut Vec<(u16, u16, usize)>,
) {
    out.clear();
    let area = next.area;
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    if width == 0 || height == 0 {
        return;
    }
    let prev_cell_at = |x: usize, y: usize| -> &Cell {
        let Some(prev) = prev else {
            return &Cell::EMPTY;
        };
        let Some(old_y) = y.checked_add(y_shift).filter(|&row| row < height) else {
            return &Cell::EMPTY;
        };
        if !cleared.is_empty() {
            let px = area.x + x as u16;
            let py = area.y + old_y as u16;
            if cleared.iter().any(|rect| {
                px >= rect.left() && px < rect.right() && py >= rect.top() && py < rect.bottom()
            }) {
                return &Cell::EMPTY;
            }
        }
        &prev.content[old_y * width + x]
    };

    let trim_empty = prev.is_none() && !force_all;
    for y in 0..height {
        let row_start = y * width;
        let row_end = if trim_empty {
            match (0..width).rposition(|x| {
                let cell = &next.content[row_start + x];
                !cell_is_skip(cell)
                    && (cell != &Cell::EMPTY || !matches!(cell.diff_option, CellDiffOption::None))
            }) {
                Some(last) => last + 1,
                None => continue,
            }
        } else {
            width
        };
        let py = area.y + y as u16;
        let mut x = 0usize;
        while x < row_end {
            let idx = row_start + x;
            let current = &next.content[idx];
            if cell_is_skip(current) {
                x += 1;
                continue;
            }
            let previous = prev_cell_at(x, y);
            if let CellDiffOption::ForcedWidth(fw) = current.diff_option {
                let px = area.x + x as u16;
                x += usize::from(fw.get()).max(1);
                if force_all || trim_empty || current != previous {
                    out.push((px, py, idx));
                }
                continue;
            }
            let cell_width = cell_display_width(current);
            if !force_all
                && !trim_empty
                && matches!(current.diff_option, CellDiffOption::None)
                && current == previous
            {
                x += cell_width.max(1);
                continue;
            }
            out.push((area.x + x as u16, py, idx));
            let previous_width = cell_display_width(previous);
            let contains_vs16 = cell_width > 1 && current.symbol().contains('\u{FE0F}');
            if contains_vs16 {
                let mut next_index = x + 1;
                let mut end = (x + cell_width).min(width);
                while next_index < end {
                    let j = next_index;
                    let j_cell = &next.content[row_start + j];
                    let jw = cell_display_width(j_cell).max(1);
                    next_index += jw;
                    end = end.max(next_index).min(width);
                    if !cell_is_skip(j_cell)
                        && (trim_empty || prev_cell_at(j, y).symbol() != j_cell.symbol())
                    {
                        out.push((area.x + j as u16, py, row_start + j));
                    }
                }
                x = end;
            } else if cell_width > 1 {
                x += cell_width;
            } else if previous_width > cell_width
                && (previous.bg != Color::Reset || previous.modifier.intersects(VISIBLE_ON_BLANK))
            {
                let mut next_index = x + 1;
                let mut end = (x + previous_width).min(width);
                while next_index < end {
                    let j = next_index;
                    let j_cell = &next.content[row_start + j];
                    let jw = cell_display_width(j_cell).max(1);
                    next_index += jw;
                    end = end.max(next_index).min(width);
                    if !cell_is_skip(j_cell) {
                        out.push((area.x + j as u16, py, row_start + j));
                    }
                }
                x = end;
            } else {
                x += 1;
            }
        }
    }
}

/// A width change only clips frozen rows still on screen; rows already in native scrollback are not resent.
pub fn copy_row(cells: &[Cell], target: &mut Buffer, x: u16, y: u16, width: u16) {
    let mut column = 0;
    let limit = cells.len().min(usize::from(width));
    while column < limit {
        let cell = &cells[column];
        let symbol = cell.symbol();
        let span = if symbol.len() == 1 && !symbol.as_bytes()[0].is_ascii_control() {
            1
        } else {
            Span::raw(symbol).width().max(1)
        };
        if column + span > usize::from(width) {
            break;
        }
        target[(x + column as u16, y)] = cell.clone();
        for continuation in 1..span {
            if let Some(cell) = cells.get(column + continuation) {
                target[(x + (column + continuation) as u16, y)] = cell.clone();
            }
        }
        column += span;
    }
}

pub struct Surface<W: Write> {
    writer: W,
    // The diff baseline shares one full-frame buffer: the main-screen frame's previous is the same memory as main.
    previous: Option<Arc<Buffer>>,
    main: Option<Arc<Buffer>>,
    alternate: bool,
    reset_pending: bool,
    started: bool,
    cursor: Option<Position>,
    graphics: Vec<Rect>,
    graphics_cleanup: GraphicsCleanup,
    output_buf: Vec<u8>,
    row_scratch: String,
    diff_scratch: Vec<(u16, u16, usize)>,
    spare_buffer: Option<Buffer>,
}

impl<W: Write> Surface<W> {
    pub fn new(writer: W) -> Self {
        Self {
            writer,
            previous: None,
            main: None,
            alternate: false,
            reset_pending: false,
            started: false,
            cursor: None,
            graphics: Vec::new(),
            graphics_cleanup: GraphicsCleanup::default(),
            output_buf: Vec::new(),
            row_scratch: String::new(),
            diff_scratch: Vec::new(),
            spare_buffer: None,
        }
    }

    pub fn take_spare_buffer(&mut self, area: Rect) -> Buffer {
        if let Some(mut buffer) = self.spare_buffer.take() {
            buffer.reset();
            buffer.resize(area);
            buffer
        } else {
            Buffer::empty(area)
        }
    }

    pub fn reset_history(&mut self) {
        self.reset_pending = true;
    }

    /// Discards cached frame baselines after returning from an external foreground process so the
    /// next paint re-enters the alternate screen (if needed) and redraws every cell cleanly without
    /// emitting extra startup scrollback newlines.
    pub fn invalidate_after_suspend(&mut self) {
        self.previous = None;
        self.main = None;
        self.alternate = false;
        self.cursor = None;
        self.graphics.clear();
        self.graphics_cleanup = GraphicsCleanup::default();
    }

    pub fn copy_path(&mut self, path: &Path) -> io::Result<()> {
        let encoded = STANDARD.encode(path.as_os_str().as_encoded_bytes());
        write!(self.writer, "\x1b]52;c;{encoded}\x1b\\")?;
        self.writer.flush()
    }

    /// A batch of history and its trailing frame commit within one short synchronous update.
    #[cfg(test)]
    pub fn paint(
        &mut self,
        buffer: &Buffer,
        cursor: Option<Position>,
        alternate: bool,
        history: &[NativeRow],
    ) -> io::Result<()> {
        self.paint_images(Arc::new(buffer.clone()), cursor, alternate, history, &[])
    }

    pub fn paint_images(
        &mut self,
        buffer: Arc<Buffer>,
        cursor: Option<Position>,
        alternate: bool,
        history: &[NativeRow],
        graphics: &[Rect],
    ) -> io::Result<()> {
        let reset = self.reset_pending;
        let switch = self.alternate != alternate;
        let clear_all = reset
            || switch
            || !history.is_empty()
            || self
                .previous
                .as_ref()
                .is_none_or(|old| old.area != buffer.area);
        let mut removed = Vec::new();
        if !self.graphics.is_empty() {
            for &area in &self.graphics {
                let stale = clear_all
                    || !graphics.contains(&area)
                    || self.previous.as_ref().is_none_or(|old| {
                        old.cell((area.x, area.y)) != buffer.cell((area.x, area.y))
                    });
                if stale {
                    removed.push(area);
                }
            }
            // Old images covered by the erased area must be repainted too; a new overlay must not delete or resend unchanged thumbnails.
            loop {
                let before = removed.len();
                for &area in &self.graphics {
                    if !removed.contains(&area) && removed.iter().any(|old| old.intersects(area)) {
                        removed.push(area);
                    }
                }
                if removed.len() == before {
                    break;
                }
            }
        }
        let clear_graphics = !removed.is_empty();
        let cleanup = if clear_graphics {
            self.previous
                .as_ref()
                .map(|old| GraphicsCleanup::from_frame(old, &removed))
                .unwrap_or_default()
        } else {
            GraphicsCleanup::default()
        };
        let previous: Option<&Buffer> = if reset {
            None
        } else if switch && !alternate {
            self.main.as_deref()
        } else if switch {
            None
        } else {
            self.previous.as_deref()
        };
        let previous = previous.filter(|old| old.area == buffer.area);
        let cursor_known = self.started && !reset && !switch && previous.is_some();
        let was_alternate = self.alternate;
        let started = self.started;
        let cleared_to_empty = reset || (alternate && !was_alternate);
        let force_all = previous.is_none() && !cleared_to_empty;
        let y_shift = if previous.is_some() {
            history.len().min(usize::from(buffer.area.height))
        } else {
            0
        };
        let cleared_areas: &[Rect] = if clear_graphics && !switch {
            &removed
        } else {
            &[]
        };
        let mut diff_scratch = std::mem::take(&mut self.diff_scratch);
        diff_shifted_into(
            previous,
            &buffer,
            y_shift,
            cleared_areas,
            force_all,
            &mut diff_scratch,
        );
        let redraw = !diff_scratch.is_empty();
        let structural = !started || reset || switch || !history.is_empty();
        let visibility_changed = !cursor_known || self.cursor.is_some() != cursor.is_some();
        // Hide an already-visible cursor around structural operations (scrolling, screen switch,
        // reset, or clearing graphics) so terminals without DEC 2026 never flash a jumping caret.
        let structural_hide = cursor_known
            && cursor.is_some()
            && self.cursor.is_some()
            && (clear_graphics || !history.is_empty() || switch || reset);
        if clear_graphics || structural || redraw || !cursor_known || self.cursor != cursor {
            // The backend's positioning and visibility methods flush; write to memory first so the synchronous-update
            // end sequence and the full frame commit together, avoiding several real writer flushes mid-frame.
            let mut output = std::mem::take(&mut self.output_buf);
            output.clear();
            let mut row_scratch = std::mem::take(&mut self.row_scratch);
            let frame_write = output.sync_update(|writer| -> io::Result<()> {
                if clear_graphics {
                    cleanup.clear(writer)?;
                }
                if (cursor.is_none() && visibility_changed) || structural_hide {
                    // Hide first, then scroll, clear or position, so rebuilding never exposes an intermediate position.
                    queue!(writer, Hide)?;
                }
                if !started {
                    // Reserve a dedicated screen for the main UI, pushing pre-startup shell content into history.
                    writer.write_all("\r\n".repeat(usize::from(buffer.area.height)).as_bytes())?;
                }
                if was_alternate && (!alternate || reset) {
                    queue!(writer, LeaveAlternateScreen)?;
                    if cursor.is_none() {
                        queue!(writer, Hide)?;
                    }
                }
                if reset {
                    queue!(
                        writer,
                        ResetColor,
                        SetAttribute(Attribute::Reset),
                        Clear(ClearType::Purge),
                        Clear(ClearType::All),
                        MoveTo(0, 0)
                    )?;
                }
                if alternate && (!was_alternate || reset) {
                    queue!(
                        writer,
                        EnterAlternateScreen,
                        ResetColor,
                        SetAttribute(Attribute::Reset),
                        Clear(ClearType::All)
                    )?;
                    if cursor.is_none() {
                        queue!(writer, Hide)?;
                    }
                }
                for cells in history {
                    queue!(
                        writer,
                        ResetColor,
                        SetAttribute(Attribute::Reset),
                        MoveTo(0, 0),
                        Clear(ClearType::CurrentLine)
                    )?;
                    crate::scrollback::write_cells(
                        writer,
                        cells,
                        buffer.area.width,
                        &mut row_scratch,
                    )?;
                    queue!(
                        writer,
                        ResetColor,
                        SetAttribute(Attribute::Reset),
                        MoveTo(0, buffer.area.height.saturating_sub(1))
                    )?;
                    writer.write_all(b"\r\n")?;
                }
                let mut backend = CrosstermBackend::new(writer);
                if redraw {
                    if graphics.is_empty() && !clear_graphics {
                        backend.draw(
                            diff_scratch
                                .iter()
                                .map(|&(x, y, idx)| (x, y, &buffer.content[idx])),
                        )?;
                    } else {
                        // The graphics protocol may move the cursor or change styles; the next text batch must reposition explicitly.
                        let mut text = Vec::new();
                        for &(x, y, idx) in &diff_scratch {
                            let cell = &buffer.content[idx];
                            if cell.symbol().contains('\x1b') {
                                if !text.is_empty() {
                                    backend.draw(text.drain(..))?;
                                }
                                backend.draw(std::iter::once((x, y, cell)))?;
                            } else {
                                text.push((x, y, cell));
                            }
                        }
                        if !text.is_empty() {
                            backend.draw(text.into_iter())?;
                        }
                    }
                }
                if let Some(cursor) = cursor {
                    // Writing body text also moves the physical cursor, so it must be restored even when the input position did not change.
                    if structural || redraw || !cursor_known || self.cursor != Some(cursor) {
                        backend.set_cursor_position(cursor)?;
                    }
                    if visibility_changed || structural_hide {
                        backend.show_cursor()?;
                    }
                }
                Backend::flush(&mut backend)
            });
            self.row_scratch = row_scratch;
            let result = (|| -> io::Result<()> {
                frame_write??;
                if alternate {
                    // A failure after a partial write may already have entered the alternate screen; exit cleanup must still attempt a restore.
                    ALTERNATE_ACTIVE.store(true, Ordering::SeqCst);
                }
                self.writer.write_all(&output)?;
                self.writer.flush()
            })();
            output.clear();
            if output.capacity() > 1024 * 1024 {
                output.shrink_to(256 * 1024);
            }
            self.output_buf = output;
            if let Err(err) = result {
                diff_scratch.clear();
                self.diff_scratch = diff_scratch;
                return Err(err);
            }
        }
        diff_scratch.clear();
        self.diff_scratch = diff_scratch;
        // The main-screen frame's diff baseline shares the same full-frame buffer as main, so it is copied once.
        let main_area = buffer.area;
        let old_prev = self.previous.replace(buffer.clone());
        let drop_main = reset
            || clear_graphics
            || self
                .main
                .as_ref()
                .is_some_and(|main| main.area != main_area);
        let old_main = if !alternate {
            self.main.replace(buffer.clone())
        } else if drop_main {
            self.main.take()
        } else {
            None
        };
        drop(old_main);
        if let Some(prev) = old_prev
            && let Ok(reclaimed) = Arc::try_unwrap(prev)
        {
            self.spare_buffer = Some(reclaimed);
        }
        self.alternate = alternate;
        ALTERNATE_ACTIVE.store(alternate, Ordering::SeqCst);
        self.reset_pending = false;
        self.started = true;
        self.cursor = cursor;
        let had_graphics = !self.graphics.is_empty();
        self.graphics.clear();
        self.graphics.extend_from_slice(graphics);
        self.graphics_cleanup = if graphics.is_empty() {
            GraphicsCleanup::default()
        } else {
            GraphicsCleanup::from_frame(&buffer, graphics)
        };
        if (had_graphics || !graphics.is_empty())
            && let Ok(mut global) = GRAPHICS.lock()
        {
            *global = self.graphics_cleanup.clone();
        }
        Ok(())
    }

    pub fn finish(&mut self, height: u16) -> io::Result<()> {
        // A normal frame already remains on the main screen; only free the single row next to the content for the shell.
        queue!(
            self.writer,
            ResetColor,
            SetAttribute(Attribute::Reset),
            MoveTo(0, height.saturating_sub(1)),
            Show
        )?;
        self.writer.write_all(b"\r\n")?;
        self.writer.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(text: &str) -> Buffer {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 24, 6));
        buffer.set_string(0, 0, text, ratatui::style::Style::default());
        buffer
    }

    #[derive(Default)]
    struct RecordingWriter {
        bytes: Vec<u8>,
        flushes: usize,
    }

    impl Write for RecordingWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            // Every real flush must contain the complete synchronous-update end sequence.
            assert!(self.bytes.ends_with(b"\x1b[?2026l"));
            self.flushes += 1;
            Ok(())
        }
    }

    fn assert_frame(parser: &vt100::Parser, buffer: &Buffer, cursor: Option<Position>) {
        let mut expected = Surface::new(Vec::new());
        expected.paint(buffer, cursor, false, &[]).unwrap();
        let mut reference = crate::test_terminal_parser(buffer.area.height, buffer.area.width, 0);
        reference.process(&expected.writer);
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                let actual = parser.screen().cell(y, x).unwrap();
                let expected = reference.screen().cell(y, x).unwrap();
                // Unwritten spaces differ from explicitly written spaces in a formatted snapshot but look identical.
                assert_eq!(
                    actual.contents().trim_end_matches(' '),
                    expected.contents().trim_end_matches(' '),
                    "cell ({x}, {y}) contents differ"
                );
                let appearance = |cell: &vt100::Cell| {
                    (
                        cell.fgcolor(),
                        cell.bgcolor(),
                        [
                            cell.bold(),
                            cell.dim(),
                            cell.italic(),
                            cell.underline(),
                            cell.inverse(),
                            cell.is_wide(),
                            cell.is_wide_continuation(),
                        ],
                    )
                };
                assert_eq!(
                    appearance(actual),
                    appearance(expected),
                    "cell ({x}, {y}) style differs"
                );
            }
        }
        assert_eq!(parser.screen().hide_cursor(), cursor.is_none());
        if let Some(cursor) = cursor {
            assert_eq!(parser.screen().cursor_position(), (cursor.y, cursor.x));
        }
    }

    #[test]
    fn native_surface_diff_history_batches_overlays_and_failures() {
        for cursor in [None, Some(Position::new(3, 4))] {
            let mut surface = Surface::new(RecordingWriter::default());
            let buffer = frame("unchanged");
            surface.paint(&buffer, cursor, false, &[]).unwrap();
            let bytes = surface.writer.bytes.clone();
            assert_eq!(surface.writer.flushes, 1);
            for _ in 0..3 {
                surface.paint(&buffer, cursor, false, &[]).unwrap();
            }
            assert_eq!(surface.writer.bytes, bytes);
            assert_eq!(surface.writer.flushes, 1);
        }

        let mut s_stream = Surface::new(RecordingWriter::default());
        let mut p_stream = crate::test_terminal_parser(6, 24, 100);
        let cursor = Some(Position::new(8, 4));
        for text in ["first", "first中", "first中😀", "first中x", "f"] {
            let mut buffer = frame(text);
            buffer.set_string(0, 4, "draft 中", ratatui::style::Style::default());
            let before = s_stream.writer.bytes.len();
            s_stream.paint(&buffer, cursor, false, &[]).unwrap();
            p_stream.process(&s_stream.writer.bytes[before..]);
            assert_frame(&p_stream, &buffer, cursor);
        }
        assert_eq!(s_stream.writer.flushes, 5);

        let mut s_cur = Surface::new(Vec::new());
        let b_cur = frame("unchanged");
        let mut p_cur = crate::test_terminal_parser(6, 24, 0);
        s_cur
            .paint(&b_cur, Some(Position::new(1, 4)), false, &[])
            .unwrap();
        p_cur.process(&s_cur.writer);
        for c in [Some(Position::new(3, 4)), None, Some(Position::new(5, 4))] {
            let before = s_cur.writer.len();
            s_cur.paint(&b_cur, c, false, &[]).unwrap();
            let out = &s_cur.writer[before..];
            assert!(!String::from_utf8_lossy(out).contains("unchanged"));
            p_cur.process(out);
            assert_eq!(p_cur.screen().hide_cursor(), c.is_none());
        }
        let out_str = String::from_utf8_lossy(&s_cur.writer);
        assert_eq!(
            (
                out_str.matches("\x1b[?25l").count(),
                out_str.matches("\x1b[?25h").count()
            ),
            (1, 2)
        );

        for reset in [false, true] {
            let mut surface = Surface::new(Vec::new());
            let mut parser = crate::test_terminal_parser(6, 24, 100);
            if reset {
                surface
                    .paint(&frame("old session"), Some(Position::new(3, 4)), false, &[])
                    .unwrap();
                parser.process(&surface.writer);
                surface.reset_history();
            }
            let before = surface.writer.len();
            surface
                .paint(
                    &frame("restored session"),
                    None,
                    false,
                    &[NativeRow::from(frame("committed").content[..24].to_vec())],
                )
                .unwrap();
            for byte in &surface.writer[before..] {
                let previous = parser.screen().cursor_position();
                parser.process(&[*byte]);
                if parser.screen().cursor_position() != previous {
                    assert!(parser.screen().hide_cursor());
                }
            }
            assert_frame(&parser, &frame("restored session"), None);
        }

        let mut s_scroll = Surface::new(Vec::new());
        let mut buffer = frame("history-to-commit");
        let style = ratatui::style::Style::default();
        buffer.set_string(0, 1, "retained 中😀", style);
        buffer.set_string(0, 4, "draft", style);
        let cursor = Some(Position::new(5, 4));
        s_scroll.paint(&buffer, cursor, false, &[]).unwrap();
        let mut next = frame("retained 中😀");
        next.set_string(0, 4, "draft", style);
        let before = s_scroll.writer.len();
        s_scroll
            .paint(
                &next,
                cursor,
                false,
                &[NativeRow::from(buffer.content[..24].to_vec())],
            )
            .unwrap();
        let out = String::from_utf8_lossy(&s_scroll.writer[before..]);
        assert!(out.contains("history-to-commit") && !out.contains("retained"));
        let mut p_scroll = crate::test_terminal_parser(6, 24, 100);
        p_scroll.process(&s_scroll.writer);
        assert_frame(&p_scroll, &next, cursor);

        let mut s_empty = Surface::new(Vec::new());
        let b_empty = Buffer::empty(Rect::new(0, 0, 24, 6));
        s_empty.paint(&b_empty, cursor, false, &[]).unwrap();
        let before_e = s_empty.writer.len();
        s_empty
            .paint(
                &b_empty,
                cursor,
                false,
                &[NativeRow::from(frame("committed").content[..24].to_vec())],
            )
            .unwrap();
        assert!(String::from_utf8_lossy(&s_empty.writer[before_e..]).contains("committed"));
    }

    #[test]
    fn native_surface_styled_batches_overlays_purge_and_failures() {
        {
            use ratatui::style::{Color, Modifier, Style};

            for height in [1, 6] {
                let mut surface = Surface::new(Vec::new());
                let mut parser = crate::test_terminal_parser(height, 24, 100);
                let mut buffer = Buffer::empty(Rect::new(0, 0, 24, height));
                let cursor = Some(Position::new(3, height - 1));
                for batch_size in [0, 1, 2, 6, 9] {
                    let history = (0..batch_size)
                        .map(|i| {
                            NativeRow::from(
                                frame(&format!("committed-{i:02} 中😀")).content[..24].to_vec(),
                            )
                        })
                        .collect::<Vec<_>>();
                    for y in 0..height {
                        let mut row = frame(&format!("{batch_size}-{y} 中😀"));
                        row.set_style(
                            Rect::new(0, 0, 24, 1),
                            Style::default()
                                .fg(Color::Green)
                                .bg(Color::Blue)
                                .add_modifier(Modifier::BOLD),
                        );
                        copy_row(&row.content[..24], &mut buffer, 0, y, 24);
                    }
                    let before = surface.writer.len();
                    surface.paint(&buffer, cursor, false, &history).unwrap();
                    parser.process(&surface.writer[before..]);
                    assert_frame(&parser, &buffer, cursor);
                }
            }
        }

        {
            let mut s1 = Surface::new(Vec::new());
            let main = frame("retained 中😀");
            s1.paint(&main, Some(Position::new(1, 4)), false, &[])
                .unwrap();
            let first = s1.writer.len();
            s1.paint(&frame("temporary panel"), None, true, &[])
                .unwrap();
            s1.paint(&main, Some(Position::new(1, 4)), false, &[])
                .unwrap();
            let restored = s1.writer.len();
            let mut p1 = crate::test_terminal_parser(6, 24, 100);
            p1.process(&s1.writer);
            assert!(
                !p1.screen().alternate_screen() && p1.screen().contents().contains("retained 中😀")
            );
            assert!(!String::from_utf8_lossy(&s1.writer[first..]).contains("retained"));
            s1.paint(&main, Some(Position::new(1, 4)), false, &[])
                .unwrap();
            s1.finish(6).unwrap();
            let exit = String::from_utf8_lossy(&s1.writer[restored..]);
            assert!(!exit.contains("retained") && !exit.contains("\x1b[3J"));

            let mut s2 = Surface::new(Vec::new());
            s2.paint(&frame("old"), None, false, &[]).unwrap();
            let before = s2.writer.len();
            s2.reset_history();
            s2.paint(&frame("new"), None, false, &[]).unwrap();
            let reset = String::from_utf8_lossy(&s2.writer[before..]);
            assert_eq!(
                (
                    reset.matches("\x1b[3J").count(),
                    reset.matches("\x1b[2J").count()
                ),
                (1, 1)
            );
            let b2 = s2.writer.len();
            s2.paint(&frame("new"), None, false, &[]).unwrap();
            assert!(!String::from_utf8_lossy(&s2.writer[b2..]).contains("\x1b[3J"));

            for do_reset in [false, true] {
                let mut s3 = Surface::new(Vec::new());
                let mut m3 = frame("normal content");
                m3.set_string(0, 5, "persistent footer", ratatui::style::Style::default());
                s3.paint(&m3, None, false, &[]).unwrap();
                s3.paint(&frame("panel"), None, true, &[]).unwrap();
                if do_reset {
                    s3.reset_history();
                } else {
                    s3.paint(&Buffer::empty(Rect::new(0, 0, 12, 4)), None, true, &[])
                        .unwrap();
                }
                s3.paint(&frame("panel restored"), None, true, &[]).unwrap();
                assert!(s3.main.is_none());
                s3.paint(&m3, None, false, &[]).unwrap();
                let mut p3 = crate::test_terminal_parser(6, 24, 100);
                p3.process(&s3.writer);
                assert!(
                    p3.screen().contents().contains("normal content")
                        && p3.screen().contents().contains("persistent footer")
                );
            }
        }

        for fail_write in [false, true] {
            let mut surface = Surface::new(FailingWriter { fail_write });
            assert!(
                surface
                    .paint(&frame("pending"), Some(Position::new(3, 4)), false, &[])
                    .is_err()
            );
            assert!(surface.previous.is_none());
            assert!(surface.main.is_none());
            assert!(!surface.started);
            assert_eq!(surface.cursor, None);
        }
    }

    struct FailingWriter {
        fail_write: bool,
    }
    impl Write for FailingWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.fail_write {
                Err(io::Error::other("test write failed"))
            } else {
                Ok(bytes.len())
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("test write failed"))
        }
    }

    fn graphics_frame() -> (Buffer, Rect) {
        let mut buffer = frame("conversation");
        let area = Rect::new(2, 1, 8, 2);
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                buffer[(x, y)].set_diff_option(CellDiffOption::Skip);
            }
        }
        buffer[(area.x, area.y)]
            .set_symbol("\x1b_Ga=T,i=123,q=2;AAAA\x1b\\X")
            .set_diff_option(CellDiffOption::ForcedWidth(std::num::NonZeroU16::MIN));
        (buffer, area)
    }

    #[test]
    fn image_surface_updates_scroll_and_screen_switch() {
        {
            let (image, area) = graphics_frame();
            let mut s1 = Surface::new(Vec::new());
            s1.paint_images(Arc::new(image.clone()), None, false, &[], &[area])
                .unwrap();
            let initial = s1.writer.len();
            s1.paint_images(Arc::new(image), None, false, &[], &[area])
                .unwrap();
            assert_eq!(s1.writer.len(), initial);
            s1.paint_images(Arc::new(frame("conversation")), None, false, &[], &[])
                .unwrap();
            let bytes = String::from_utf8_lossy(&s1.writer[initial..]);
            assert!(
                bytes.contains("a=d,d=I,i=123")
                    && bytes.matches("\x1b[8X").count() == 2
                    && s1.graphics.is_empty()
            );

            let (mut tmux_img, t_area) = graphics_frame();
            tmux_img[(t_area.x, t_area.y)]
                .set_symbol("\x1bPtmux;\x1b\x1b]1337;File=inline=1:AAAA\x07\x1b\\");
            let mut s2 = Surface::new(Vec::new());
            s2.paint_images(Arc::new(tmux_img), None, false, &[], &[t_area])
                .unwrap();
            let start2 = s2.writer.len();
            s2.paint(&frame("conversation"), None, false, &[]).unwrap();
            let out2 = String::from_utf8_lossy(&s2.writer[start2..]);
            assert_eq!(out2.matches("\x1bPtmux;\x1b\x1b[8X\x1b\\").count(), 2);

            let thumbnail = Rect::new(2, 4, 8, 2);
            let neighbor = Rect::new(14, 4, 8, 2);
            let popup = Rect::new(2, 0, 20, 3);
            let add = |buffer: &mut Buffer, area: Rect, id| {
                for row in area.top()..area.bottom() {
                    for x in area.left()..area.right() {
                        buffer[(x, row)].set_diff_option(CellDiffOption::Skip);
                    }
                }
                buffer[(area.x, area.y)]
                    .set_symbol(&format!("\x1b_Ga=T,i={id},q=2;AAAA\x1b\\X"))
                    .set_diff_option(CellDiffOption::ForcedWidth(std::num::NonZeroU16::MIN));
            };
            let mut single = frame("");
            add(&mut single, thumbnail, 123);
            let mut multiple = single.clone();
            add(&mut multiple, neighbor, 456);
            let mut preview = multiple.clone();
            add(&mut preview, popup, 789);
            let mut s3 = Surface::new(Vec::new());
            s3.paint_images(
                Arc::new(multiple.clone()),
                None,
                false,
                &[],
                &[thumbnail, neighbor],
            )
            .unwrap();
            for (buffer, areas, deleted, transmitted) in [
                (&preview, vec![thumbnail, neighbor, popup], None, Some(789)),
                (&multiple, vec![thumbnail, neighbor], Some(789), None),
                (&single, vec![thumbnail], Some(456), None),
            ] {
                let start = s3.writer.len();
                s3.paint_images(Arc::new(buffer.clone()), None, false, &[], &areas)
                    .unwrap();
                let out = String::from_utf8_lossy(&s3.writer[start..]);
                assert!(!out.contains("a=d,d=I,i=123") && !out.contains("a=T,i=123"));
                if let Some(id) = deleted {
                    assert!(out.contains(&format!("a=d,d=I,i={id}")));
                }
                if let Some(id) = transmitted {
                    assert!(out.contains(&format!("a=T,i={id}")));
                }
            }
        }

        {
            let (image, area) = graphics_frame();
            let mut surface = Surface::new(Vec::new());
            surface
                .paint_images(
                    Arc::new(image.clone()),
                    Some(Position::new(2, 4)),
                    false,
                    &[],
                    &[area],
                )
                .unwrap();
            let start = surface.writer.len();
            let history = NativeRow::from(vec![Cell::new("h"); 24]);
            surface
                .paint_images(
                    Arc::new(image.clone()),
                    Some(Position::new(2, 4)),
                    false,
                    &[history],
                    &[area],
                )
                .unwrap();
            let bytes = String::from_utf8_lossy(&surface.writer[start..]);
            assert!(bytes.find("a=d,d=I").unwrap() < bytes.find("\r\n").unwrap());
            assert!(bytes.find("\r\n").unwrap() < bytes.find("a=T,i=123").unwrap());
            let start = surface.writer.len();
            surface.paint(&frame("panel"), None, true, &[]).unwrap();
            let bytes = String::from_utf8_lossy(&surface.writer[start..]);
            assert!(bytes.find("a=d,d=I").unwrap() < bytes.find("\x1b[?1049h").unwrap());
            assert!(surface.main.is_none());
            surface
                .paint_images(Arc::new(image), None, false, &[], &[area])
                .unwrap();
            assert_eq!(surface.graphics, [area]);
        }
    }

    #[test]
    fn reset_sgr_clears_bce_and_diff_shifted_matches_reference() {
        let mut parser = crate::test_terminal_parser(6, 24, 0);
        let mut surface = Surface::new(Vec::new());
        let mut colored = Buffer::empty(Rect::new(0, 0, 24, 6));
        colored.set_string(
            0,
            0,
            "red-bg",
            ratatui::style::Style::default().bg(Color::Red),
        );
        surface
            .paint(&colored, Some(Position::new(1, 0)), false, &[])
            .unwrap();
        parser.process(&surface.writer);

        let start = surface.writer.len();
        surface.reset_pending = true;
        let blank = Buffer::empty(Rect::new(0, 0, 24, 6));
        surface
            .paint(&blank, Some(Position::new(0, 0)), false, &[])
            .unwrap();
        let reset_bytes = &surface.writer[start..];
        parser.process(reset_bytes);
        let reset_text = String::from_utf8_lossy(reset_bytes);
        let sgr_reset = reset_text.find("\x1b[0m").expect("SGR reset emitted");
        let clear = reset_text.find("\x1b[2J").expect("full clear emitted");
        assert!(
            sgr_reset < clear,
            "SGR reset must precede erase to prevent BCE bleed: {reset_text:?}"
        );
        // After Clear(All), untouched blank cells must not be written as full-screen space filler.
        assert!(
            reset_text.matches(' ').count() < 12,
            "unexpected blank filler written after Clear(All): {reset_text:?}"
        );
        for y in 0..6 {
            for x in 0..24 {
                assert_eq!(
                    parser.screen().cell(y, x).unwrap().bgcolor(),
                    vt100::Color::Default
                );
            }
        }

        // Non-empty history with an already visible cursor wraps the structural scroll with Hide/Show.
        let history = NativeRow::from(vec![Cell::new("h"); 4]);
        let start = surface.writer.len();
        surface
            .paint(
                &frame("after"),
                Some(Position::new(2, 0)),
                false,
                &[history],
            )
            .unwrap();
        let commit_text = String::from_utf8_lossy(&surface.writer[start..]);
        let hide_pos = commit_text.find("\x1b[?25l").expect("cursor hidden");
        let nl_pos = commit_text.find("\r\n").expect("history newline");
        let show_pos = commit_text.rfind("\x1b[?25h").expect("cursor restored");
        assert!(hide_pos < nl_pos && nl_pos < show_pos);

        // Zero-copy diff_shifted_into must match Buffer::diff on shifted/skip/cleared cells.
        let area = Rect::new(0, 0, 8, 4);
        let mut prev = Buffer::empty(area);
        prev.set_string(0, 1, "keep", ratatui::style::Style::default());
        prev.set_string(0, 2, "old!", ratatui::style::Style::default());
        prev.set_string(4, 2, "pic", ratatui::style::Style::default());
        let mut next = Buffer::empty(area);
        next.set_string(0, 0, "keep", ratatui::style::Style::default());
        next.set_string(0, 1, "diff", ratatui::style::Style::default());
        next.set_string(4, 1, "pic", ratatui::style::Style::default());
        next[(1, 2)].set_diff_option(CellDiffOption::Skip);
        let cleared = [Rect::new(4, 2, 3, 1)];
        let mut actual = Vec::new();
        diff_shifted_into(Some(&prev), &next, 1, &cleared, false, &mut actual);
        let actual_coords: Vec<(u16, u16)> = actual.iter().map(|&(x, y, _)| (x, y)).collect();
        // Row 0 matches prev row 1 ("keep"), row 1 cols 0..4 differ ("diff" vs "old!"),
        // row 1 cols 4..7 equal prev row 2 ("pic") but fall in `cleared`, and row 2 col 1 is Skip.
        for x in 0..4 {
            assert!(!actual_coords.contains(&(x, 0)));
            assert!(actual_coords.contains(&(x, 1)));
        }
        assert!(!actual_coords.contains(&(1, 2)));
        assert!(
            actual_coords.contains(&(4, 1))
                && actual_coords.contains(&(5, 1))
                && actual_coords.contains(&(6, 1))
        );

        let mut plain_diff = Vec::new();
        diff_shifted_into(Some(&prev), &next, 0, &[], false, &mut plain_diff);
        let expected: Vec<(u16, u16)> = prev
            .diff(&next)
            .into_iter()
            .map(|(x, y, _)| (x, y))
            .collect();
        assert_eq!(
            plain_diff
                .iter()
                .map(|&(x, y, _)| (x, y))
                .collect::<Vec<_>>(),
            expected
        );
    }
}
