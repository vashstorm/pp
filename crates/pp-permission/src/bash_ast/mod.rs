//! Brush AST based static analysis of Bash commands for precise security auditing and command-level prefix grants.

mod classify;
mod nested;
mod word;
mod wrappers;

use brush_core::parser::{
    Parser,
    ast::{self, CommandPrefixOrSuffixItem as Item},
};
use classify::{
    AUTH_FILES, fallback_critical, is_auth_path, is_fork_bomb, is_remote_fetch_leaf,
    is_shell_interpreter_leaf,
};
use std::{collections::HashSet, io::Cursor};
use word::expand_static_tilde_word;
use wrappers::{StrippedWrappers, strip_transparent_wrappers};

const MAX_NODES: usize = 4096;
const MAX_DEPTH: usize = 64;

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
}
