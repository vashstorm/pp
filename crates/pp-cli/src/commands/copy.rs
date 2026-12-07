use anyhow::{Result, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyMode {
    Response,
    Code,
}

impl CopyMode {
    pub const ALL: [Self; 2] = [Self::Response, Self::Code];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Response => "response",
            Self::Code => "code",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Response => "Copy the latest assistant response as Markdown",
            Self::Code => "Copy fenced code blocks from the latest assistant response",
        }
    }

    pub fn parse(argument: &str) -> Result<Self> {
        match argument {
            "" | "response" => Ok(Self::Response),
            "code" => Ok(Self::Code),
            _ => bail!("usage: /copy [code]"),
        }
    }
}

/// Extract CommonMark fenced code block bodies (backtick or tilde fences, 3+ chars, up to 3
/// leading spaces) in document order.
pub fn extract_code_blocks(markdown: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut active_fence: Option<(char, usize)> = None;
    let mut current = String::new();

    for raw_line in markdown.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some((fence_char, fence_len)) = active_fence {
            if is_closing_fence(line, fence_char, fence_len) {
                blocks.push(std::mem::take(&mut current));
                active_fence = None;
            } else {
                if !current.is_empty() {
                    current.push('\n');
                }
                current.push_str(line);
            }
        } else if let Some(fence) = parse_opening_fence(line) {
            active_fence = Some(fence);
            current.clear();
        }
    }

    if active_fence.is_some() && !current.is_empty() {
        blocks.push(current);
    }

    blocks
}

/// Prepare the clipboard payload for `/copy` from the latest assistant Markdown response.
/// Returns `(payload, code_block_count)` where `code_block_count` is `0` for `CopyMode::Response`.
pub fn select_copy_payload(mode: CopyMode, markdown: &str) -> Result<(String, usize)> {
    match mode {
        CopyMode::Response => Ok((markdown.to_owned(), 0)),
        CopyMode::Code => {
            let blocks = extract_code_blocks(markdown);
            if blocks.is_empty() {
                bail!("No fenced code block found in the latest assistant response.");
            }
            let count = blocks.len();
            Ok((blocks.join("\n\n"), count))
        }
    }
}

fn strip_up_to_three_spaces(line: &str) -> &str {
    let mut bytes = line.as_bytes();
    let mut stripped = 0;
    while stripped < 3 && bytes.first() == Some(&b' ') {
        bytes = &bytes[1..];
        stripped += 1;
    }
    &line[stripped..]
}

fn parse_opening_fence(line: &str) -> Option<(char, usize)> {
    let trimmed = strip_up_to_three_spaces(line);
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&ch| ch == first).count();
    if count < 3 {
        return None;
    }
    let rest = &trimmed[count..];
    // Per CommonMark, backtick fence info strings may not contain backticks.
    if first == '`' && rest.contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_closing_fence(line: &str, fence_char: char, min_len: usize) -> bool {
    let trimmed = strip_up_to_three_spaces(line);
    let count = trimmed.chars().take_while(|&ch| ch == fence_char).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}
