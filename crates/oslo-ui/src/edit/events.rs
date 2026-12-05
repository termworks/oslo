//! Semantic line-editor events emitted via OSC 1334 for external visualizers (e.g. hexe + pixy).

use super::keymap::{Action, action};
use super::layout::{self, Placed};
use super::session::{Key, Session};
use std::io::Write;

const MAX_TEXT: usize = 256;

/// Whether this shell should emit OSC 1334 semantic edit events.
pub fn enabled() -> bool {
    if let Ok(val) = std::env::var("OSLO_SPARK") {
        return !matches!(val.as_str(), "" | "0" | "false" | "off" | "no");
    }
    std::env::var_os("HEXE_EVENTS").is_some_and(|v| !v.is_empty())
}

/// Hint about what triggered the edit before comparing buffer snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Key(Key),
    Paste,
    Complete,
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

/// Tracks before/after line-editor state and emits OSC 1334 payloads after redraw.
pub struct Tracker {
    active: bool,
    before: Before,
    pending: Option<Pending>,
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

    pub fn record(&mut self, trigger: Trigger, session: &Session) {
        if !self.active {
            return;
        }
        let after_text = session.buffer.text();
        let after_cursor = session.buffer.cursor();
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
        if !enabled() {
            return;
        }
        let mut out = std::io::stdout().lock();
        Self::emit_now(
            &mut out,
            &Pending::CommandEnd {
                status,
                duration_ms,
            },
        );
    }

    pub fn flush(
        &mut self,
        prompt: &str,
        session: &Session,
        placed: &Placed,
        cols: usize,
        lead: usize,
        out: &mut impl Write,
    ) {
        if !self.active {
            return;
        }
        if let Some(pending) = self.pending.take() {
            let text = session.buffer.text();
            let seq = encode_osc(prompt, &text, placed, cols, lead, &pending);
            let _ = out.write_all(seq.as_bytes());
            let _ = out.flush();
        }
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

fn encode_simple(pending: &Pending) -> Option<String> {
    match pending {
        Pending::Clear => Some("\x1b]1334;event;edit;{\"action\":\"clear\"}\x1b\\".to_string()),
        Pending::Accept { line_len } => Some(format!(
            "\x1b]1334;event;edit;{{\"action\":\"accept\",\"line_len\":{line_len}}}\x1b\\"
        )),
        Pending::Interrupt => {
            Some("\x1b]1334;event;edit;{\"action\":\"interrupt\"}\x1b\\".to_string())
        }
        Pending::CommandEnd {
            status,
            duration_ms,
        } => Some(format!(
            "\x1b]1334;event;edit;{{\"action\":\"command_end\",\"status\":{status},\"duration_ms\":{duration_ms}}}\x1b\\"
        )),
        _ => None,
    }
}

/// Encode `pending` as `\x1b]1334;event;edit;{...}\x1b\\` with cursor-relative coordinates.
pub fn encode_osc(
    prompt: &str,
    plain_after: &str,
    placed: &Placed,
    cols: usize,
    lead: usize,
    pending: &Pending,
) -> String {
    let cur_row = placed.cursor_row as i32;
    let cur_col = placed.cursor_col as i32;
    let body = match pending {
        Pending::Type { ch } => format!("{{\"action\":\"type\",\"ch\":\"{}\"}}", json_escape(ch)),
        Pending::Space { word_len } => {
            format!("{{\"action\":\"space\",\"word_len\":{word_len}}}")
        }
        Pending::Move {
            from_row,
            from_col,
            dir,
        } => {
            let dx = *from_col as i32 - cur_col;
            let dy = *from_row as i32 - cur_row;
            format!("{{\"action\":\"move\",\"from_dx\":{dx},\"from_dy\":{dy},\"dir\":{dir}}}")
        }
        Pending::Jump { from_row, from_col } => {
            let dx = *from_col as i32 - cur_col;
            let dy = *from_row as i32 - cur_row;
            let wrapped = *from_row != placed.cursor_row;
            format!(
                "{{\"action\":\"jump\",\"from_dx\":{dx},\"from_dy\":{dy},\"wrapped\":{wrapped}}}"
            )
        }
        Pending::Complete { start_cursor, text } => {
            let (sr, sc) = layout::cell_at(prompt, plain_after, *start_cursor, cols, lead);
            let dx = sc as i32 - cur_col;
            let dy = sr as i32 - cur_row;
            let len = text.chars().count();
            format!(
                "{{\"action\":\"complete\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{len},\"text\":\"{}\"}}",
                json_escape(text)
            )
        }
        Pending::Backspace { ch } => format!(
            "{{\"action\":\"backspace\",\"ch\":\"{}\"}}",
            json_escape(ch)
        ),
        Pending::Delete { ch } => {
            format!("{{\"action\":\"delete\",\"ch\":\"{}\"}}", json_escape(ch))
        }
        Pending::Cut {
            from_row,
            from_col,
            text,
        } => {
            let dx = *from_col as i32 - cur_col;
            let dy = *from_row as i32 - cur_row;
            let len = text.chars().count();
            format!(
                "{{\"action\":\"cut\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{len},\"text\":\"{}\"}}",
                json_escape(text)
            )
        }
        Pending::Yank {
            start_cursor,
            text,
            source,
        } => {
            let (sr, sc) = layout::cell_at(prompt, plain_after, *start_cursor, cols, lead);
            let dx = sc as i32 - cur_col;
            let dy = sr as i32 - cur_row;
            let len = text.chars().count();
            format!(
                "{{\"action\":\"yank\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{len},\"source\":\"{source}\",\"text\":\"{}\"}}",
                json_escape(text)
            )
        }
        Pending::History {
            dir,
            prefix,
            old_text,
            new_text,
        } => {
            let (sr, sc) = layout::cell_at(prompt, plain_after, 0, cols, lead);
            let dx = sc as i32 - cur_col;
            let dy = sr as i32 - cur_row;
            format!(
                "{{\"action\":\"history\",\"dir\":{dir},\"prefix\":{prefix},\"start_dx\":{dx},\"start_dy\":{dy},\"old\":\"{}\",\"new\":\"{}\"}}",
                json_escape(old_text),
                json_escape(new_text)
            )
        }
        Pending::Transpose { a, b } => format!(
            "{{\"action\":\"transpose\",\"a\":\"{}\",\"b\":\"{}\"}}",
            json_escape(a),
            json_escape(b)
        ),
        Pending::Clear => "{\"action\":\"clear\"}".to_string(),
        Pending::Accept { line_len } => {
            format!("{{\"action\":\"accept\",\"line_len\":{line_len}}}")
        }
        Pending::Interrupt => "{\"action\":\"interrupt\"}".to_string(),
        Pending::CommandEnd {
            status,
            duration_ms,
        } => format!(
            "{{\"action\":\"command_end\",\"status\":{status},\"duration_ms\":{duration_ms}}}"
        ),
    };
    format!("\x1b]1334;event;edit;{body}\x1b\\")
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

fn truncate(s: &str) -> String {
    s.chars().take(MAX_TEXT).collect()
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
