//! Brush AST based static analysis of Bash commands for precise security auditing and command-level prefix grants.

mod classify;
mod wrappers;

use brush_core::parser::{
    Parser,
    ast::{self, CommandPrefixOrSuffixItem as Item},
    word::{
        self, BraceExpressionMember, BraceExpressionOrText, Parameter, ParameterExpr, WordPiece,
        WordPieceWithSource,
    },
};
use classify::{
    AUTH_FILES, fallback_critical, is_auth_path, is_fork_bomb, is_remote_fetch_leaf,
    is_shell_interpreter_leaf,
};
use std::{collections::HashSet, io::Cursor};
use wrappers::{
    StrippedWrappers, XargsTarget, strip_privilege_prefix, strip_transparent_wrappers,
    xargs_command_target,
};

const MAX_NODES: usize = 4096;
const MAX_DEPTH: usize = 64;
const MAX_BRACE_EXPANSIONS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArgToken {
    Literal(String),
    Dynamic,
}

impl ArgToken {
    pub(super) fn as_literal(&self) -> Option<&str> {
        match self {
            Self::Literal(value) => Some(value.as_str()),
            Self::Dynamic => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LeafCommand {
    /// Normalized word sequence after stripping environment assignments and transparent wrappers; the first word is already basename'd.
    pub(crate) tokens: Vec<ArgToken>,
    /// Raw word text kept so checks like `rm -r ~` can inspect `~` or absolute paths.
    pub(super) raw_args: Vec<String>,
    /// Whether a write file redirect targets something other than `/dev/null`.
    pub(crate) has_write_redirect: bool,
    /// The command name is defined as a shell function in the current script and is not trusted as a builtin/read-only tool.
    pub(crate) is_function_call: bool,
    /// Contains dynamic execution that cannot be stripped statically (e.g. `bash -c "$VAR"`, `eval` or dynamic wrapper arguments).
    pub(crate) dynamic_exec: bool,
    /// Prefix/preceding environment variable assignments or `env KEY=VAL` overrides are present.
    pub(crate) has_env_override: bool,
    /// Unquoted brace expansion split or expanded arguments on this command.
    pub(crate) has_brace_expansion: bool,
}

impl LeafCommand {
    pub(crate) fn program(&self) -> Option<&str> {
        self.tokens.first().and_then(ArgToken::as_literal)
    }

    pub(crate) fn has_path_executable(&self) -> bool {
        self.raw_args
            .first()
            .is_some_and(|raw| raw.contains('/') || raw.starts_with('~'))
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ProgramAnalysis {
    pub(crate) leaves: Vec<LeafCommand>,
    pub(crate) has_write_redirection: bool,
    pub(crate) write_redirect_targets: Vec<String>,
    pub(crate) read_redirect_targets: Vec<String>,
    pub(crate) critical_reason: Option<&'static str>,
    pub(crate) unanalyzable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BashReadTargets {
    pub(crate) session_reads: Vec<std::path::PathBuf>,
    pub(crate) outside_reads: Vec<std::path::PathBuf>,
    pub(crate) immutable_denied: Option<String>,
}

const READ_TARGET_PROGRAMS: &[&str] = &[
    "ls",
    "ll",
    "la",
    "dir",
    "tree",
    "cat",
    "head",
    "tail",
    "stat",
    "file",
    "wc",
    "du",
    "nl",
    "tac",
    "rev",
    "sort",
    "uniq",
    "cut",
    "tr",
    "diff",
    "cmp",
    "comm",
    "jq",
    "yq",
    "rg",
    "grep",
    "egrep",
    "fgrep",
    "ag",
    "ack",
    "find",
    "sed",
    "awk",
    "realpath",
    "readlink",
    "md5",
    "md5sum",
    "shasum",
    "sha256sum",
    "strings",
];

impl ProgramAnalysis {
    /// Extracts suggested precise rules (`Exact` mode), deduplicated, when the command contains several unauthorized commands;
    /// returns `None` when any unauthorized leaf cannot yield a safe rule (one-off approval only).
    pub(crate) fn suggested_rules<'a>(
        leaves: impl IntoIterator<Item = &'a LeafCommand>,
    ) -> Option<Vec<crate::rules::BashRule>> {
        let mut rules = Vec::new();
        for leaf in leaves {
            let pattern = leaf.suggested_exact_pattern()?;
            let rule =
                crate::rules::BashRule::exact(pattern, pp_config::config::PermissionPolicy::Allow);
            if !rules.contains(&rule) {
                rules.push(rule);
            }
        }
        (!rules.is_empty()).then_some(rules)
    }

    pub(crate) fn protected_write_targets(&self, cwd: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut targets = Vec::new();
        let mut push_unique = |path: std::path::PathBuf| {
            if !targets.contains(&path) {
                targets.push(path);
            }
        };
        for leaf in &self.leaves {
            for target in leaf.protected_write_targets(cwd) {
                push_unique(target);
            }
        }
        for target in &self.write_redirect_targets {
            if let Some(prot) = classify::match_protected_path(target, cwd) {
                push_unique(prot);
            }
        }
        targets
    }

    pub(crate) fn needs_network(&self) -> bool {
        self.leaves.iter().any(LeafCommand::needs_network)
    }

    pub(crate) fn classify_read_targets(
        &self,
        cwd: &std::path::Path,
        sandbox: &pp_sandbox::Policy,
    ) -> BashReadTargets {
        let mut out = BashReadTargets::default();
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from);
        let mut inspect_raw = |raw: &str| {
            let path = std::path::Path::new(raw);
            let candidate = if path.is_absolute() {
                path.to_path_buf()
            } else {
                cwd.join(path)
            };
            match sandbox.classify_read(&candidate) {
                pp_sandbox::ReadAccessCheck::Allowed => {}
                pp_sandbox::ReadAccessCheck::ImmutableDenied(msg) => {
                    if out.immutable_denied.is_none() {
                        out.immutable_denied = Some(msg);
                    }
                }
                pp_sandbox::ReadAccessCheck::NeedsSessionApproval(target) => {
                    out.session_reads.push(target);
                }
                pp_sandbox::ReadAccessCheck::NeedsOutsideApproval(target) => {
                    out.outside_reads.push(target);
                }
            }
        };

        for leaf in &self.leaves {
            if leaf.is_function_call
                || leaf.dynamic_exec
                || !leaf
                    .program()
                    .is_some_and(|program| READ_TARGET_PROGRAMS.contains(&program))
            {
                continue;
            }
            let mut after_double_dash = false;
            for (idx, token) in leaf.tokens.iter().enumerate().skip(1) {
                let candidate = match token.as_literal() {
                    Some(lit) => {
                        if !after_double_dash && lit == "--" {
                            after_double_dash = true;
                            continue;
                        }
                        if !after_double_dash && lit.starts_with('-') {
                            if let Some((_, val)) = lit.split_once('=')
                                && !val.is_empty()
                            {
                                val.to_owned()
                            } else {
                                continue;
                            }
                        } else {
                            lit.to_owned()
                        }
                    }
                    None => {
                        let Some(raw) = leaf.raw_args.get(idx) else {
                            continue;
                        };
                        let Some(expanded) = expand_static_tilde_word(raw, home.as_deref()) else {
                            continue;
                        };
                        expanded
                    }
                };
                inspect_raw(&candidate);
            }
        }
        for target in &self.read_redirect_targets {
            inspect_raw(target);
        }
        out.session_reads.sort_unstable();
        out.session_reads.dedup();
        out.outside_reads.sort_unstable();
        out.outside_reads.dedup();
        out
    }
}

pub(crate) fn analyze_bash_arguments(arguments: &str) -> Option<ProgramAnalysis> {
    let value: serde_json::Value = serde_json::from_str(arguments).ok()?;
    let command = value.get("command")?.as_str()?;
    Some(analyze_command(command))
}

pub(crate) fn analyze_command(command: &str) -> ProgramAnalysis {
    let mut analyzer = Analyzer {
        analysis: ProgramAnalysis::default(),
        functions: HashSet::new(),
        nodes: 0,
        env_tainted: false,
    };
    if is_fork_bomb(command) {
        analyzer.analysis.critical_reason = Some("fork bomb pattern");
    }
    analyzer.parse_and_visit(command, 0);
    analyzer.analysis
}

struct Analyzer {
    analysis: ProgramAnalysis,
    functions: HashSet<String>,
    nodes: usize,
    env_tainted: bool,
}

impl Analyzer {
    fn tick(&mut self, depth: usize) -> bool {
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {
            self.analysis.unanalyzable = true;
            false
        } else {
            true
        }
    }

    fn set_critical(&mut self, reason: &'static str) {
        if self.analysis.critical_reason.is_none() {
            self.analysis.critical_reason = Some(reason);
        }
    }

    fn parse_and_visit(&mut self, source: &str, depth: usize) {
        if !self.tick(depth) {
            return;
        }
        let mut reader = Cursor::new(source.as_bytes());
        let Ok(program) = Parser::new(&mut reader, &Default::default()).parse_program() else {
            self.analysis.unanalyzable = true;
            if let Some(reason) = fallback_critical(source) {
                self.set_critical(reason);
            }
            return;
        };
        for list in &program.complete_commands {
            self.visit_list(list, depth + 1);
        }
    }

    fn visit_list(&mut self, list: &ast::CompoundList, depth: usize) {
        if !self.tick(depth) {
            return;
        }
        for item in &list.0 {
            for (_, pipeline) in &item.0 {
                self.visit_pipeline(pipeline, depth + 1);
            }
        }
    }

    fn visit_pipeline(&mut self, pipeline: &ast::Pipeline, depth: usize) {
        if !self.tick(depth) {
            return;
        }
        let mut saw_remote_fetch = false;
        for command in &pipeline.seq {
            let start_leaves = self.analysis.leaves.len();
            self.visit_command(command, depth + 1);
            let new_leaves = &self.analysis.leaves[start_leaves..];
            let has_shell = new_leaves.iter().any(is_shell_interpreter_leaf);
            let has_fetch = new_leaves.iter().any(is_remote_fetch_leaf);
            if saw_remote_fetch && has_shell {
                self.set_critical("remote script piped into a shell");
            }
            if has_fetch {
                saw_remote_fetch = true;
            }
        }
    }

    fn visit_command(&mut self, command: &ast::Command, depth: usize) {
        if !self.tick(depth) {
            return;
        }
        match command {
            ast::Command::Simple(simple) => self.visit_simple(simple, depth + 1),
            ast::Command::Compound(compound, redirects) => {
                if let Some(redirects) = redirects {
                    self.visit_redirects(&redirects.0, depth + 1);
                }
                self.visit_compound(compound, depth + 1);
            }
            ast::Command::Function(func) => {
                self.functions.insert(func.fname.value.clone());
                if let Some(redirects) = &func.body.1 {
                    self.visit_redirects(&redirects.0, depth + 1);
                }
                self.visit_compound(&func.body.0, depth + 1);
            }
            ast::Command::ExtendedTest(test, redirects) => {
                if let Some(redirects) = redirects {
                    self.visit_redirects(&redirects.0, depth + 1);
                }
                self.visit_extended_test(&test.expr, depth + 1);
            }
        }
    }

    fn visit_compound(&mut self, compound: &ast::CompoundCommand, depth: usize) {
        if !self.tick(depth) {
            return;
        }
        match compound {
            ast::CompoundCommand::BraceGroup(group) => self.visit_list(&group.list, depth + 1),
            ast::CompoundCommand::Subshell(subshell) => self.visit_list(&subshell.list, depth + 1),
            ast::CompoundCommand::IfClause(clause) => {
                self.visit_list(&clause.condition, depth + 1);
                self.visit_list(&clause.then, depth + 1);
                for els in clause.elses.iter().flatten() {
                    if let Some(cond) = &els.condition {
                        self.visit_list(cond, depth + 1);
                    }
                    self.visit_list(&els.body, depth + 1);
                }
            }
            ast::CompoundCommand::WhileClause(clause)
            | ast::CompoundCommand::UntilClause(clause) => {
                self.visit_list(&clause.0, depth + 1);
                self.visit_list(&clause.1.list, depth + 1);
            }
            ast::CompoundCommand::ForClause(clause) => {
                if let Some(values) = &clause.values {
                    for word in values {
                        self.scan_word_substitutions(&word.value, depth + 1);
                    }
                }
                self.visit_list(&clause.body.list, depth + 1);
            }
            ast::CompoundCommand::ArithmeticForClause(clause) => {
                for expr in [&clause.initializer, &clause.condition, &clause.updater]
                    .into_iter()
                    .flatten()
                {
                    self.scan_word_substitutions(&expr.value, depth + 1);
                }
                self.visit_list(&clause.body.list, depth + 1);
            }
            ast::CompoundCommand::CaseClause(clause) => {
                self.scan_word_substitutions(&clause.value.value, depth + 1);
                for case in &clause.cases {
                    for pattern in &case.patterns {
                        self.scan_word_substitutions(&pattern.value, depth + 1);
                    }
                    if let Some(body) = &case.cmd {
                        self.visit_list(body, depth + 1);
                    }
                }
            }
            ast::CompoundCommand::Coprocess(clause) => {
                self.visit_command(&clause.body, depth + 1);
            }
            ast::CompoundCommand::Arithmetic(arith) => {
                self.scan_word_substitutions(&arith.expr.value, depth + 1);
            }
        }
    }

    fn visit_extended_test(&mut self, expr: &ast::ExtendedTestExpr, depth: usize) {
        if !self.tick(depth) {
            return;
        }
        match expr {
            ast::ExtendedTestExpr::And(a, b) | ast::ExtendedTestExpr::Or(a, b) => {
                self.visit_extended_test(a, depth + 1);
                self.visit_extended_test(b, depth + 1);
            }
            ast::ExtendedTestExpr::Not(a) | ast::ExtendedTestExpr::Parenthesized(a) => {
                self.visit_extended_test(a, depth + 1);
            }
            ast::ExtendedTestExpr::UnaryTest(_, word) => {
                self.scan_word_substitutions(&word.value, depth + 1);
            }
            ast::ExtendedTestExpr::BinaryTest(_, left, right) => {
                self.scan_word_substitutions(&left.value, depth + 1);
                self.scan_word_substitutions(&right.value, depth + 1);
            }
        }
    }

    fn visit_simple(&mut self, simple: &ast::SimpleCommand, depth: usize) {
        if !self.tick(depth) {
            return;
        }
        let mut raw_tokens = Vec::new();
        let mut raw_strings = Vec::new();
        let mut raw_glob_flags = Vec::new();
        let mut redirects = Vec::new();
        let mut saw_prefix_assignment = false;
        let mut has_brace_expansion = false;

        if let Some(prefix) = &simple.prefix {
            for item in &prefix.0 {
                match item {
                    Item::AssignmentWord(assign, _) => {
                        saw_prefix_assignment = true;
                        self.visit_assignment(assign, depth + 1);
                    }
                    Item::IoRedirect(redir) => redirects.push(redir),
                    Item::Word(word) => self.push_simple_word(
                        &word.value,
                        depth,
                        &mut raw_tokens,
                        &mut raw_strings,
                        &mut raw_glob_flags,
                        &mut has_brace_expansion,
                    ),
                    Item::ProcessSubstitution(_, sub) => {
                        self.visit_list(&sub.list, depth + 1);
                        raw_strings.push(sub.to_string());
                        raw_tokens.push(ArgToken::Dynamic);
                        raw_glob_flags.push(false);
                    }
                }
            }
        }
        if let Some(word) = &simple.word_or_name {
            self.push_simple_word(
                &word.value,
                depth,
                &mut raw_tokens,
                &mut raw_strings,
                &mut raw_glob_flags,
                &mut has_brace_expansion,
            );
        }
        if let Some(suffix) = &simple.suffix {
            for item in &suffix.0 {
                match item {
                    Item::IoRedirect(redir) => redirects.push(redir),
                    Item::AssignmentWord(assign, word) => {
                        self.visit_assignment(assign, depth + 1);
                        self.push_simple_word(
                            &word.value,
                            depth,
                            &mut raw_tokens,
                            &mut raw_strings,
                            &mut raw_glob_flags,
                            &mut has_brace_expansion,
                        );
                    }
                    Item::Word(word) => self.push_simple_word(
                        &word.value,
                        depth,
                        &mut raw_tokens,
                        &mut raw_strings,
                        &mut raw_glob_flags,
                        &mut has_brace_expansion,
                    ),
                    Item::ProcessSubstitution(_, sub) => {
                        self.visit_list(&sub.list, depth + 1);
                        raw_strings.push(sub.to_string());
                        raw_tokens.push(ArgToken::Dynamic);
                        raw_glob_flags.push(false);
                    }
                }
            }
        }

        let has_write_redirect = self.visit_redirects_refs(&redirects, depth + 1);

        if raw_tokens.is_empty() {
            if saw_prefix_assignment {
                self.env_tainted = true;
            }
            // Pure environment assignment + write redirect (e.g. `FOO=1 > /etc/passwd`) must still produce a leaf to block read-only bypass.
            if has_write_redirect {
                self.analysis.leaves.push(LeafCommand {
                    tokens: Vec::new(),
                    raw_args: Vec::new(),
                    has_write_redirect: true,
                    is_function_call: false,
                    dynamic_exec: false,
                    has_env_override: saw_prefix_assignment || self.env_tainted,
                    has_brace_expansion,
                });
            }
            return;
        }

        let StrippedWrappers {
            mut tokens,
            raw_args,
            stripped_count,
            mut dynamic_exec,
            env_override,
        } = strip_transparent_wrappers(&raw_tokens, &raw_strings);
        if dynamic_exec {
            self.analysis.unanalyzable = true;
        }
        let has_env_override = saw_prefix_assignment || self.env_tainted || env_override;

        let is_function_call = tokens
            .first()
            .and_then(ArgToken::as_literal)
            .is_some_and(|name| self.functions.contains(name));

        let cmd_has_glob = raw_glob_flags.get(stripped_count).copied().unwrap_or(false);
        if cmd_has_glob {
            if let Some(first) = tokens.first_mut() {
                *first = ArgToken::Dynamic;
            }
            dynamic_exec = true;
            self.analysis.unanalyzable = true;
        } else if let Some(ArgToken::Literal(first)) = tokens.first_mut() {
            let base = first.rsplit('/').next().unwrap_or(first).to_owned();
            *first = base;
        } else {
            self.analysis.unanalyzable = true;
        }

        let leaf = LeafCommand {
            tokens,
            raw_args,
            has_write_redirect,
            is_function_call,
            dynamic_exec,
            has_env_override,
            has_brace_expansion,
        };

        if let Some(reason) = classify::leaf_critical_reason(&leaf) {
            self.set_critical(reason);
        }

        // Extract nested execution such as `find -exec` / `xargs` / `bash -c`
        self.visit_nested_exec(&leaf, depth + 1);

        self.analysis.leaves.push(leaf);
    }

    fn visit_assignment(&mut self, assign: &ast::Assignment, depth: usize) {
        if let ast::AssignmentName::ArrayElementName(_, index) = &assign.name {
            self.scan_word_substitutions(index, depth + 1);
        }
        match &assign.value {
            ast::AssignmentValue::Scalar(word) => {
                self.scan_word_substitutions(&word.value, depth + 1);
            }
            ast::AssignmentValue::Array(items) => {
                for (key, word) in items {
                    if let Some(key) = key {
                        self.scan_word_substitutions(&key.value, depth + 1);
                    }
                    self.scan_word_substitutions(&word.value, depth + 1);
                }
            }
        }
    }

    fn visit_redirects(&mut self, redirects: &[ast::IoRedirect], depth: usize) -> bool {
        let refs: Vec<&ast::IoRedirect> = redirects.iter().collect();
        self.visit_redirects_refs(&refs, depth)
    }

    fn visit_redirects_refs(&mut self, redirects: &[&ast::IoRedirect], depth: usize) -> bool {
        let mut writes = false;
        for redir in redirects {
            match redir {
                ast::IoRedirect::File(_, kind, target) => {
                    let is_write = matches!(
                        kind,
                        ast::IoFileRedirectKind::Write
                            | ast::IoFileRedirectKind::Append
                            | ast::IoFileRedirectKind::Clobber
                            | ast::IoFileRedirectKind::ReadAndWrite
                    );
                    let is_read = matches!(
                        kind,
                        ast::IoFileRedirectKind::Read | ast::IoFileRedirectKind::ReadAndWrite
                    );
                    match target {
                        ast::IoFileRedirectTarget::Filename(word)
                        | ast::IoFileRedirectTarget::Duplicate(word) => {
                            let tok = self.parse_word_token(&word.value, depth + 1);
                            if is_read {
                                if let ArgToken::Literal(path) = &tok {
                                    self.analysis.read_redirect_targets.push(path.clone());
                                } else if let Some(expanded) = expand_static_tilde_word(
                                    &word.value,
                                    std::env::var_os("HOME")
                                        .filter(|v| !v.is_empty())
                                        .as_deref()
                                        .map(std::path::Path::new),
                                ) {
                                    self.analysis.read_redirect_targets.push(expanded);
                                }
                            }
                            if is_write {
                                let is_dev_null =
                                    matches!(&tok, ArgToken::Literal(p) if p == "/dev/null");
                                if !is_dev_null {
                                    writes = true;
                                    self.analysis.has_write_redirection = true;
                                    if let ArgToken::Literal(path) = &tok {
                                        self.analysis.write_redirect_targets.push(path.clone());
                                    }
                                }
                                if let ArgToken::Literal(path) = &tok {
                                    if is_auth_path(path) {
                                        self.set_critical("write to system authentication files");
                                    }
                                } else if AUTH_FILES.iter().any(|auth| word.value.contains(auth)) {
                                    self.set_critical("write to system authentication files");
                                }
                            }
                        }
                        ast::IoFileRedirectTarget::ProcessSubstitution(_, sub) => {
                            self.visit_list(&sub.list, depth + 1);
                            if is_write {
                                writes = true;
                                self.analysis.has_write_redirection = true;
                            }
                        }
                        ast::IoFileRedirectTarget::Fd(_) => {}
                    }
                }
                ast::IoRedirect::OutputAndError(word, _) => {
                    let tok = self.parse_word_token(&word.value, depth + 1);
                    let is_dev_null = matches!(&tok, ArgToken::Literal(p) if p == "/dev/null");
                    if !is_dev_null {
                        writes = true;
                        self.analysis.has_write_redirection = true;
                        if let ArgToken::Literal(path) = &tok {
                            self.analysis.write_redirect_targets.push(path.clone());
                        }
                    }
                    if matches!(&tok, ArgToken::Literal(path) if is_auth_path(path)) {
                        self.set_critical("write to system authentication files");
                    }
                }
                ast::IoRedirect::HereString(_, word) => {
                    self.scan_word_substitutions(&word.value, depth + 1);
                }
                ast::IoRedirect::HereDocument(_, doc) => {
                    if doc.requires_expansion {
                        self.scan_heredoc_substitutions(&doc.doc.value, depth + 1);
                    }
                }
            }
        }
        writes
    }

    fn push_simple_word(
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

    fn parse_word_token(&mut self, raw: &str, depth: usize) -> ArgToken {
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

    fn scan_word_substitutions(&mut self, raw: &str, depth: usize) {
        match word::parse(raw, &Default::default()) {
            Ok(pieces) => self.scan_pieces_substitutions(&pieces, depth),
            Err(_) => self.analysis.unanalyzable = true,
        }
    }

    fn scan_heredoc_substitutions(&mut self, raw: &str, depth: usize) {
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

    fn visit_nested_exec(&mut self, leaf: &LeafCommand, depth: usize) {
        if !self.tick(depth) {
            return;
        }
        let (effective_tokens, effective_raws) =
            strip_privilege_prefix(&leaf.tokens, &leaf.raw_args);
        let Some(ArgToken::Literal(raw_program)) = effective_tokens.first() else {
            return;
        };
        let program = raw_program.rsplit('/').next().unwrap_or(raw_program);
        let args = &effective_tokens[1..];
        let raw_args_tail = effective_raws.get(1..).unwrap_or(&[]);

        if matches!(program, "bash" | "sh" | "zsh" | "dash" | "ksh") {
            let mut idx = 0;
            let mut saw_command_flag = false;
            let mut inline_script: Option<&str> = None;
            while idx < args.len() {
                match &args[idx] {
                    ArgToken::Literal(flag) => {
                        if flag == "--" || flag == "-" {
                            idx += 1;
                            break;
                        }
                        if let Some(script) = flag.strip_prefix("--command=") {
                            inline_script = Some(script);
                            saw_command_flag = true;
                            break;
                        }
                        if flag == "--command" {
                            saw_command_flag = true;
                            idx += 1;
                            continue;
                        }
                        if matches!(flag.as_str(), "--rcfile" | "--init-file") {
                            idx += 2;
                            continue;
                        }
                        if flag.starts_with("--") {
                            idx += 1;
                            continue;
                        }
                        if let Some(short) = flag.strip_prefix('-').filter(|s| !s.is_empty()) {
                            let mut extra_args = 0usize;
                            let mut chars = short.chars();
                            while let Some(ch) = chars.next() {
                                match ch {
                                    'c' => saw_command_flag = true,
                                    'o' if program == "zsh" => {
                                        // In zsh, `-oOPT` embeds the option name in the rest of the token;
                                        // only a trailing `-o` consumes the next argument.
                                        if chars.as_str().is_empty() {
                                            extra_args += 1;
                                        }
                                        break;
                                    }
                                    'o' | 'O' => extra_args += 1,
                                    'R' if program == "ksh" => extra_args += 1,
                                    _ => {}
                                }
                            }
                            idx += 1 + extra_args;
                            continue;
                        }
                        if let Some(short) = flag.strip_prefix('+').filter(|s| !s.is_empty()) {
                            let mut extra_args = 0usize;
                            let mut chars = short.chars();
                            while let Some(ch) = chars.next() {
                                match ch {
                                    'o' if program == "zsh" => {
                                        if chars.as_str().is_empty() {
                                            extra_args += 1;
                                        }
                                        break;
                                    }
                                    'o' | 'O' => extra_args += 1,
                                    _ => {}
                                }
                            }
                            idx += 1 + extra_args;
                            continue;
                        }
                        break;
                    }
                    ArgToken::Dynamic => {
                        self.analysis.unanalyzable = true;
                        break;
                    }
                }
            }
            if let Some(script) = inline_script {
                self.parse_and_visit(script, depth + 1);
            } else if saw_command_flag {
                match args.get(idx) {
                    Some(ArgToken::Literal(script)) => {
                        self.parse_and_visit(script, depth + 1);
                    }
                    _ => {
                        self.analysis.unanalyzable = true;
                    }
                }
            }
        } else if matches!(program, "su" | "runuser") {
            let mut idx = 0;
            while idx < args.len() {
                match &args[idx] {
                    ArgToken::Literal(flag)
                        if flag == "-c" || flag == "--command" || flag == "--session-command" =>
                    {
                        match args.get(idx + 1) {
                            Some(ArgToken::Literal(script)) => {
                                self.parse_and_visit(script, depth + 1);
                            }
                            _ => {
                                self.analysis.unanalyzable = true;
                            }
                        }
                        break;
                    }
                    ArgToken::Literal(flag)
                        if flag.starts_with("--command=")
                            || flag.starts_with("--session-command=") =>
                    {
                        if let Some((_, script)) = flag.split_once('=') {
                            self.parse_and_visit(script, depth + 1);
                        }
                        break;
                    }
                    ArgToken::Literal(s) if s == "--" => break,
                    ArgToken::Literal(s) if matches!(s.as_str(), "-u" | "-g" | "-G" | "-s") => {
                        idx += 2;
                    }
                    _ => idx += 1,
                }
            }
        } else if matches!(program, "eval" | "source" | ".") {
            if program == "eval" && !args.is_empty() {
                if let Some(parts) = args
                    .iter()
                    .map(ArgToken::as_literal)
                    .collect::<Option<Vec<_>>>()
                {
                    let joined = parts.join(" ");
                    self.parse_and_visit(&joined, depth + 1);
                } else {
                    self.analysis.unanalyzable = true;
                }
            } else {
                self.analysis.unanalyzable = true;
            }
        } else if program == "find" {
            let mut idx = 0;
            while idx < args.len() {
                if matches!(&args[idx], ArgToken::Literal(s) if matches!(s.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir"))
                {
                    let start = idx + 1;
                    let len = args[start..]
                        .iter()
                        .take_while(
                            |tok| !matches!(tok, ArgToken::Literal(s) if s == ";" || s == "+"),
                        )
                        .count();
                    let inner_tokens = &args[start..start + len];
                    let inner_raws = raw_args_tail.get(start..start + len).unwrap_or(&[]);
                    self.push_nested_leaf(inner_tokens, inner_raws, depth + 1);
                    idx = start + len;
                }
                idx += 1;
            }
        } else if program == "xargs" {
            match xargs_command_target(args) {
                XargsTarget::None => {}
                XargsTarget::Dynamic => {
                    self.analysis.unanalyzable = true;
                }
                XargsTarget::Command(start) => {
                    let inner_tokens = &args[start..];
                    let inner_raws = raw_args_tail.get(start..).unwrap_or(&[]);
                    self.push_nested_leaf(inner_tokens, inner_raws, depth + 1);
                }
            }
        }
    }

    fn push_nested_leaf(&mut self, inner_tokens: &[ArgToken], inner_raws: &[String], depth: usize) {
        if inner_tokens.is_empty() {
            self.analysis.unanalyzable = true;
            return;
        }
        let StrippedWrappers {
            mut tokens,
            raw_args,
            dynamic_exec,
            env_override,
            ..
        } = strip_transparent_wrappers(inner_tokens, inner_raws);
        if dynamic_exec {
            self.analysis.unanalyzable = true;
        }
        let is_function_call = tokens
            .first()
            .and_then(ArgToken::as_literal)
            .is_some_and(|name| self.functions.contains(name));
        if let Some(ArgToken::Literal(first)) = tokens.first_mut() {
            *first = first.rsplit('/').next().unwrap_or(first).to_owned();
        } else {
            self.analysis.unanalyzable = true;
        }
        let sub_leaf = LeafCommand {
            tokens,
            raw_args,
            has_write_redirect: false,
            is_function_call,
            dynamic_exec,
            has_env_override: env_override || self.env_tainted,
            has_brace_expansion: false,
        };
        if let Some(reason) = classify::leaf_critical_reason(&sub_leaf) {
            self.set_critical(reason);
        }
        self.visit_nested_exec(&sub_leaf, depth);
        self.analysis.leaves.push(sub_leaf);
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

fn expand_static_tilde_word(raw: &str, home: Option<&std::path::Path>) -> Option<String> {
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
