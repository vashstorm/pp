//! Grapheme-safe search filter input and sanitized paste helpers.

use unicode_segmentation::UnicodeSegmentation;

/// Delete the last grapheme cluster from `buffer`, returning whether anything was removed.
pub fn pop_grapheme(buffer: &mut String) -> bool {
    let Some((index, _)) = buffer.grapheme_indices(true).next_back() else {
        return false;
    };
    buffer.truncate(index);
    true
}

/// Delete trailing whitespace and the preceding word from `buffer` (shell `Ctrl+W` semantics).
pub fn pop_word(buffer: &mut String) -> bool {
    let trimmed_end = buffer.trim_end().len();
    if trimmed_end == 0 {
        if buffer.is_empty() {
            return false;
        }
        buffer.clear();
        return true;
    }
    let word_start = buffer[..trimmed_end]
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(idx, ch)| idx + ch.len_utf8());
    buffer.truncate(word_start);
    true
}

/// Append pasted text into a single-line filter buffer, replacing control characters with spaces.
pub fn push_sanitized_paste(buffer: &mut String, text: &str) {
    buffer.extend(
        text.chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pop_grapheme_removes_multi_scalar_cluster_intact() {
        // Unicode test payload: ZWJ family/technologist emoji + CJK + ASCII.
        let mut s = "a中👩‍💻".to_owned();
        assert!(pop_grapheme(&mut s));
        assert_eq!(s, "a中");
        assert!(pop_grapheme(&mut s));
        assert_eq!(s, "a");
        assert!(pop_grapheme(&mut s));
        assert_eq!(s, "");
        assert!(!pop_grapheme(&mut s));
    }

    #[test]
    fn pop_word_removes_trailing_whitespace_and_previous_word() {
        let mut s = "cargo test  --locked  ".to_owned();
        assert!(pop_word(&mut s));
        assert_eq!(s, "cargo test  ");
        assert!(pop_word(&mut s));
        assert_eq!(s, "cargo ");
        assert!(pop_word(&mut s));
        assert_eq!(s, "");
        assert!(!pop_word(&mut s));

        let mut spaces = "   ".to_owned();
        assert!(pop_word(&mut spaces));
        assert_eq!(spaces, "");

        // Unicode payload verifies word boundary slicing across CJK/emoji.
        let mut unicode = "hello 你好世界 🚀".to_owned();
        assert!(pop_word(&mut unicode));
        assert_eq!(unicode, "hello 你好世界 ");
        assert!(pop_word(&mut unicode));
        assert_eq!(unicode, "hello ");
    }

    #[test]
    fn push_sanitized_paste_normalizes_control_characters() {
        let mut s = String::new();
        push_sanitized_paste(&mut s, "foo\r\nbar\t\x1bbaz");
        assert_eq!(s, "foo  bar  baz");
    }
}
