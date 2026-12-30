//! `rg` single-file search: collector, bounded reads and result folding.
use anyhow::{Context, Result, ensure};
use grep_matcher::Matcher;
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkMatch};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    sync::Arc,
    time::Instant,
};

use super::args::OutputMode;
use super::paths::Target;
use super::{MAX_FILE, MAX_LINE};

use pp_core::cancellation;
use pp_core::cancellation::CancellationToken;

pub(super) fn build_searcher(
    multiline: bool,
    before: usize,
    after: usize,
    line_number: bool,
) -> Searcher {
    SearcherBuilder::new()
        .line_number(line_number)
        .multi_line(multiline)
        .binary_detection(BinaryDetection::quit(b'\0'))
        .before_context(before)
        .after_context(after)
        .heap_limit(Some(64 * 1024 * 1024))
        .build()
}
pub(super) struct Row {
    pub(super) number: usize,
    pub(super) text: String,
    pub(super) matched: bool,
    pub(super) truncated: bool,
    pub(super) column: Option<usize>,
}
pub(super) struct Found {
    pub(super) target: Target,
    pub(super) rows: Vec<Row>,
    pub(super) matches: usize,
    pub(super) capped: bool,
    pub(super) bytes: Option<Arc<str>>,
}

pub(super) fn check(token: &CancellationToken, deadline: Instant) -> Result<()> {
    cancellation::check(token)?;
    ensure!(
        Instant::now() < deadline,
        "rg timed out after 30s; narrow paths or pattern"
    );
    Ok(())
}

struct Collector<'a, M> {
    matcher: &'a M,
    rows: BTreeMap<usize, Row>,
    matches: usize,
    limit: usize,
    output_mode: OutputMode,
    multiline: bool,
    collect_rows: bool,
    ranges: &'a [(usize, usize)],
    token: &'a CancellationToken,
    deadline: Instant,
    max_count: Option<usize>,
}
impl<M: Matcher> Collector<'_, M> {
    fn capped(&self) -> bool {
        self.max_count.is_some_and(|max| self.matches >= max)
    }
    fn row(&mut self, bytes: &[u8], number: usize, matched: bool) {
        let raw = String::from_utf8_lossy(bytes);
        let raw = raw.trim_end_matches(['\n', '\r']);
        let truncated = raw.len() > MAX_LINE;
        let (text, column) = if truncated {
            let mut offset = if matched {
                self.matcher
                    .find(raw.as_bytes())
                    .ok()
                    .flatten()
                    .map(|m| m.start())
                    .unwrap_or(0)
            } else {
                0
            };
            while offset > 0 && !raw.is_char_boundary(offset) {
                offset -= 1;
            }
            let mut start = if matched && offset > MAX_LINE.saturating_sub(3) {
                offset.saturating_sub((MAX_LINE - 6) / 2)
            } else {
                0
            };
            while start > 0 && !raw.is_char_boundary(start) {
                start -= 1;
            }
            let prefix = if start > 0 { "..." } else { "" };
            let mut end = (start + MAX_LINE - prefix.len() - 3).min(raw.len());
            while end > start && !raw.is_char_boundary(end) {
                end -= 1;
            }
            let suffix = if end < raw.len() { "..." } else { "" };
            (
                format!("{prefix}{}{suffix}", &raw[start..end]),
                matched.then(|| raw[..offset.min(raw.len())].chars().count() + 1),
            )
        } else {
            (raw.to_owned(), None)
        };
        self.rows
            .entry(number)
            .and_modify(|r| {
                if matched {
                    r.matched = true;
                    r.text = text.clone();
                    r.truncated = truncated;
                    r.column = column;
                }
            })
            .or_insert(Row {
                number,
                text,
                matched,
                truncated,
                column,
            });
    }
}
impl<M: Matcher> Sink for Collector<'_, M> {
    type Error = io::Error;
    fn matched(&mut self, _: &Searcher, m: &SinkMatch<'_>) -> io::Result<bool> {
        if self.token.is_cancelled() || Instant::now() >= self.deadline {
            return Ok(false);
        }
        // Stop after max_count: the after-context of the previous match was already delivered.
        if self.capped() {
            return Ok(false);
        }
        let n = m.line_number().unwrap_or(1) as usize;
        if self.multiline && self.output_mode != OutputMode::Content {
            // A multiline callback can merge several matches; the range is derived from each match's start line.
            let range = m.bytes_range_in_buffer();
            let mut offset = range.start;
            let mut number = n;
            self.matcher
                .find_iter_at(m.buffer(), range.start, |matched| {
                    if matched.start() > range.end
                        || matched.end() > range.end
                        || self.token.is_cancelled()
                        || Instant::now() >= self.deadline
                    {
                        return false;
                    }
                    number += m.buffer()[offset..matched.start()]
                        .iter()
                        .filter(|b| **b == b'\n')
                        .count();
                    offset = matched.start();
                    if self.ranges.is_empty()
                        || self
                            .ranges
                            .iter()
                            .any(|(a, b)| number >= *a && number <= *b)
                    {
                        self.matches += 1;
                    }
                    !self.capped()
                        && (self.output_mode != OutputMode::FilesWithMatches || self.matches == 0)
                })
                .map_err(|_| io::Error::other("rg matcher failed"))?;
            return Ok(!self.capped()
                && (self.output_mode != OutputMode::FilesWithMatches || self.matches == 0));
        }
        if !self.ranges.is_empty() && !self.ranges.iter().any(|(a, b)| n >= *a && n <= *b) {
            return Ok(true);
        }
        if self.output_mode == OutputMode::FilesWithMatches {
            self.matches = 1;
            return Ok(false);
        }
        if self.output_mode == OutputMode::Count {
            self.matches += m.lines().count();
            if let Some(max) = self.max_count {
                self.matches = self.matches.min(max);
            }
            return Ok(!self.capped());
        }
        self.matches += 1;
        if self.matches > self.limit {
            return Ok(false);
        }
        if self.collect_rows {
            for (i, line) in m.bytes().split_inclusive(|b| *b == b'\n').enumerate() {
                self.row(line, n + i, true);
            }
        }
        Ok(true)
    }
    fn context(&mut self, _: &Searcher, c: &SinkContext<'_>) -> io::Result<bool> {
        if self.token.is_cancelled() || Instant::now() >= self.deadline {
            return Ok(false);
        }
        let n = c.line_number().unwrap_or(1) as usize;
        if self.ranges.is_empty() || self.ranges.iter().any(|(a, b)| n >= *a && n <= *b) {
            self.row(c.bytes(), n, false);
        }
        Ok(true)
    }
    fn binary_data(&mut self, _: &Searcher, _: u64) -> io::Result<bool> {
        if self.output_mode == OutputMode::Count {
            return Err(io::Error::other("binary file not fully searched"));
        }
        Ok(true)
    }
}
struct CheckedReader<'a> {
    file: File,
    token: &'a CancellationToken,
    deadline: Instant,
}
impl Read for CheckedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.token.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "rg interrupted"));
        }
        let n = self.file.read(buf)?;
        if n >= 64 * 1024 && Instant::now() >= self.deadline {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "rg interrupted"));
        }
        Ok(n)
    }
}
fn resolve_display(target: &mut Target, cwd: &std::path::Path) {
    if target.display.is_empty() {
        target.display = target
            .path
            .strip_prefix(cwd)
            .unwrap_or(&target.path)
            .to_string_lossy()
            .into_owned();
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) fn run_file<M: Matcher>(
    matcher: &M,
    searcher: &mut Searcher,
    buffer: &mut Vec<u8>,
    mut target: Target,
    cwd: &std::path::Path,
    context_before: usize,
    context_after: usize,
    multiline: bool,
    cap: usize,
    max_count: Option<usize>,
    output_mode: OutputMode,
    collect_rows: bool,
    capture_snapshot: bool,
    token: &CancellationToken,
    deadline: Instant,
) -> Result<(Option<Found>, Option<String>)>
where
    M::Error: std::fmt::Display,
{
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc_nofollow())
        .open(&target.path)
        .with_context(|| {
            resolve_display(&mut target, cwd);
            format!("opening {}", target.display)
        })?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "rg requires a regular file");
    let large_warning = if metadata.len() > MAX_FILE && (multiline || !target.explicit) {
        resolve_display(&mut target, cwd);
        Some(format!("{}: searched only the first 4 MiB", target.display))
    } else {
        None
    };
    let mut collector = Collector {
        matcher,
        rows: BTreeMap::new(),
        matches: 0,
        limit: cap,
        max_count,
        output_mode,
        multiline,
        collect_rows,
        ranges: &target.ranges,
        token,
        deadline,
    };
    let found = if metadata.len() <= MAX_FILE || !target.explicit || multiline {
        buffer.clear();
        let reserve = metadata.len().min(MAX_FILE) as usize;
        if buffer.capacity() < reserve {
            buffer.reserve(reserve - buffer.capacity());
        }
        CheckedReader {
            file,
            token,
            deadline,
        }
        .take(MAX_FILE)
        .read_to_end(buffer)?;
        searcher.search_slice(matcher, buffer, &mut collector)
    } else {
        searcher.search_reader(
            matcher,
            CheckedReader {
                file,
                token,
                deadline,
            },
            &mut collector,
        )
    };
    if token.is_cancelled() {
        check(token, deadline)?;
    }
    found.map_err(|e| anyhow::anyhow!("rg search failed: {e}"))?;
    if collector.matches == 0 {
        return Ok((None, large_warning));
    }
    let bytes = if capture_snapshot && metadata.len() <= MAX_FILE {
        std::str::from_utf8(buffer).ok().map(Arc::<str>::from)
    } else {
        None
    };
    let matches = collector.matches;
    let rows = if collect_rows {
        let matched: Vec<usize> = collector
            .rows
            .values()
            .filter(|r| r.matched)
            .map(|r| r.number)
            .collect();
        // Both `collector.rows` (BTreeMap) and `matched` are sorted ascending: sweep in O(rows + matches).
        let mut mi = 0usize;
        collector
            .rows
            .into_values()
            .filter(|r| {
                while mi < matched.len() && matched[mi].saturating_add(context_after) < r.number {
                    mi += 1;
                }
                mi < matched.len() && r.number >= matched[mi].saturating_sub(context_before)
            })
            .collect()
    } else {
        Vec::new()
    };
    resolve_display(&mut target, cwd);
    Ok((
        Some(Found {
            target,
            rows,
            matches: if output_mode == OutputMode::Content {
                matches.min(cap)
            } else {
                matches
            },
            capped: output_mode == OutputMode::Content && matches > cap,
            bytes,
        }),
        large_warning,
    ))
}
fn libc_nofollow() -> i32 {
    (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32
}
