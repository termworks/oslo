//! Semantic line-editor events emitted via OSC 44401 for external visualizers (e.g. hexe + pixy).

use super::keymap::{Action, action};
use super::layout::Placed;
use super::semantic::EnvContext;
use super::session::{Assist, Key, Session};
use std::io::Write;

#[path = "events_semantic.rs"]
mod semantic_emit;
use semantic_emit::{SemanticEmitted, encode_simple, truncate};
pub use semantic_emit::{encode_env_context, encode_osc};

const MAX_TEXT: usize = 256;

/// Whether this shell should emit OSC 44401 semantic edit events.
pub fn enabled() -> bool {
    if crate::term::capability::no_osc44xxx() {
        return false;
    }
    if let Ok(val) = std::env::var("OSLO_SPARK") {
        return !matches!(val.as_str(), "" | "0" | "false" | "off" | "no");
    }
    std::env::var_os("HEXE_EVENTS").is_some_and(|v| !v.is_empty())
        || std::env::var("TERM_EXT_OSC")
            .ok()
            .is_some_and(|spec| term_ext_osc_has(&spec, "44401"))
}

pub(crate) fn term_ext_osc_has(spec: &str, code: &str) -> bool {
    spec.split(',').any(|entry| {
        entry
            .trim()
            .split_once(':')
            .is_some_and(|(k, v)| k.trim() == code && !v.trim().is_empty())
    })
}

/// Hint about what triggered the edit before comparing buffer snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Key(Key),
    Paste,
    Complete,
    GlobExpand,
}

/// Classified semantic editor event prior to screen-relative delta resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    Type {
        ch: String,
    },
    Space {
        word_len: usize,
    },
    Move {
        from_row: usize,
        from_col: usize,
        dir: i8,
    },
    Jump {
        from_row: usize,
        from_col: usize,
    },
    Complete {
        start_cursor: usize,
        text: String,
    },
    EditSpan {
        action: &'static str,
        start_cursor: usize,
        text: String,
    },
    Backspace {
        ch: String,
    },
    Delete {
        ch: String,
    },
    Cut {
        from_row: usize,
        from_col: usize,
        text: String,
    },
    Yank {
        start_cursor: usize,
        text: String,
        source: &'static str,
    },
    History {
        dir: i8,
        prefix: usize,
        old_text: String,
        new_text: String,
    },
    Transpose {
        a: String,
        b: String,
    },
    Clear,
    Accept {
        line_len: usize,
    },
    Interrupt,
    CommandEnd {
        status: i32,
        duration_ms: u64,
        elevated: bool,
        danger: bool,
    },
}

/// Snapshot of buffer and cursor screen position before one edit step.
#[derive(Debug, Clone, Default)]
pub struct Before {
    pub text: String,
    pub cursor: usize,
    pub row: usize,
    pub col: usize,
}

/// Tracks before/after line-editor state and emits OSC 44401 payloads after redraw.
pub struct Tracker {
    active: bool,
    before: Before,
    pending: Option<Pending>,
    semantic: SemanticEmitted,
    last_vi_op: Option<char>,
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    pub fn new() -> Self {
        Self {
            active: enabled(),
            before: Before::default(),
            pending: None,
            semantic: SemanticEmitted::default(),
            last_vi_op: None,
        }
    }

    pub fn clear_semantic(&mut self) {
        self.semantic = SemanticEmitted::default();
        self.last_vi_op = None;
    }

    pub fn sync_vi_op(&mut self, session: &Session, out: &mut impl Write) {
        if !self.active {
            return;
        }
        let op = session.vi.as_ref().and_then(|v| v.pending_operator());
        if self.last_vi_op != op {
            self.last_vi_op = op;
            semantic_emit::emit_vi_op(out, op);
        }
    }

    pub fn note_drawn(&mut self, session: &Session, placed: &Placed) {
        if !self.active {
            return;
        }
        self.before = Before {
            text: session.buffer.text(),
            cursor: session.buffer.cursor(),
            row: placed.cursor_row,
            col: placed.cursor_col,
        };
    }

    pub fn record(&mut self, trigger: Trigger, session: &mut Session) {
        if !self.active {
            session.event_hint = None;
            return;
        }
        let after_text = session.buffer.text();
        let after_cursor = session.buffer.cursor();
        if let Some(hint) = session.event_hint.take() {
            let b_chars: Vec<char> = self.before.text.chars().collect();
            let a_chars: Vec<char> = after_text.chars().collect();
            let (start, inserted) = diff_insert(&b_chars, &a_chars, after_cursor);
            let text = if inserted.is_empty() {
                truncate(&after_text)
            } else {
                truncate(&inserted)
            };
            self.pending = Some(Pending::EditSpan {
                action: hint,
                start_cursor: start,
                text,
            });
            return;
        }
        self.pending = classify(trigger, &self.before, &after_text, after_cursor);
    }

    pub fn record_signal(&mut self, pending: Pending) {
        if self.active {
            self.pending = Some(pending);
        }
    }

    pub fn emit_now(out: &mut impl Write, pending: &Pending) {
        if !enabled() {
            return;
        }
        if let Some(seq) = encode_simple(pending) {
            let _ = out.write_all(seq.as_bytes());
            let _ = out.flush();
        }
    }

    pub fn emit_command_end(status: i32, duration_ms: u64) {
        Self::emit_command_end_ex(status, duration_ms, false, false);
    }

    pub fn emit_command_end_ex(status: i32, duration_ms: u64, elevated: bool, danger: bool) {
        if !enabled() {
            return;
        }
        let mut out = std::io::stdout().lock();
        Self::emit_now(
            &mut out,
            &Pending::CommandEnd {
                status,
                duration_ms,
                elevated,
                danger,
            },
        );
    }

    pub fn emit_env_context(ctx: &EnvContext) {
        semantic_emit::emit_env_context(ctx);
    }

    pub fn emit_direnv(state: &str, dir: &str) {
        semantic_emit::emit_direnv(state, dir);
    }

    pub fn emit_jobs(running: usize, stopped: usize) {
        semantic_emit::emit_jobs(running, stopped);
    }

    pub fn emit_raw(topic: &str, body_json: &str) {
        semantic_emit::emit_raw(topic, body_json);
    }

    pub fn emit_vi_mode(out: &mut impl Write, mode: &str) {
        semantic_emit::emit_vi_mode(out, mode);
    }

    pub fn emit_lang_mode(lang: &str) {
        semantic_emit::emit_lang_mode(lang);
    }

    pub fn emit_edit_action(out: &mut impl Write, action: &str) {
        semantic_emit::emit_edit_action(out, action);
    }

    pub fn emit_focus_wake(out: &mut impl Write, prompt: &str, right: &str, at_row: usize) {
        if !enabled() {
            return;
        }
        let left_w =
            crate::dropdown::width::display_width(prompt.rsplit('\n').next().unwrap_or(prompt));
        let right_w = crate::dropdown::width::display_width(right);
        let dy = -(at_row as i32);
        let seq = format!(
            "\x1b]44401;event;edit;{{\"action\":\"focus_wake\",\"left_w\":{left_w},\"right_w\":{right_w},\"from_dy\":{dy}}}\x1b\\"
        );
        let _ = out.write_all(seq.as_bytes());
        let _ = out.flush();
    }

    pub fn emit_cd(dir: &str, git: bool) {
        semantic_emit::emit_cd(dir, git);
    }

    pub fn emit_sync(kind: &str) {
        semantic_emit::emit_sync(kind);
    }

    pub fn emit_veto(kind: &str) {
        semantic_emit::emit_veto(kind);
    }

    pub fn emit_chain_stopped(from: &str) {
        semantic_emit::emit_chain_stopped(from);
    }

    pub fn emit_hist_expand(ok: bool) {
        semantic_emit::emit_hist_expand(ok);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn flush(
        &mut self,
        prompt: &str,
        session: &Session,
        placed: &Placed,
        cols: usize,
        lead: usize,
        assist: &mut dyn Assist,
        out: &mut impl Write,
    ) {
        if !self.active {
            return;
        }
        let text = session.buffer.text();
        let cursor = session.buffer.cursor();
        let mut is_space = false;
        if let Some(pending) = self.pending.take() {
            is_space = matches!(pending, Pending::Space { .. });
            let seq = encode_osc(prompt, &text, placed, cols, lead, &pending);
            let _ = out.write_all(seq.as_bytes());
        }
        if let Some(analysis) = assist.semantic_snapshot(&text, cursor, is_space) {
            let sem_seq = self
                .semantic
                .diff_and_encode(prompt, &text, placed, cols, lead, &analysis);
            if !sem_seq.is_empty() {
                let _ = out.write_all(sem_seq.as_bytes());
            }
        }
        let _ = out.flush();
        self.note_drawn(session, placed);
    }
}

/// Classify a before/after buffer transition into a semantic edit event.
pub fn classify(
    trigger: Trigger,
    before: &Before,
    after_text: &str,
    after_cursor: usize,
) -> Option<Pending> {
    if before.text == after_text && before.cursor == after_cursor {
        return None;
    }

    let b_chars: Vec<char> = before.text.chars().collect();
    let a_chars: Vec<char> = after_text.chars().collect();

    match trigger {
        Trigger::Paste => {
            let inserted = inserted_span(&b_chars, &a_chars, before.cursor, after_cursor);
            if inserted.is_empty() {
                return None;
            }
            let start = after_cursor.saturating_sub(inserted.chars().count());
            return Some(Pending::Yank {
                start_cursor: start,
                text: truncate(&inserted),
                source: "paste",
            });
        }
        Trigger::Complete => {
            let (start, inserted) = diff_insert(&b_chars, &a_chars, after_cursor);
            if inserted.is_empty() {
                return None;
            }
            return Some(Pending::Complete {
                start_cursor: start,
                text: truncate(&inserted),
            });
        }
        Trigger::GlobExpand => {
            let (start, inserted) = diff_insert(&b_chars, &a_chars, after_cursor);
            if inserted.is_empty() {
                return None;
            }
            return Some(Pending::EditSpan {
                action: "glob_expand",
                start_cursor: start,
                text: truncate(&inserted),
            });
        }
        Trigger::Key(key) => {
            let act = action(key);
            match act {
                Action::HistoryPrev => {
                    return Some(Pending::History {
                        dir: -1,
                        prefix: common_prefix_chars(&b_chars, &a_chars),
                        old_text: truncate(&before.text),
                        new_text: truncate(after_text),
                    });
                }
                Action::HistoryNext => {
                    return Some(Pending::History {
                        dir: 1,
                        prefix: common_prefix_chars(&b_chars, &a_chars),
                        old_text: truncate(&before.text),
                        new_text: truncate(after_text),
                    });
                }
                Action::Transpose if before.text != after_text => {
                    let (a, b) = swapped_pair(&b_chars, &a_chars);
                    return Some(Pending::Transpose { a, b });
                }
                Action::Upper | Action::Lower | Action::Capitalise if before.text != after_text => {
                    let (start, changed) = diff_insert(&b_chars, &a_chars, after_cursor);
                    return Some(Pending::EditSpan {
                        action: "case_word",
                        start_cursor: start,
                        text: truncate(&changed),
                    });
                }
                Action::Yank if a_chars.len() > b_chars.len() => {
                    let inserted = inserted_span(&b_chars, &a_chars, before.cursor, after_cursor);
                    let start = after_cursor.saturating_sub(inserted.chars().count());
                    return Some(Pending::Yank {
                        start_cursor: start,
                        text: truncate(&inserted),
                        source: "yank",
                    });
                }
                Action::KillWordLeft
                | Action::KillWordRight
                | Action::KillSpaceWordLeft
                | Action::KillToStart
                | Action::KillToEnd
                    if a_chars.len() < b_chars.len() =>
                {
                    let removed = removed_span(&b_chars, &a_chars);
                    return Some(Pending::Cut {
                        from_row: before.row,
                        from_col: before.col,
                        text: truncate(&removed),
                    });
                }
                Action::Backspace if a_chars.len() < b_chars.len() => {
                    let removed = removed_span(&b_chars, &a_chars);
                    return Some(Pending::Backspace {
                        ch: truncate(&removed),
                    });
                }
                Action::Delete if a_chars.len() < b_chars.len() => {
                    let removed = removed_span(&b_chars, &a_chars);
                    return Some(Pending::Delete {
                        ch: truncate(&removed),
                    });
                }
                Action::Insert(' ') if a_chars.len() == b_chars.len() + 1 => {
                    let word_len = preceding_non_ws(&b_chars, before.cursor);
                    return Some(Pending::Space { word_len });
                }
                Action::Insert(c)
                    if a_chars.len() > b_chars.len() && a_chars.len() <= b_chars.len() + 2 =>
                {
                    return Some(Pending::Type { ch: c.to_string() });
                }
                Action::Left | Action::Right if before.text == after_text => {
                    let dir = if after_cursor < before.cursor { -1 } else { 1 };
                    return Some(Pending::Move {
                        from_row: before.row,
                        from_col: before.col,
                        dir,
                    });
                }
                Action::WordLeft | Action::WordRight | Action::Home | Action::End
                    if before.text == after_text =>
                {
                    return Some(Pending::Jump {
                        from_row: before.row,
                        from_col: before.col,
                    });
                }
                _ => {}
            }
        }
    }

    // Fallback classification for vi motions/edits, abbreviations, hint accepts, or custom keys.
    if before.text == after_text {
        let delta = after_cursor.abs_diff(before.cursor);
        if delta == 1 {
            let dir = if after_cursor < before.cursor { -1 } else { 1 };
            return Some(Pending::Move {
                from_row: before.row,
                from_col: before.col,
                dir,
            });
        }
        return Some(Pending::Jump {
            from_row: before.row,
            from_col: before.col,
        });
    }

    if a_chars.len() > b_chars.len() {
        let (start, inserted) = diff_insert(&b_chars, &a_chars, after_cursor);
        if inserted.chars().count() == 1 {
            let ch = inserted.chars().next().unwrap_or(' ');
            if ch == ' ' {
                return Some(Pending::Space {
                    word_len: preceding_non_ws(&b_chars, before.cursor),
                });
            }
            return Some(Pending::Type { ch: inserted });
        }
        return Some(Pending::Complete {
            start_cursor: start,
            text: truncate(&inserted),
        });
    }

    if a_chars.len() < b_chars.len() {
        let removed = removed_span(&b_chars, &a_chars);
        if removed.chars().count() == 1 {
            if after_cursor < before.cursor {
                return Some(Pending::Backspace { ch: removed });
            }
            return Some(Pending::Delete { ch: removed });
        }
        return Some(Pending::Cut {
            from_row: before.row,
            from_col: before.col,
            text: truncate(&removed),
        });
    }

    None
}

fn preceding_non_ws(chars: &[char], cursor: usize) -> usize {
    let mut n = 0;
    let mut i = cursor.min(chars.len());
    while i > 0 && !chars[i - 1].is_whitespace() {
        n += 1;
        i -= 1;
    }
    n
}

fn common_prefix_chars(a: &[char], b: &[char]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

fn inserted_span(before: &[char], after: &[char], b_cur: usize, a_cur: usize) -> String {
    if a_cur > b_cur && a_cur <= after.len() {
        let start = b_cur.min(a_cur);
        return after[start..a_cur].iter().collect();
    }
    diff_insert(before, after, a_cur).1
}

fn diff_insert(before: &[char], after: &[char], after_cursor: usize) -> (usize, String) {
    let pre = common_prefix_chars(before, after);
    let mut b_end = before.len();
    let mut a_end = after.len();
    while b_end > pre && a_end > pre && before[b_end - 1] == after[a_end - 1] {
        b_end -= 1;
        a_end -= 1;
    }
    if a_end > pre {
        return (pre, after[pre..a_end].iter().collect());
    }
    (after_cursor, String::new())
}

fn removed_span(before: &[char], after: &[char]) -> String {
    let pre = common_prefix_chars(before, after);
    let mut b_end = before.len();
    let mut a_end = after.len();
    while b_end > pre && a_end > pre && before[b_end - 1] == after[a_end - 1] {
        b_end -= 1;
        a_end -= 1;
    }
    before[pre..b_end].iter().collect()
}

fn swapped_pair(before: &[char], after: &[char]) -> (String, String) {
    let pre = common_prefix_chars(before, after);
    let a = after.get(pre).map(|c| c.to_string()).unwrap_or_default();
    let b = after
        .get(pre + 1)
        .map(|c| c.to_string())
        .unwrap_or_default();
    (a, b)
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
