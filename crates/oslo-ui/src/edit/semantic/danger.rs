//! Destructive command, branch guard, secret command, and unclosed delimiter detection.

use super::{BranchGuard, DangerMatch, PosSpan, UnclosedMatch, segment_words};
use crate::highlight::Role;

const GUARDED_GIT_SUBCMDS: &[&str] = &["push", "commit", "reset", "rebase", "merge", "cherry-pick"];
const PROTECTED_BRANCHES: &[&str] = &["main", "master", "HEAD"];

/// Detect destructive commands and flags across the current buffer.
pub(super) fn detect_danger(
    line: &str,
    spans: &[PosSpan<'_>],
    cmd_indices: &[usize],
) -> Option<DangerMatch> {
    if let Some(m) = detect_pipe_to_shell(spans, cmd_indices) {
        return Some(m);
    }

    for &ci in cmd_indices {
        let words = segment_words(spans, ci);
        let Some(first) = words.first() else {
            continue;
        };
        let cmd = first.text.rsplit('/').next().unwrap_or(first.text);
        let args = &words[1..];

        if let Some(m) = detect_cmd_danger(cmd, first, args) {
            return Some(m);
        }
    }

    let upper = line.to_ascii_uppercase();
    for needle in ["DROP TABLE", "DROP DATABASE", "TRUNCATE TABLE"] {
        if let Some(byte_at) = upper.find(needle) {
            let char_start = line[..byte_at].chars().count();
            return Some(DangerMatch {
                kind: "sql_drop",
                severity: "critical",
                char_start,
                char_len: needle.len(),
                text: needle.to_string(),
            });
        }
    }

    None
}

fn detect_cmd_danger(cmd: &str, first: &PosSpan<'_>, args: &[&PosSpan<'_>]) -> Option<DangerMatch> {
    if cmd == "rm" {
        let mut recursive = false;
        let mut force = false;
        let mut last = first;
        for a in args {
            if a.text == "--recursive" {
                recursive = true;
                last = a;
            } else if a.text == "--force" {
                force = true;
                last = a;
            } else if a.text.starts_with('-') && !a.text.starts_with("--") {
                if a.text.contains('r') || a.text.contains('R') {
                    recursive = true;
                    last = a;
                }
                if a.text.contains('f') {
                    force = true;
                    last = a;
                }
            }
        }
        if recursive && force {
            let len = (last.char_start + last.char_len).saturating_sub(first.char_start);
            return Some(DangerMatch {
                kind: "rm_rf",
                severity: "critical",
                char_start: first.char_start,
                char_len: len,
                text: "rm -rf".to_string(),
            });
        }
    }

    if cmd == "dd"
        && let Some(of) = args.iter().find(|a| a.text.starts_with("of="))
    {
        let sev = if of.text.starts_with("of=/dev/") {
            "critical"
        } else {
            "warn"
        };
        let len = (of.char_start + of.char_len).saturating_sub(first.char_start);
        return Some(DangerMatch {
            kind: "dd",
            severity: sev,
            char_start: first.char_start,
            char_len: len,
            text: "dd of=".to_string(),
        });
    }

    if cmd == "mkfs"
        || cmd.starts_with("mkfs.")
        || matches!(cmd, "wipefs" | "fdisk" | "parted" | "shred")
    {
        return Some(DangerMatch {
            kind: "mkfs",
            severity: "critical",
            char_start: first.char_start,
            char_len: first.char_len,
            text: cmd.to_string(),
        });
    }

    if cmd == "chmod"
        && let Some(m) = args
            .iter()
            .find(|a| a.text == "777" || a.text == "0777" || a.text == "a+rwx")
    {
        let len = (m.char_start + m.char_len).saturating_sub(first.char_start);
        return Some(DangerMatch {
            kind: "chmod_777",
            severity: "warn",
            char_start: first.char_start,
            char_len: len,
            text: "chmod 777".to_string(),
        });
    }

    if cmd == "git"
        && let Some(sub) = args.first()
    {
        if sub.text == "push"
            && let Some(flag) = args
                .iter()
                .find(|a| matches!(a.text, "-f" | "--force" | "--force-with-lease"))
        {
            let len = (flag.char_start + flag.char_len).saturating_sub(first.char_start);
            return Some(DangerMatch {
                kind: "force_push",
                severity: "warn",
                char_start: first.char_start,
                char_len: len,
                text: "git push --force".to_string(),
            });
        }
        if sub.text == "reset"
            && let Some(flag) = args.iter().find(|a| a.text == "--hard")
        {
            let len = (flag.char_start + flag.char_len).saturating_sub(first.char_start);
            return Some(DangerMatch {
                kind: "git_reset_hard",
                severity: "warn",
                char_start: first.char_start,
                char_len: len,
                text: "git reset --hard".to_string(),
            });
        }
        if sub.text == "clean"
            && let Some(flag) = args
                .iter()
                .find(|a| a.text.starts_with('-') && a.text.contains('f'))
        {
            let len = (flag.char_start + flag.char_len).saturating_sub(first.char_start);
            return Some(DangerMatch {
                kind: "git_clean",
                severity: "warn",
                char_start: first.char_start,
                char_len: len,
                text: "git clean -f".to_string(),
            });
        }
    }

    if (cmd == "kubectl" && args.first().is_some_and(|a| a.text == "delete"))
        || (cmd == "helm" && args.first().is_some_and(|a| a.text == "uninstall"))
    {
        let sub = args[0];
        let len = (sub.char_start + sub.char_len).saturating_sub(first.char_start);
        return Some(DangerMatch {
            kind: "kube_delete",
            severity: "critical",
            char_start: first.char_start,
            char_len: len,
            text: format!("{cmd} {}", sub.text),
        });
    }

    if cmd == "docker"
        && args.len() >= 2
        && matches!(args[0].text, "system" | "volume")
        && args[1].text == "prune"
    {
        let len = (args[1].char_start + args[1].char_len).saturating_sub(first.char_start);
        return Some(DangerMatch {
            kind: "docker_prune",
            severity: "warn",
            char_start: first.char_start,
            char_len: len,
            text: format!("docker {} prune", args[0].text),
        });
    }

    if (cmd == "nix-collect-garbage"
        && args
            .iter()
            .any(|a| a.text == "-d" || a.text == "--delete-old"))
        || (cmd == "nix" && args.len() >= 2 && args[0].text == "store" && args[1].text == "gc")
    {
        let last = args.last().copied().unwrap_or(first);
        let len = (last.char_start + last.char_len).saturating_sub(first.char_start);
        return Some(DangerMatch {
            kind: "nix_gc",
            severity: "warn",
            char_start: first.char_start,
            char_len: len,
            text: "nix gc".to_string(),
        });
    }

    None
}

fn detect_pipe_to_shell(spans: &[PosSpan<'_>], cmd_indices: &[usize]) -> Option<DangerMatch> {
    let mut prev_fetch: Option<usize> = None;
    for &ci in cmd_indices {
        let cmd = spans[ci].text.rsplit('/').next().unwrap_or(spans[ci].text);
        if matches!(cmd, "curl" | "wget") {
            prev_fetch = Some(ci);
            continue;
        }
        if let Some(fetch_ci) = prev_fetch
            && matches!(cmd, "sh" | "bash" | "zsh" | "oslo")
        {
            let has_pipe = spans[fetch_ci..ci]
                .iter()
                .any(|s| s.role == Role::Operator && s.text == "|");
            if has_pipe {
                let target = &spans[ci];
                return Some(DangerMatch {
                    kind: "pipe_sh",
                    severity: "critical",
                    char_start: target.char_start,
                    char_len: target.char_len,
                    text: format!("pipe | {cmd}"),
                });
            }
        }
    }
    None
}

/// Detect mutating git commands while standing on a protected or detached branch.
pub(super) fn detect_branch_guard(
    spans: &[PosSpan<'_>],
    cmd_indices: &[usize],
    git_branch: Option<&str>,
) -> Option<BranchGuard> {
    let branch = git_branch?;
    if !PROTECTED_BRANCHES.contains(&branch) {
        return None;
    }
    for &ci in cmd_indices {
        let words = segment_words(spans, ci);
        let Some(first) = words.first() else {
            continue;
        };
        if first.text != "git" {
            continue;
        }
        let Some(sub) = words.get(1) else {
            continue;
        };
        if GUARDED_GIT_SUBCMDS.contains(&sub.text) {
            return Some(BranchGuard {
                branch: branch.to_string(),
                cmd: format!("git {}", sub.text),
            });
        }
    }
    None
}

/// Find the outermost unclosed quote or innermost unclosed bracket in `line`.
pub(super) fn find_unclosed(line: &str) -> Option<UnclosedMatch> {
    let chars: Vec<char> = line.chars().collect();
    let mut stack: Vec<(usize, char)> = Vec::new();
    let mut i = 0usize;
    let mut in_single = false;
    let mut single_pos = 0usize;
    let mut in_double = false;
    let mut double_pos = 0usize;

    while i < chars.len() {
        let c = chars[i];
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if c == '\\' {
                i += 2;
                continue;
            }
            if c == '"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match c {
            '\\' => {
                i += 2;
                continue;
            }
            '#' if i == 0 || chars[i - 1].is_whitespace() => break,
            '\'' => {
                in_single = true;
                single_pos = i;
            }
            '"' => {
                in_double = true;
                double_pos = i;
            }
            '(' | '{' | '[' => stack.push((i, c)),
            ')' if stack.last().is_some_and(|(_, k)| *k == '(') => {
                stack.pop();
            }
            '}' if stack.last().is_some_and(|(_, k)| *k == '{') => {
                stack.pop();
            }
            ']' if stack.last().is_some_and(|(_, k)| *k == '[') => {
                stack.pop();
            }
            _ => {}
        }
        i += 1;
    }

    if in_single {
        return Some(UnclosedMatch {
            char_start: single_pos,
            kind: "'",
        });
    }
    if in_double {
        return Some(UnclosedMatch {
            char_start: double_pos,
            kind: "\"",
        });
    }
    stack.last().map(|&(char_start, ch)| UnclosedMatch {
        char_start,
        kind: match ch {
            '(' => "(",
            '{' => "{",
            _ => "[",
        },
    })
}

/// True for commands that handle secrets interactively.
pub(super) fn is_secret_command(line: &str) -> bool {
    let mut parts = line.split_whitespace();
    matches!(
        (parts.next(), parts.next()),
        (Some("oslo"), Some("secret"))
            | (
                Some("pass" | "bw" | "op"),
                Some("insert" | "add" | "edit" | "generate")
            )
    )
}
