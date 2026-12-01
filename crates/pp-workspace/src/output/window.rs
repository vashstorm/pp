//! Bounded output window: retained head plus a tail ring buffer.
use std::collections::VecDeque;

#[derive(Clone)]
pub(super) struct Window {
    pub(super) head: Vec<u8>,
    pub(super) tail: VecDeque<u8>,
    pub(super) head_limit: usize,
    pub(super) tail_limit: usize,
    pub(super) total: u64,
}

impl Window {
    pub(super) fn new(limit: usize, head: usize) -> Self {
        let head_limit = head.min(limit / 2);
        Self {
            head: Vec::new(),
            tail: VecDeque::new(),
            head_limit,
            tail_limit: limit - head_limit,
            total: 0,
        }
    }

    pub(super) fn append(&mut self, bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len() as u64);
        let take = bytes.len().min(self.head_limit - self.head.len());
        self.head.extend_from_slice(&bytes[..take]);
        let bytes = &bytes[take..];
        if bytes.len() >= self.tail_limit {
            self.tail.clear();
            self.tail.extend(&bytes[bytes.len() - self.tail_limit..]);
        } else {
            let drop = self
                .tail
                .len()
                .saturating_add(bytes.len())
                .saturating_sub(self.tail_limit);
            self.tail.drain(..drop);
            self.tail.extend(bytes);
        }
    }

    fn trimmed_bounds(&self) -> (usize, usize) {
        let head = trim_incomplete_utf8_end(&self.head);
        let (tail_front, tail_back) = self.tail.as_slices();
        let skip = trim_incomplete_utf8_start_len(tail_front, tail_back);
        let tail_len = self.tail.len().saturating_sub(skip);
        (head.len(), tail_len)
    }

    fn tail_byte(&self, skip: usize, index: usize) -> u8 {
        self.tail[skip + index]
    }

    /// O(1) equivalent of `self.render(artifact).1` without building or copying the rendered string.
    pub(super) fn elided_bytes(&self, artifact: bool) -> u64 {
        let raw_len = self.head.len() + self.tail.len();
        if self.total <= raw_len as u64 {
            return 0;
        }
        let (head_len, tail_len) = self.trimmed_bounds();
        if !artifact {
            return self.total - (head_len + tail_len) as u64;
        }
        let limit = self.head_limit + self.tail_limit;
        let reserve = 38 + decimal_digits(self.total);
        if limit < reserve {
            return self.total;
        }
        let budget = limit - reserve;
        let head_kept = if head_len > budget {
            let mut end = budget;
            while end > 0 && !is_utf8_char_boundary(self.head[end]) {
                end -= 1;
            }
            end
        } else {
            head_len
        };
        let tail_skip_base = self.tail.len() - tail_len;
        let mut start = tail_len.saturating_sub(budget - head_kept);
        while start < tail_len && (self.tail_byte(tail_skip_base, start) & 0xC0) == 0x80 {
            start += 1;
        }
        let tail_kept = tail_len - start;
        self.total - (head_kept + tail_kept) as u64
    }

    fn parts(&self) -> (String, String, u64) {
        let (tail_front, tail_back) = self.tail.as_slices();
        if self.total <= (self.head.len() + self.tail.len()) as u64 {
            let mut all = Vec::with_capacity(self.head.len() + self.tail.len());
            all.extend_from_slice(&self.head);
            all.extend_from_slice(tail_front);
            all.extend_from_slice(tail_back);
            return (String::from_utf8_lossy(&all).into_owned(), String::new(), 0);
        }
        let head = trim_incomplete_utf8_end(&self.head);
        let skip = trim_incomplete_utf8_start_len(tail_front, tail_back);
        let mut tail_buf = Vec::with_capacity(self.tail.len().saturating_sub(skip));
        if skip < tail_front.len() {
            tail_buf.extend_from_slice(&tail_front[skip..]);
            tail_buf.extend_from_slice(tail_back);
        } else {
            tail_buf.extend_from_slice(&tail_back[skip - tail_front.len()..]);
        }
        let omitted = self.total - (head.len() + tail_buf.len()) as u64;
        (
            String::from_utf8_lossy(head).into_owned(),
            String::from_utf8_lossy(&tail_buf).into_owned(),
            omitted,
        )
    }

    pub(super) fn render(&self, artifact: bool) -> (String, u64) {
        let (mut head, mut tail, mut omitted) = self.parts();
        if omitted == 0 {
            return (head, 0);
        }
        let label = if artifact {
            "ARTIFACT TRUNCATED"
        } else {
            "OUTPUT TRUNCATED"
        };
        if artifact {
            let limit = self.head_limit + self.tail_limit;
            let reserve = format!("\n[{label}: {} bytes omitted]\n", self.total).len();
            if limit < reserve {
                let marker = "[TRUNCATED]";
                return (marker[..limit.min(marker.len())].to_owned(), self.total);
            }
            let budget = limit - reserve;
            let mut end = head.len().min(budget);
            while !head.is_char_boundary(end) {
                end -= 1;
            }
            head.truncate(end);
            let mut start = tail.len().saturating_sub(budget - head.len());
            while !tail.is_char_boundary(start) {
                start += 1;
            }
            tail.drain(..start);
            omitted = self.total - (head.len() + tail.len()) as u64;
        }
        (
            format!("{head}\n[{label}: {omitted} bytes omitted]\n{tail}"),
            omitted,
        )
    }
}

fn decimal_digits(mut n: u64) -> usize {
    let mut digits = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

fn is_utf8_char_boundary(byte: u8) -> bool {
    (byte as i8) >= -0x40
}

fn utf8_expected_len(lead: u8) -> usize {
    if lead < 0x80 {
        1
    } else if (lead & 0xE0) == 0xC0 {
        2
    } else if (lead & 0xF0) == 0xE0 {
        3
    } else if (lead & 0xF8) == 0xF0 {
        4
    } else {
        0
    }
}

fn trim_incomplete_utf8_end(bytes: &[u8]) -> &[u8] {
    let len = bytes.len();
    if len == 0 || bytes[len - 1] < 0x80 {
        return bytes;
    }
    let floor = len.saturating_sub(3);
    let mut pos = len;
    while pos > floor && (bytes[pos - 1] & 0xC0) == 0x80 {
        pos -= 1;
    }
    if pos > 0 {
        let lead = pos - 1;
        let expected = utf8_expected_len(bytes[lead]);
        if expected > 1 && len - lead < expected && std::str::from_utf8(&bytes[lead..]).is_err() {
            return &bytes[..lead];
        }
    }
    bytes
}

fn trim_incomplete_utf8_start_len(front: &[u8], back: &[u8]) -> usize {
    let total = front.len() + back.len();
    let max_skip = total.min(3);
    let mut skip = 0;
    while skip < max_skip {
        let byte = if skip < front.len() {
            front[skip]
        } else {
            back[skip - front.len()]
        };
        if (byte & 0xC0) != 0x80 {
            break;
        }
        skip += 1;
    }
    skip
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{fixture, read};
    use pp_config::config::OutputSettings;
    use pp_core::cancellation::CancellationToken;
    use pp_core::events::OutputStream;
    use std::fs;

    #[test]
    fn artifact_head_tail_boundaries_and_full_capture() {
        let settings = OutputSettings {
            artifact_spill_threshold: 12,
            artifact_head_bytes: 4,
            output_max_columns: 0,
            ..Default::default()
        };
        for count in [0, 11, 12, 13, 4097] {
            let (dir, store, mut sink) = fixture(settings);
            let text = if count == 0 {
                String::new()
            } else {
                format!("HEAD{}TAIL", "x".repeat(count - 8))
            };
            for chunk in text.as_bytes().chunks(3) {
                sink.append(OutputStream::Stdout, chunk);
            }
            if count <= 12 {
                assert!(!dir.path().join("session").exists());
            }
            sink.finish();
            let result = sink.value();
            assert_eq!(result["total_bytes"], count);
            if count <= 12 {
                assert_eq!(result["output"], text);
                assert!(result.get("artifact").is_none());
                assert!(!dir.path().join("session").exists());
            } else {
                let output = result["output"].as_str().unwrap();
                assert!(output.starts_with("HEAD"));
                assert!(output.ends_with("TAIL"));
                assert!(output.len() < 100);
                assert_eq!(result["artifact"]["complete"], true);
                assert!(
                    result["notice"]
                        .as_str()
                        .unwrap()
                        .contains("Full saved output")
                );
                assert_eq!(
                    read(
                        store
                            .snapshot(
                                result["artifact"]["uri"].as_str().unwrap(),
                                &CancellationToken::new()
                            )
                            .unwrap()
                    ),
                    text
                );
            }
        }
    }

    #[test]
    fn artifact_utf8_windows_and_missing_final_metadata_remain_honest() {
        let settings = OutputSettings {
            artifact_spill_threshold: 17,
            artifact_head_bytes: 6,
            output_max_columns: 0,
            artifact_max_bytes: 128,
        };
        let (dir, store, mut sink) = fixture(settings);
        let text = "中😀尾部".repeat(100);
        for chunk in text.as_bytes().chunks(7) {
            sink.append(OutputStream::Stdout, chunk);
        }
        sink.finish();
        assert!(!sink.preview().contains('�'));
        let uri = sink.value()["artifact"]["uri"].as_str().unwrap().to_owned();
        let saved = store.snapshot(&uri, &CancellationToken::new()).unwrap();
        assert!(!read(saved).contains('�'));
        fs::remove_file(dir.path().join("session/0.meta.json")).unwrap();
        let interrupted = store.snapshot(&uri, &CancellationToken::new()).unwrap();
        assert_eq!(interrupted.metadata["complete"], false);
        assert_eq!(interrupted.metadata["interrupted"], true);
    }

    #[test]
    fn elided_bytes_matches_render_for_multibyte_and_tiny_budgets() {
        for (limit, head, chunk) in [
            (256, 64, b"short".as_slice()),
            (256, 64, "中文😀边界测试".repeat(30).as_bytes()),
            (
                32,
                16,
                b"exceeds tiny limit with reserve larger than budget",
            ),
        ] {
            let mut w = super::Window::new(limit, head);
            for part in chunk.chunks(5) {
                w.append(part);
            }
            for artifact in [false, true] {
                assert_eq!(w.elided_bytes(artifact), w.render(artifact).1);
            }
        }
    }
}
