//! Word-boundary semantic checks: command validity, clobber targets, and missing paths.

use super::{AnalyzeHooks, CommandStatus, ELEVATED_WRAPPERS, PosSpan, WordCheck, truncate_str};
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
    if sp.text.is_empty() || matches!(sp.role, Role::Operator | Role::End | Role::Comment) {
        return None;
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

    check_missing_path_arg(spans, cmd_indices, idx, hooks)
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

fn strip_quotes(s: &str) -> &str {
    if s.len() >= 2
        && ((s.starts_with('\'') && s.ends_with('\'')) || (s.starts_with('"') && s.ends_with('"')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}
