//! Word-boundary semantic checks: command validity, clobber targets, and missing paths.

use super::{
    AnalyzeHooks, CommandStatus, ELEVATED_WRAPPERS, PairMatch, PosSpan, WordCheck, truncate_str,
};
use crate::command_index;
use crate::highlight::{self, Context, Role, TokenType};

const EXEC_WRAPPERS: &[&str] = &[
    "sudo", "doas", "su", "pkexec", "run0", "env", "command", "builtin", "exec", "nohup", "nice",
    "time", "watch",
];
const EXISTING_PATH_CMDS: &[&str] = &[
    "cat", "bat", "less", "more", "head", "tail", "cd", "source", ".", "stat", "file", "wc", "rm",
    "rmdir", "chmod", "chown", "ls", "eza", "exa", "open", "xdg-open",
];

/// Collect indices of command words, including wrapped commands after `sudo`/`env`/etc.
pub(super) fn command_word_indices(spans: &[PosSpan<'_>]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < spans.len() {
        if spans[i].role == Role::CommandWord {
            out.push(i);
            let mut cur = i;
            while EXEC_WRAPPERS.contains(&spans[cur].text) {
                let Some(next) = next_wrapped_command(spans, cur) else {
                    break;
                };
                out.push(next);
                cur = next;
            }
            i = cur + 1;
        } else {
            i += 1;
        }
    }
    out
}

/// Inspect the word ending just before the space at `cursor`.
pub(super) fn check_word_before_cursor(
    spans: &[PosSpan<'_>],
    cmd_indices: &[usize],
    cursor: usize,
    hooks: &AnalyzeHooks<'_>,
) -> Option<WordCheck> {
    let word_end = cursor.checked_sub(1)?;
    let idx = spans
        .iter()
        .position(|sp| sp.char_start + sp.char_len == word_end && sp.role != Role::Plain)?;
    let sp = &spans[idx];
    if sp.text.is_empty() || sp.role == Role::Comment {
        return None;
    }

    if sp.role == Role::Operator
        || sp.role == Role::Redirection
        || (sp.role == Role::End && sp.text == "&")
    {
        return Some(WordCheck::Operator {
            char_start: sp.char_start,
            char_len: sp.char_len,
            op: truncate_str(sp.text, 8),
        });
    }
    if sp.role == Role::End {
        return None;
    }

    if let Some(check) = check_unset_var(spans, idx, hooks) {
        return Some(check);
    }

    if cmd_indices.contains(&idx) {
        return check_command_word(sp, hooks);
    }

    if is_clobber_target(spans, idx) {
        let target = strip_quotes(sp.text);
        if !target.is_empty()
            && !target.starts_with("/dev/")
            && !target.contains('$')
            && (hooks.path_nonempty_file)(target)
        {
            return Some(WordCheck::Clobber {
                char_start: sp.char_start,
                char_len: sp.char_len,
                path: target.to_string(),
            });
        }
        return None;
    }

    if sp.role == Role::Coordinate {
        return Some(WordCheck::Coordinate {
            char_start: sp.char_start,
            char_len: sp.char_len,
            text: truncate_str(sp.text, 32),
        });
    }

    if hooks.ctx.check_paths && sp.role == Role::Word && looks_like_glob(sp.text) {
        if !oslo_base::glob::walk::nullglob() && !crate::completion::glob_matches_anything(sp.text)
        {
            return Some(WordCheck::GlobNoMatch {
                char_start: sp.char_start,
                char_len: sp.char_len,
                pattern: truncate_str(sp.text, 48),
            });
        }
        return None;
    }

    check_missing_path_arg(spans, cmd_indices, idx, hooks)
}

/// Locate a balanced delimiter pair adjacent to `cursor` (just closed or autopaired).
pub(super) fn find_pair_match(line: &str, cursor: usize) -> Option<PairMatch> {
    let chars: Vec<char> = line.chars().collect();
    if cursor == 0 || cursor > chars.len() {
        return None;
    }
    let prev = chars[cursor - 1];
    // Newly autopaired: opener left of cursor, closer right of cursor.
    if let Some(&next) = chars.get(cursor)
        && let Some(kind) = pair_kind(prev, next)
    {
        return Some(PairMatch {
            open_char: cursor - 1,
            close_char: cursor,
            kind,
        });
    }
    // Just closed or stepped over a closing delimiter at `cursor - 1`.
    let close_idx = cursor - 1;
    let close_ch = chars[close_idx];
    if close_idx > 0 && chars[close_idx - 1] == '\\' {
        return None;
    }
    match close_ch {
        ')' | ']' | '}' => {
            let (open_ch, kind) = match close_ch {
                ')' => ('(', "paren"),
                ']' => ('[', "bracket"),
                _ => ('{', "brace"),
            };
            let mut depth = 0usize;
            let mut i = close_idx;
            while i > 0 {
                i -= 1;
                if i > 0 && chars[i - 1] == '\\' {
                    continue;
                }
                if chars[i] == close_ch {
                    depth += 1;
                } else if chars[i] == open_ch {
                    if depth == 0 {
                        return Some(PairMatch {
                            open_char: i,
                            close_char: close_idx,
                            kind,
                        });
                    }
                    depth -= 1;
                }
            }
            None
        }
        '"' | '\'' | '`' => {
            let kind = match close_ch {
                '"' => "dquote",
                '\'' => "squote",
                _ => "backtick",
            };
            let mut open_idx = None;
            let mut count = 0usize;
            for (idx, &ch) in chars[..=close_idx].iter().enumerate() {
                let escaped = close_ch != '\'' && idx > 0 && chars[idx - 1] == '\\';
                if ch == close_ch && !escaped {
                    count += 1;
                    if count % 2 == 1 {
                        open_idx = Some(idx);
                    }
                }
            }
            if count >= 2 && count.is_multiple_of(2) {
                open_idx.map(|open_char| PairMatch {
                    open_char,
                    close_char: close_idx,
                    kind,
                })
            } else {
                None
            }
        }
        _ => None,
    }
}

fn pair_kind(open: char, close: char) -> Option<&'static str> {
    match (open, close) {
        ('(', ')') => Some("paren"),
        ('[', ']') => Some("bracket"),
        ('{', '}') => Some("brace"),
        ('"', '"') => Some("dquote"),
        ('\'', '\'') => Some("squote"),
        ('`', '`') => Some("backtick"),
        _ => None,
    }
}

fn looks_like_glob(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('-')
        && !word.contains("://")
        && !word.contains('$')
        && !word.contains('=')
        && (word.contains('*') || word.contains('?') || word.contains('['))
}

fn next_wrapped_command(spans: &[PosSpan<'_>], wrapper_idx: usize) -> Option<usize> {
    let wrapper = spans[wrapper_idx].text;
    let mut i = wrapper_idx + 1;
    let mut skip_next = false;
    while i < spans.len() {
        let sp = &spans[i];
        match sp.role {
            Role::Plain => i += 1,
            Role::Operator | Role::End | Role::Comment | Role::Redirection => return None,
            Role::Assignment => {
                i += 1;
                while i < spans.len() && spans[i].role != Role::Plain {
                    if matches!(spans[i].role, Role::Operator | Role::End | Role::Comment) {
                        return None;
                    }
                    i += 1;
                }
            }
            Role::Word | Role::CommandWord | Role::Keyword => {
                if skip_next {
                    skip_next = false;
                    i += 1;
                    continue;
                }
                if sp.text == "--" {
                    i += 1;
                    continue;
                }
                if sp.text.starts_with('-') {
                    if wrapper_flag_takes_value(wrapper, sp.text) {
                        skip_next = true;
                    }
                    i += 1;
                    continue;
                }
                if sp.text.contains('=') && matches!(wrapper, "env" | "sudo") {
                    i += 1;
                    continue;
                }
                return Some(i);
            }
            _ => return None,
        }
    }
    None
}

fn wrapper_flag_takes_value(wrapper: &str, flag: &str) -> bool {
    match wrapper {
        "sudo" | "doas" | "run0" => matches!(flag, "-u" | "-g" | "-C" | "-h" | "-p" | "-r" | "-t"),
        "env" => matches!(flag, "-u" | "-C" | "-S"),
        "nice" => flag == "-n",
        "watch" => matches!(flag, "-n" | "--interval"),
        _ => false,
    }
}

fn check_command_word(sp: &PosSpan<'_>, hooks: &AnalyzeHooks<'_>) -> Option<WordCheck> {
    let word = sp.text;
    if ELEVATED_WRAPPERS.contains(&word) || word.contains('=') || word.starts_with('$') {
        return None;
    }

    let resolved = if sp.role == Role::CommandWord {
        sp.token
    } else {
        classify_wrapped_command(word, hooks.ctx)
    };

    match resolved {
        TokenType::Error => {
            let suggestion = (hooks.suggest_extra)(word)
                .or_else(|| command_index::nearest(hooks.ctx.path, word));
            Some(WordCheck::Command {
                char_start: sp.char_start,
                char_len: sp.char_len,
                word: word.to_string(),
                status: CommandStatus::Unknown { suggestion },
            })
        }
        TokenType::Builtin => Some(WordCheck::Command {
            char_start: sp.char_start,
            char_len: sp.char_len,
            word: word.to_string(),
            status: CommandStatus::Valid {
                kind: "builtin",
                expand: None,
            },
        }),
        TokenType::Function => {
            let expand = (hooks.alias_value)(word).map(|v| truncate_str(&v, 48));
            let kind = if (hooks.is_macro)(word) {
                "macro"
            } else if expand.is_some() {
                "alias"
            } else {
                "function"
            };
            Some(WordCheck::Command {
                char_start: sp.char_start,
                char_len: sp.char_len,
                word: word.to_string(),
                status: CommandStatus::Valid { kind, expand },
            })
        }
        TokenType::Command => Some(WordCheck::Command {
            char_start: sp.char_start,
            char_len: sp.char_len,
            word: word.to_string(),
            status: CommandStatus::Valid {
                kind: "command",
                expand: None,
            },
        }),
        _ => None,
    }
}

fn classify_wrapped_command(word: &str, ctx: &Context<'_>) -> TokenType {
    let mini = highlight::lex(word);
    let cls = highlight::classify(&mini, ctx);
    cls.first().map(|(_, t)| *t).unwrap_or(TokenType::Error)
}

fn is_clobber_target(spans: &[PosSpan<'_>], idx: usize) -> bool {
    let mut i = idx;
    while i > 0 {
        i -= 1;
        if spans[i].role == Role::Plain {
            continue;
        }
        if spans[i].role == Role::Redirection {
            let r = spans[i].text;
            return r == ">" || r == "1>";
        }
        return false;
    }
    false
}

fn check_missing_path_arg(
    spans: &[PosSpan<'_>],
    cmd_indices: &[usize],
    idx: usize,
    hooks: &AnalyzeHooks<'_>,
) -> Option<WordCheck> {
    let sp = &spans[idx];
    if !matches!(sp.role, Role::Word | Role::SingleQuote | Role::DoubleQuote) {
        return None;
    }
    let raw = strip_quotes(sp.text);
    if raw.is_empty()
        || raw.starts_with('-')
        || raw.contains('*')
        || raw.contains('?')
        || raw.contains('[')
        || raw.contains('$')
        || raw.contains('=')
        || raw.contains("://")
        || raw.contains(':')
    {
        return None;
    }

    let &cmd_idx = cmd_indices.iter().rev().find(|&&ci| ci < idx)?;
    if spans[cmd_idx..idx]
        .iter()
        .any(|s| matches!(s.role, Role::Operator | Role::End | Role::Redirection))
    {
        return None;
    }
    let cmd = spans[cmd_idx].text.rsplit('/').next().unwrap_or("");
    if !EXISTING_PATH_CMDS.contains(&cmd) {
        return None;
    }
    if cmd == "rm"
        && spans[cmd_idx + 1..idx].iter().any(|s| {
            s.text == "--force"
                || (s.text.starts_with('-') && !s.text.starts_with("--") && s.text.contains('f'))
        })
    {
        return None;
    }
    if cmd == "cd" && raw.starts_with('-') {
        return None;
    }
    if matches!(cmd, "chmod" | "chown") {
        let non_flags = spans[cmd_idx + 1..idx]
            .iter()
            .filter(|s| s.role == Role::Word && !s.text.starts_with('-'))
            .count();
        if non_flags == 0 {
            return None;
        }
    }

    let looks_like_path = raw.starts_with("./")
        || raw.starts_with("../")
        || raw.starts_with('/')
        || raw.starts_with("~/")
        || raw.contains('/')
        || matches!(cmd, "cat" | "bat" | "cd" | "source" | "." | "rm" | "rmdir");
    if !looks_like_path {
        return None;
    }

    if !(hooks.path_exists)(raw) {
        return Some(WordCheck::MissingPath {
            char_start: sp.char_start,
            char_len: sp.char_len,
            path: truncate_str(raw, 48),
        });
    }
    None
}

fn check_unset_var(
    spans: &[PosSpan<'_>],
    idx: usize,
    hooks: &AnalyzeHooks<'_>,
) -> Option<WordCheck> {
    let sp = &spans[idx];
    let var_sp = if sp.role == Role::Variable {
        sp
    } else if sp.role == Role::DoubleQuote
        && sp.text == "\""
        && idx > 0
        && spans[idx - 1].role == Role::Variable
    {
        &spans[idx - 1]
    } else {
        return None;
    };
    let name = simple_var_name(var_sp.text)?;
    if !(hooks.var_is_set)(name) {
        return Some(WordCheck::UnsetVar {
            char_start: var_sp.char_start,
            char_len: var_sp.char_len,
            name: truncate_str(name, 48),
        });
    }
    None
}

fn simple_var_name(raw: &str) -> Option<&str> {
    let inner = if let Some(rest) = raw.strip_prefix("${") {
        rest.strip_suffix('}')?
    } else {
        raw.strip_prefix('$')?
    };
    if inner.is_empty() || inner == "_" {
        return None;
    }
    let mut chars = inner.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some(inner)
}

fn strip_quotes(s: &str) -> &str {
    if s.len() >= 2
        && ((s.starts_with('\'') && s.ends_with('\'')) || (s.starts_with('"') && s.ends_with('"')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}
