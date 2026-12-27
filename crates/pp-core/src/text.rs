use std::borrow::Cow;

pub fn display_text(text: &str) -> Cow<'_, str> {
    fn unsafe_control(c: char) -> bool {
        (c <= '\u{1f}' && c != '\n' && c != '\t') || c == '\u{7f}'
    }
    if !text.chars().any(unsafe_control) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .map(|c| if unsafe_control(c) { '\u{fffd}' } else { c })
            .collect(),
    )
}

/// Truncates `text` to at most `max_chars` Unicode scalar values, appending `suffix`
/// only when truncation occurs. Returns `Cow::Borrowed` when no truncation is needed.
pub fn truncate_chars<'a>(text: &'a str, max_chars: usize, suffix: &str) -> Cow<'a, str> {
    let Some((byte_idx, _)) = text.char_indices().nth(max_chars) else {
        return Cow::Borrowed(text);
    };
    let mut out = String::with_capacity(byte_idx + suffix.len());
    out.push_str(&text[..byte_idx]);
    out.push_str(suffix);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_chars_handles_ascii_unicode_exact_and_zero_limits() {
        let cases = [
            // (input, max_chars, suffix, expected, borrowed)
            ("hello", 5, "…", "hello", true),
            ("hello", 10, "…", "hello", true),
            ("hello!", 5, "…", "hello…", false),
            ("hello", 0, "…", "…", false),
            ("", 0, "…", "", true),
            // Multibyte CJK characters must slice on UTF-8 char boundaries.
            ("你好世界", 2, "…", "你好…", false),
            ("你好世界", 4, "…", "你好世界", true),
            ("a你b好", 3, "...", "a你b...", false),
        ];
        for (input, max_chars, suffix, expected, expect_borrowed) in cases {
            let result = truncate_chars(input, max_chars, suffix);
            assert_eq!(result.as_ref(), expected);
            assert_eq!(matches!(result, Cow::Borrowed(_)), expect_borrowed);
        }
    }
}
