//! Attachment marker formatting and parsing shared between transcript display and input editing.

pub fn marker(number: u64, icons: pp_config::config::IconMode) -> String {
    match icons {
        pp_config::config::IconMode::Nerd => format!("\u{f03e} #{number}"),
        pp_config::config::IconMode::Unicode => format!("▣ #{number}"),
        pp_config::config::IconMode::Ascii => format!("[img #{number}]"),
    }
}

pub fn parse_marker_number(marker: &str) -> Option<&str> {
    if let Some((_, digits)) = marker.rsplit_once('#') {
        let digits = digits.strip_suffix(']').unwrap_or(digits);
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return Some(digits);
        }
    }
    if let Some(digits) = marker
        .strip_prefix("[图片 ")
        .and_then(|rest| rest.strip_suffix(']'))
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(digits);
    }
    None
}

pub fn display_marker<'a>(
    raw: &'a str,
    icons: pp_config::config::IconMode,
) -> std::borrow::Cow<'a, str> {
    if let Some(digits) = parse_marker_number(raw)
        && let Ok(number) = digits.parse::<u64>()
    {
        return marker(number, icons).into();
    }
    raw.into()
}
