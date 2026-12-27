//! Nested command extraction for inline shell scripts, `eval`, `find -exec`, and `xargs`.

use super::{
    Analyzer, ArgToken, LeafCommand, classify,
    wrappers::{
        StrippedWrappers, XargsTarget, strip_privilege_prefix, strip_transparent_wrappers,
        xargs_command_target,
    },
};

impl Analyzer {
    pub(super) fn visit_nested_exec(&mut self, leaf: &LeafCommand, depth: usize) {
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
