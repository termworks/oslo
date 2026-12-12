//! Semantic command-line and environment analysis for OSC 44401 visual feedback.

mod checks;
mod danger;

use crate::command_index;
use crate::highlight::{self, Context, Role, Span, TokenType};
use std::path::Path;

pub(crate) const ELEVATED_WRAPPERS: &[&str] = &["sudo", "doas", "su", "pkexec", "run0"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandStatus {
    Unknown {
        suggestion: Option<String>,
    },
    Valid {
        kind: &'static str,
        expand: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WordCheck {
    Command {
        char_start: usize,
        char_len: usize,
        word: String,
        status: CommandStatus,
    },
    MissingPath {
        char_start: usize,
        char_len: usize,
        path: String,
    },
    Clobber {
        char_start: usize,
        char_len: usize,
        path: String,
    },
    GlobNoMatch {
        char_start: usize,
        char_len: usize,
        pattern: String,
    },
    Coordinate {
        char_start: usize,
        char_len: usize,
        text: String,
    },
    UnsetVar {
        char_start: usize,
        char_len: usize,
        name: String,
    },
    Operator {
        char_start: usize,
        char_len: usize,
        op: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairMatch {
    pub open_char: usize,
    pub close_char: usize,
    pub kind: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElevatedMatch {
    pub char_start: usize,
    pub char_len: usize,
    pub word: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DangerMatch {
    pub kind: &'static str,
    pub severity: &'static str,
    pub char_start: usize,
    pub char_len: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnclosedMatch {
    pub char_start: usize,
    pub kind: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchGuard {
    pub branch: String,
    pub cmd: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineAnalysis {
    pub elevated: Option<ElevatedMatch>,
    pub danger: Option<DangerMatch>,
    pub unclosed: Option<UnclosedMatch>,
    pub secret: bool,
    pub branch_guard: Option<BranchGuard>,
    pub pair_match: Option<PairMatch>,
    pub word_check: Option<WordCheck>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvContext {
    pub root: bool,
    pub ssh: bool,
    pub ssh_host: String,
    pub prod: bool,
    pub nix: bool,
    pub label: String,
}

pub struct AnalyzeHooks<'a> {
    pub ctx: &'a Context<'a>,
    pub git_branch: Option<&'a str>,
    pub home: Option<&'a str>,
    pub check_word: bool,
    pub alias_value: &'a dyn Fn(&str) -> Option<String>,
    pub is_macro: &'a dyn Fn(&str) -> bool,
    pub suggest_extra: &'a dyn Fn(&str) -> Option<String>,
    pub path_exists: &'a dyn Fn(&str) -> bool,
    pub path_nonempty_file: &'a dyn Fn(&str) -> bool,
    pub var_is_set: &'a dyn Fn(&str) -> bool,
}

#[derive(Debug, Clone)]
pub(crate) struct PosSpan<'a> {
    pub text: &'a str,
    pub role: Role,
    pub token: TokenType,
    pub char_start: usize,
    pub char_len: usize,
}

/// Analyze a shell line at `cursor` (character offset) for live and word-boundary cues.
pub fn analyze(line: &str, cursor: usize, hooks: &AnalyzeHooks<'_>) -> LineAnalysis {
    let mut out = LineAnalysis::default();
    if line.is_empty() {
        return out;
    }

    out.secret = line.starts_with(' ') || danger::is_secret_command(line);
    out.unclosed = danger::find_unclosed(line);

    let spans = highlight::lex(line);
    let classified = highlight::classify(&spans, hooks.ctx);
    let pos_spans = build_pos_spans(&spans, &classified);
    let cmd_indices = checks::command_word_indices(&pos_spans);

    for &idx in &cmd_indices {
        let sp = &pos_spans[idx];
        if ELEVATED_WRAPPERS.contains(&sp.text) {
            out.elevated = Some(ElevatedMatch {
                char_start: sp.char_start,
                char_len: sp.char_len,
                word: sp.text.to_string(),
            });
            break;
        }
    }

    out.danger = danger::detect_danger(line, &pos_spans, &cmd_indices);
    out.branch_guard = danger::detect_branch_guard(&pos_spans, &cmd_indices, hooks.git_branch);
    out.pair_match = checks::find_pair_match(line, cursor);

    if hooks.check_word {
        out.word_check = checks::check_word_before_cursor(&pos_spans, &cmd_indices, cursor, hooks);
    }

    out
}

/// Quick check whether an accepted command line is elevated or dangerous.
pub fn classify_accepted(line: &str) -> (bool, bool) {
    if line.trim().is_empty() {
        return (false, false);
    }
    let spans = highlight::lex(line);
    let no = |_: &str| false;
    let ctx = Context {
        path: "",
        is_builtin: &no,
        is_function: &no,
        check_paths: false,
    };
    let classified = highlight::classify(&spans, &ctx);
    let pos_spans = build_pos_spans(&spans, &classified);
    let cmd_indices = checks::command_word_indices(&pos_spans);
    let elevated = cmd_indices
        .iter()
        .any(|&i| ELEVATED_WRAPPERS.contains(&pos_spans[i].text));
    let has_danger = danger::detect_danger(line, &pos_spans, &cmd_indices).is_some();
    (elevated, has_danger)
}

/// Collect ambient environment context indicators from UID and environment variables.
pub fn detect_env_context<'a>(
    is_root: bool,
    get_var: impl Fn(&str) -> Option<&'a str>,
) -> EnvContext {
    let ssh = get_var("SSH_CONNECTION").is_some_and(|v| !v.is_empty())
        || get_var("SSH_TTY").is_some_and(|v| !v.is_empty());
    let ssh_host = if ssh {
        short_hostname(&get_var)
    } else {
        String::new()
    };
    let nix = get_var("IN_NIX_SHELL").is_some_and(|v| !v.is_empty());
    let prod = [
        "KUBECONFIG",
        "AWS_PROFILE",
        "ENV",
        "APP_ENV",
        "ENVIRONMENT",
        "DEPLOY_ENV",
    ]
    .iter()
    .any(|key| get_var(key).is_some_and(looks_like_prod));

    let mut labels = Vec::new();
    if is_root {
        labels.push("ROOT".to_string());
    }
    if prod {
        labels.push("PROD".to_string());
    }
    if ssh {
        if ssh_host.is_empty() {
            labels.push("SSH".to_string());
        } else {
            labels.push(format!("SSH:{ssh_host}"));
        }
    }
    EnvContext {
        root: is_root,
        ssh,
        ssh_host,
        prod,
        nix,
        label: labels.join(" "),
    }
}

/// Find the closest runnable command in `$PATH` or `extras`.
pub fn closest_command(word: &str, path: &str, extras: &[String]) -> Option<String> {
    let wlen = word.chars().count();
    if !(2..=24).contains(&wlen) || word.contains('/') {
        return None;
    }
    let max_dist = if wlen <= 3 { 1 } else { 2 };
    let mut best: Option<(usize, String)> = None;

    if let Some(cand) = command_index::nearest(path, word)
        && let Some(d) = damerau_bounded(word, &cand, max_dist)
    {
        best = Some((d, cand));
    }

    for cand in extras {
        if cand == word || cand.is_empty() {
            continue;
        }
        if let Some(d) = damerau_bounded(word, cand, max_dist) {
            let take = match &best {
                None => true,
                Some((bd, bn)) => d < *bd || (d == *bd && cand.len() < bn.len()),
            };
            if take {
                best = Some((d, cand.clone()));
            }
        }
    }
    best.map(|(_, name)| name)
}

/// Expand a leading `~/` against `home`.
pub fn expand_tilde(raw: &str, home: Option<&str>) -> String {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(h) = home
    {
        return format!("{}/{rest}", h.trim_end_matches('/'));
    }
    if raw == "~"
        && let Some(h) = home
    {
        return h.to_string();
    }
    raw.to_string()
}

/// True when `raw` names an existing non-empty regular file.
pub fn is_existing_nonempty_file(raw: &str, home: Option<&str>) -> bool {
    let expanded = expand_tilde(raw, home);
    std::fs::metadata(&expanded).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// True when `raw` exists on disk.
pub fn path_exists_on_disk(raw: &str, home: Option<&str>) -> bool {
    let expanded = expand_tilde(raw, home);
    Path::new(&expanded).exists()
}

pub(crate) fn segment_words<'a>(spans: &'a [PosSpan<'a>], cmd_idx: usize) -> Vec<&'a PosSpan<'a>> {
    let mut out = Vec::new();
    for sp in &spans[cmd_idx..] {
        if matches!(sp.role, Role::Operator | Role::End | Role::Comment) {
            break;
        }
        if sp.role != Role::Plain {
            out.push(sp);
        }
    }
    out
}

pub(crate) fn truncate_str(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn build_pos_spans<'a>(spans: &'a [Span], classified: &[(String, TokenType)]) -> Vec<PosSpan<'a>> {
    let mut out = Vec::with_capacity(spans.len());
    let mut pos = 0usize;
    for (sp, (_, tok)) in spans.iter().zip(classified.iter()) {
        let len = sp.text.chars().count();
        out.push(PosSpan {
            text: sp.text.as_str(),
            role: sp.role,
            token: *tok,
            char_start: pos,
            char_len: len,
        });
        pos += len;
    }
    out
}

fn looks_like_prod(val: &str) -> bool {
    let lower = val.to_ascii_lowercase();
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| matches!(tok, "prod" | "production" | "prd" | "live"))
}

fn short_hostname<'a>(get_var: &impl Fn(&str) -> Option<&'a str>) -> String {
    if let Some(h) = get_var("HOSTNAME").filter(|v| !v.is_empty()) {
        return truncate_str(h.split('.').next().unwrap_or(h), 16);
    }
    if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return truncate_str(trimmed.split('.').next().unwrap_or(trimmed), 16);
        }
    }
    String::new()
}

fn damerau_bounded(a: &str, b: &str, max_dist: usize) -> Option<usize> {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let m = ac.len();
    let n = bc.len();
    if m.abs_diff(n) > max_dist {
        return None;
    }
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in dp.iter_mut().enumerate().take(m + 1) {
        row[0] = i;
    }
    for (j, cell) in dp[0].iter_mut().enumerate().take(n + 1) {
        *cell = j;
    }
    for i in 1..=m {
        let mut row_min = usize::MAX;
        for j in 1..=n {
            let cost = usize::from(ac[i - 1] != bc[j - 1]);
            let mut val = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && ac[i - 1] == bc[j - 2] && ac[i - 2] == bc[j - 1] {
                val = val.min(dp[i - 2][j - 2] + 1);
            }
            dp[i][j] = val;
            row_min = row_min.min(val);
        }
        if row_min > max_dist {
            return None;
        }
    }
    (dp[m][n] <= max_dist).then_some(dp[m][n])
}

#[cfg(test)]
mod tests;
