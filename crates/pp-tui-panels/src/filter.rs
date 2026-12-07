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
    fn push_sanitized_paste_normalizes_control_characters() {
        let mut s = String::new();
        push_sanitized_paste(&mut s, "foo\r\nbar\t\x1bbaz");
        assert_eq!(s, "foo  bar  baz");
    }
}
