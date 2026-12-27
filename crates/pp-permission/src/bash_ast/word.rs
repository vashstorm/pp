//! Word parsing, brace expansion, static tilde resolution, and nested substitution scanning.

use brush_core::parser::word::{
    self, BraceExpressionMember, BraceExpressionOrText, Parameter, ParameterExpr, WordPiece,
    WordPieceWithSource,
};

use super::{Analyzer, ArgToken};

const MAX_BRACE_EXPANSIONS: usize = 32;

impl Analyzer {
    pub(super) fn push_simple_word(
        &mut self,
        raw: &str,
        depth: usize,
        raw_tokens: &mut Vec<ArgToken>,
        raw_strings: &mut Vec<String>,
        raw_glob_flags: &mut Vec<bool>,
        has_brace_expansion: &mut bool,
    ) {
        match expand_brace_word(raw, MAX_BRACE_EXPANSIONS) {
            None => {
                raw_strings.push(raw.to_owned());
                let (tok, has_glob) = self.parse_word_token_with_glob(raw, depth + 1);
                raw_tokens.push(tok);
                raw_glob_flags.push(has_glob);
            }
            Some(Ok(expanded)) => {
                *has_brace_expansion = true;
                self.analysis.unanalyzable = true;
                for item in expanded {
                    raw_strings.push(item.clone());
                    let (tok, has_glob) = self.parse_word_token_with_glob(&item, depth + 1);
                    raw_tokens.push(tok);
                    raw_glob_flags.push(has_glob);
                }
            }
            Some(Err(())) => {
                *has_brace_expansion = true;
                self.analysis.unanalyzable = true;
                self.scan_word_substitutions(raw, depth + 1);
                raw_strings.push(raw.to_owned());
                raw_tokens.push(ArgToken::Dynamic);
                raw_glob_flags.push(false);
            }
        }
    }

    pub(super) fn parse_word_token(&mut self, raw: &str, depth: usize) -> ArgToken {
        self.parse_word_token_with_glob(raw, depth).0
    }

    fn parse_word_token_with_glob(&mut self, raw: &str, depth: usize) -> (ArgToken, bool) {
        let Ok(pieces) = word::parse(raw, &Default::default()) else {
            self.analysis.unanalyzable = true;
            return (ArgToken::Dynamic, false);
        };
        self.scan_pieces_substitutions(&pieces, depth);
        let has_glob = pieces_have_unquoted_glob(&pieces);
        let token = if let Some(lit) = literal_pieces(&pieces) {
            ArgToken::Literal(lit)
        } else {
            ArgToken::Dynamic
        };
        (token, has_glob)
    }

    pub(super) fn scan_word_substitutions(&mut self, raw: &str, depth: usize) {
        match word::parse(raw, &Default::default()) {
            Ok(pieces) => self.scan_pieces_substitutions(&pieces, depth),
            Err(_) => self.analysis.unanalyzable = true,
        }
    }

    pub(super) fn scan_heredoc_substitutions(&mut self, raw: &str, depth: usize) {
        match word::parse_heredoc(raw, &Default::default()) {
            Ok(pieces) => self.scan_pieces_substitutions(&pieces, depth),
            Err(_) => self.analysis.unanalyzable = true,
        }
    }

    fn scan_pieces_substitutions(&mut self, pieces: &[WordPieceWithSource], depth: usize) {
        for piece in pieces {
            match &piece.piece {
                WordPiece::DoubleQuotedSequence(inner)
                | WordPiece::GettextDoubleQuotedSequence(inner) => {
                    self.scan_pieces_substitutions(inner, depth);
                }
                WordPiece::CommandSubstitution(sub)
                | WordPiece::BackquotedCommandSubstitution(sub) => {
                    self.parse_and_visit(sub, depth + 1);
                }
                WordPiece::ArithmeticExpression(expr) => {
                    self.scan_word_substitutions(&expr.value, depth + 1);
                }
                WordPiece::ParameterExpansion(param) => {
                    self.scan_parameter_expr(param, depth + 1);
                }
                WordPiece::Text(_)
                | WordPiece::SingleQuotedText(_)
                | WordPiece::AnsiCQuotedText(_)
                | WordPiece::TildeExpansion(_)
                | WordPiece::EscapeSequence(_) => {}
            }
        }
    }

    fn scan_parameter_target(&mut self, param: &Parameter, depth: usize) {
        if let Parameter::NamedWithIndex { index, .. } = param {
            self.scan_word_substitutions(index, depth);
        }
    }

    fn scan_parameter_expr(&mut self, expr: &ParameterExpr, depth: usize) {
        match expr {
            ParameterExpr::Parameter { parameter, .. }
            | ParameterExpr::ParameterLength { parameter, .. }
            | ParameterExpr::Transform { parameter, .. } => {
                self.scan_parameter_target(parameter, depth);
            }
            ParameterExpr::UseDefaultValues {
                parameter,
                default_value,
                ..
            }
            | ParameterExpr::AssignDefaultValues {
                parameter,
                default_value,
                ..
            } => {
                self.scan_parameter_target(parameter, depth);
                if let Some(value) = default_value {
                    self.scan_word_substitutions(value, depth);
                }
            }
            ParameterExpr::IndicateErrorIfNullOrUnset {
                parameter,
                error_message,
                ..
            } => {
                self.scan_parameter_target(parameter, depth);
                if let Some(value) = error_message {
                    self.scan_word_substitutions(value, depth);
                }
            }
            ParameterExpr::UseAlternativeValue {
                parameter,
                alternative_value,
                ..
            } => {
                self.scan_parameter_target(parameter, depth);
                if let Some(value) = alternative_value {
                    self.scan_word_substitutions(value, depth);
                }
            }
            ParameterExpr::RemoveSmallestSuffixPattern {
                parameter, pattern, ..
            }
            | ParameterExpr::RemoveLargestSuffixPattern {
                parameter, pattern, ..
            }
            | ParameterExpr::RemoveSmallestPrefixPattern {
                parameter, pattern, ..
            }
            | ParameterExpr::RemoveLargestPrefixPattern {
                parameter, pattern, ..
            }
            | ParameterExpr::UppercaseFirstChar {
                parameter, pattern, ..
            }
            | ParameterExpr::UppercasePattern {
                parameter, pattern, ..
            }
            | ParameterExpr::LowercaseFirstChar {
                parameter, pattern, ..
            }
            | ParameterExpr::LowercasePattern {
                parameter, pattern, ..
            } => {
                self.scan_parameter_target(parameter, depth);
                if let Some(pattern) = pattern {
                    self.scan_word_substitutions(pattern, depth);
                }
            }
            ParameterExpr::Substring {
                parameter,
                offset,
                length,
                ..
            } => {
                self.scan_parameter_target(parameter, depth);
                self.scan_word_substitutions(&offset.value, depth);
                if let Some(length) = length {
                    self.scan_word_substitutions(&length.value, depth);
                }
            }
            ParameterExpr::ReplaceSubstring {
                parameter,
                pattern,
                replacement,
                ..
            } => {
                self.scan_parameter_target(parameter, depth);
                self.scan_word_substitutions(pattern, depth);
                if let Some(replacement) = replacement {
                    self.scan_word_substitutions(replacement, depth);
                }
            }
            ParameterExpr::VariableNames { .. } | ParameterExpr::MemberKeys { .. } => {}
        }
    }
}

fn expand_brace_word(raw: &str, max_results: usize) -> Option<Result<Vec<String>, ()>> {
    if !raw.contains('{') {
        return None;
    }
    let parsed = match word::parse_brace_expansions(raw, &Default::default()) {
        Ok(Some(pieces)) => pieces,
        Ok(None) => return None,
        Err(_) => return Some(Err(())),
    };
    if !parsed
        .iter()
        .any(|p| matches!(p, BraceExpressionOrText::Expr(_)))
    {
        return None;
    }
    let mut results = vec![String::new()];
    for piece in parsed {
        let choices = match expand_brace_piece(piece, max_results) {
            Ok(c) => c,
            Err(()) => return Some(Err(())),
        };
        let mut next =
            Vec::with_capacity(results.len().saturating_mul(choices.len()).min(max_results));
        for prefix in &results {
            for suffix in &choices {
                if next.len() >= max_results {
                    return Some(Err(()));
                }
                let mut combined = String::with_capacity(prefix.len() + suffix.len());
                combined.push_str(prefix);
                combined.push_str(suffix);
                next.push(combined);
            }
        }
        results = next;
    }
    Some(Ok(results))
}

fn expand_brace_piece(piece: BraceExpressionOrText, max_results: usize) -> Result<Vec<String>, ()> {
    match piece {
        BraceExpressionOrText::Text(text) => Ok(vec![text]),
        BraceExpressionOrText::Expr(members) => {
            let mut out = Vec::new();
            for member in members {
                match member {
                    BraceExpressionMember::NumberSequence {
                        start,
                        end,
                        increment,
                    } => {
                        let step =
                            i64::try_from(increment.unsigned_abs().max(1)).map_err(|_| ())?;
                        let mut cur = start;
                        loop {
                            if out.len() >= max_results {
                                return Err(());
                            }
                            out.push(cur.to_string());
                            if start <= end {
                                match cur.checked_add(step) {
                                    Some(n) if n <= end => cur = n,
                                    _ => break,
                                }
                            } else {
                                match cur.checked_sub(step) {
                                    Some(n) if n >= end => cur = n,
                                    _ => break,
                                }
                            }
                        }
                    }
                    BraceExpressionMember::CharSequence {
                        start,
                        end,
                        increment,
                    } => {
                        let step =
                            u32::try_from(increment.unsigned_abs().max(1)).map_err(|_| ())?;
                        let mut cur = start as u32;
                        let end_u32 = end as u32;
                        loop {
                            if out.len() >= max_results {
                                return Err(());
                            }
                            let ch = char::from_u32(cur).ok_or(())?;
                            out.push(ch.to_string());
                            if cur <= end_u32 {
                                match cur.checked_add(step) {
                                    Some(n) if n <= end_u32 => cur = n,
                                    _ => break,
                                }
                            } else {
                                match cur.checked_sub(step) {
                                    Some(n) if n >= end_u32 => cur = n,
                                    _ => break,
                                }
                            }
                        }
                    }
                    BraceExpressionMember::Child(children) => {
                        let mut child_results = vec![String::new()];
                        for child in children {
                            let choices = expand_brace_piece(child, max_results)?;
                            let mut next = Vec::new();
                            for prefix in &child_results {
                                for suffix in &choices {
                                    if out.len() + next.len() >= max_results {
                                        return Err(());
                                    }
                                    next.push(format!("{prefix}{suffix}"));
                                }
                            }
                            child_results = next;
                        }
                        for item in child_results {
                            if out.len() >= max_results {
                                return Err(());
                            }
                            out.push(item);
                        }
                    }
                }
            }
            Ok(out)
        }
    }
}

fn pieces_have_unquoted_glob(pieces: &[WordPieceWithSource]) -> bool {
    pieces.iter().any(|p| {
        matches!(
            &p.piece,
            WordPiece::Text(text) if text.contains(['*', '?', '['])
        )
    })
}

fn literal_pieces(pieces: &[WordPieceWithSource]) -> Option<String> {
    let mut output = String::new();
    for piece in pieces {
        match &piece.piece {
            WordPiece::Text(s) | WordPiece::SingleQuotedText(s) => output.push_str(s),
            WordPiece::EscapeSequence(s) => output.push_str(s.strip_prefix('\\').unwrap_or(s)),
            WordPiece::DoubleQuotedSequence(inner) => {
                output.push_str(&literal_pieces(inner)?);
            }
            _ => return None,
        }
    }
    Some(output)
}

pub(super) fn expand_static_tilde_word(
    raw: &str,
    home: Option<&std::path::Path>,
) -> Option<String> {
    let home = home?;
    let pieces = word::parse(raw, &Default::default()).ok()?;
    let (first, rest) = pieces.split_first()?;
    if !matches!(
        first.piece,
        WordPiece::TildeExpansion(brush_core::parser::word::TildeExpr::Home)
    ) {
        return None;
    }
    let tail = literal_pieces(rest)?;
    if tail.is_empty() {
        return Some(home.to_string_lossy().into_owned());
    }
    let rel = tail.strip_prefix('/')?;
    if rel.is_empty() {
        return Some(home.to_string_lossy().into_owned());
    }
    Some(home.join(rel).to_string_lossy().into_owned())
}
