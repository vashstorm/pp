//! Optional token budget for the search body; structured metadata stays outside the budget.
use anyhow::{Result, ensure};
use pp_core::context::{estimate_tokens, estimate_tokens_from_bytes};

const NOTICE: &str = "Output truncated by token limit; narrow paths or pattern.";

pub(super) struct Budget {
    max_tokens: Option<u64>,
    pub(super) reached: bool,
    tracked_len: usize,
    body_bytes: u64,
    has_image_prefix: bool,
}

/// JSON string body byte length (excluding outer quotes) produced by `serde_json`,
/// matching `pp_core::context::estimate_bytes` for non-image strings.
fn json_body_bytes(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let mut total = bytes.len() as u64;
    for &b in bytes {
        match b {
            b'"' | b'\\' | b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => total += 1,
            0x00..=0x1f => total += 5, // \u00XX
            _ => {}
        }
    }
    total
}

fn may_contain_data_image_prefix(head: &str) -> bool {
    let prefix = "data:image/";
    let limit = head.len().min(prefix.len());
    head.as_bytes()[..limit] == prefix.as_bytes()[..limit]
}

impl Budget {
    pub(super) fn new(max_tokens: Option<u64>) -> Result<Self> {
        ensure!(max_tokens != Some(0), "max_output_tokens must be positive");
        Ok(Self {
            max_tokens,
            reached: false,
            tracked_len: 0,
            body_bytes: 0,
            has_image_prefix: false,
        })
    }

    pub(super) fn enabled(&self) -> bool {
        self.max_tokens.is_some()
    }

    pub(super) fn try_push(&mut self, content: &mut String, text: &str) -> Result<bool> {
        let Some(limit) = self.max_tokens else {
            content.push_str(text);
            return Ok(true);
        };
        if content.len() != self.tracked_len {
            self.tracked_len = content.len();
            self.body_bytes = json_body_bytes(content);
            self.has_image_prefix = content.starts_with("data:image/") && content.len() <= 80;
        }
        let text_bytes = if (content.len() < 11 && may_contain_data_image_prefix(content))
            || self.has_image_prefix
        {
            None
        } else {
            Some(json_body_bytes(text))
        };
        let fits = match text_bytes {
            None => estimate_tokens(&format!("{content}{text}\n\n{NOTICE}"))? <= limit,
            Some(tb) => {
                // Outer quotes (2) + body + text + "\n\n" (4 bytes escaped) + NOTICE (pure ASCII).
                let candidate_bytes = 2 + self.body_bytes + tb + 4 + NOTICE.len() as u64;
                estimate_tokens_from_bytes(candidate_bytes) <= limit
            }
        };
        if fits {
            content.push_str(text);
            self.tracked_len = content.len();
            self.body_bytes += text_bytes.unwrap_or_else(|| json_body_bytes(text));
            self.has_image_prefix = content.starts_with("data:image/") && content.len() <= 80;
        } else {
            self.reached = true;
        }
        Ok(fits)
    }

    pub(super) fn finish(&self, content: &mut String) -> Result<()> {
        if let Some(limit) = self.max_tokens.filter(|_| self.reached) {
            let notice = if content.is_empty() {
                NOTICE.to_owned()
            } else {
                format!("\n\n{NOTICE}")
            };
            if estimate_tokens(&format!("{content}{notice}"))? <= limit
                && content.len() + notice.len() <= super::MAX_OUTPUT
            {
                content.push_str(&notice);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_budget_matches_estimate_tokens() {
        let samples = [
            "plain ascii line\n",
            "line with \"quotes\", \\slash\\, \ttab, \x07bell and 中文😀\n",
            "data:image/png;base64,AAAA\n",
        ];
        for sample in samples {
            let mut b = Budget::new(Some(100)).unwrap();
            let mut content = String::new();
            for _ in 0..30 {
                let expected =
                    estimate_tokens(&format!("{content}{sample}\n\n{NOTICE}")).unwrap() <= 100;
                let mut clone = content.clone();
                let got = b.try_push(&mut clone, sample).unwrap();
                assert_eq!(got, expected);
                content = clone;
            }
        }
    }
}
