//! Answer collection, menu rebuilding and text/icon helpers.

use super::*;

impl Panel {
    /// Builds the answers in the original question order; multi-select labels follow the
    /// original option order and custom answers keep their raw text.
    pub(super) fn collect_answers(&self) -> Vec<AskAnswer> {
        self.questions
            .questions
            .iter()
            .enumerate()
            .map(|(index, question)| {
                let state = &self.states[index];
                let selected_options = state
                    .selected
                    .iter()
                    .filter_map(|&item| question.options.get(item))
                    .map(|option| option.label.clone())
                    .collect();
                let custom_input = (!state.custom.is_empty()).then(|| state.custom.clone());
                AskAnswer {
                    id: question.id.clone(),
                    selected_options,
                    custom_input,
                }
            })
            .collect()
    }

    pub(super) fn rebuild_menu(&mut self, index: usize) {
        self.review = None;
        let question = &self.questions.questions[index];
        let state = &mut self.states[index];
        let custom = !state.custom.is_empty();
        for item in state.menu.items_mut() {
            let selected = if item.value == question.options.len() {
                custom
            } else {
                state.selected.contains(&item.value)
            };
            item.icon = Some(selection_icon(question.multi, selected));
            item.current = selected;
            if item.value == question.options.len() {
                item.description = menu_text(&state.custom);
            }
        }
    }
}

/// Option list: the original options plus the recommended badge, with the custom-answer
/// entry always appended last.
pub(super) fn insert_custom_text(editor: &mut TextArea<'static>, text: &str) {
    // TextArea::insert_str strips one CR before every LF and at EOF. Duplicate
    // only those CRs in its input so the stored editor text remains byte-exact.
    if !text.contains("\r\n") && !text.ends_with('\r') {
        editor.insert_str(text);
        return;
    }
    let mut insertion = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            insertion.push('\n');
        }
        insertion.push_str(line);
        if line.ends_with('\r') {
            insertion.push('\r');
        }
    }
    editor.insert_str(insertion);
}

pub(super) fn menu_text(text: &str) -> String {
    let safe = display_text(text);
    let mut output = String::with_capacity(safe.len());
    let mut column = 0;
    for part in safe.split_inclusive(['\n', '\t']) {
        let (plain, separator) = if let Some(text) = part.strip_suffix('\n') {
            (text, Some('\n'))
        } else if let Some(text) = part.strip_suffix('\t') {
            (text, Some('\t'))
        } else {
            (part, None)
        };
        for grapheme in Span::raw(plain).styled_graphemes(Style::default()) {
            output.push_str(grapheme.symbol);
            column += Span::raw(grapheme.symbol).width();
        }
        if let Some(separator) = separator {
            let spaces = if separator == '\t' { 4 - column % 4 } else { 1 };
            output.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        }
    }
    output
}

pub(super) fn menu_items(
    question: &pp_core::interaction::AskQuestion,
    selected: &[usize],
    custom: bool,
) -> Vec<MenuItem<usize>> {
    let count = question.options.len();
    let mut items = Vec::with_capacity(count + 1);
    for (index, option) in question.options.iter().enumerate() {
        let chosen = selected.contains(&index);
        let icon = selection_icon(question.multi, chosen);
        let mut label = menu_text(&option.label);
        if question.recommended == Some(index) {
            label.push_str(" (Recommended)");
        }
        items.push(MenuItem {
            value: index,
            label,
            description: option
                .description
                .as_deref()
                .map(menu_text)
                .unwrap_or_default(),
            icon: Some(icon),
            current: chosen,
        });
    }
    items.push(MenuItem {
        value: count,
        label: OTHER_LABEL.to_string(),
        description: String::new(),
        icon: Some(selection_icon(question.multi, custom)),
        current: custom,
    });
    items
}

pub(in crate::tui) fn selection_icon(multi: bool, selected: bool) -> &'static str {
    match crate::tui::themes::current_icons() {
        pp_config::config::IconMode::Nerd => match (multi, selected) {
            // Use large outlined glyphs from the same family so the icon does not shrink through
            // font fallback once selected.
            (true, true) => "󰄲",
            (true, false) => "󰄱",
            (false, true) => "󰐾",
            (false, false) => "󰐽",
        },
        pp_config::config::IconMode::Unicode => match (multi, selected) {
            (true, true) => "▣",
            (true, false) => "□",
            (false, true) => "◉",
            (false, false) => "○",
        },
        pp_config::config::IconMode::Ascii => match (multi, selected) {
            (true, true) => "[x]",
            (true, false) => "[ ]",
            (false, true) => "(o)",
            (false, false) => "( )",
        },
    }
}

pub(super) fn hint_line(hint: &'static str) -> Line<'static> {
    Line::styled(hint, Style::default().fg(dim()))
}
