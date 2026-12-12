//! Semantic `cmd`, `env`, and `edit` OSC 44401 encoding and edge-triggered state tracking.

use super::{MAX_TEXT, Pending};
use crate::edit::layout::{self, Placed};
use crate::edit::semantic::{
    BranchGuard, CommandStatus, DangerMatch, ElevatedMatch, EnvContext, LineAnalysis, PairMatch,
    UnclosedMatch, WordCheck,
};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SemanticEmitted {
    pub elevated: Option<ElevatedMatch>,
    pub danger: Option<DangerMatch>,
    pub unclosed: Option<UnclosedMatch>,
    pub secret: bool,
    pub branch_guard: Option<BranchGuard>,
    pub pair_match: Option<PairMatch>,
}

impl SemanticEmitted {
    pub(super) fn diff_and_encode(
        &mut self,
        prompt: &str,
        plain: &str,
        placed: &Placed,
        cols: usize,
        lead: usize,
        analysis: &LineAnalysis,
    ) -> String {
        let mut out = String::new();
        let cur_row = placed.cursor_row as i32;
        let cur_col = placed.cursor_col as i32;
        let delta_at = |char_idx: usize| -> (i32, i32) {
            let (sr, sc) = layout::cell_at(prompt, plain, char_idx, cols, lead);
            (sc as i32 - cur_col, sr as i32 - cur_row)
        };

        if let Some(check) = &analysis.word_check {
            encode_word_check(check, &delta_at, &mut out);
        }

        if self.elevated != analysis.elevated {
            self.elevated = analysis.elevated.clone();
            match &analysis.elevated {
                Some(m) => {
                    let (dx, dy) = delta_at(m.char_start);
                    out.push_str(&format!(
                        "\x1b]44401;event;cmd;{{\"action\":\"elevated\",\"active\":true,\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{},\"word\":\"{}\"}}\x1b\\",
                        m.char_len,
                        json_escape(&m.word),
                    ));
                }
                None => {
                    out.push_str(
                        "\x1b]44401;event;cmd;{\"action\":\"elevated\",\"active\":false}\x1b\\",
                    );
                }
            }
        }

        if self.danger != analysis.danger {
            self.danger = analysis.danger.clone();
            match &analysis.danger {
                Some(m) => {
                    let (dx, dy) = delta_at(m.char_start);
                    out.push_str(&format!(
                        "\x1b]44401;event;cmd;{{\"action\":\"danger\",\"active\":true,\"kind\":\"{}\",\"severity\":\"{}\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{},\"text\":\"{}\"}}\x1b\\",
                        m.kind,
                        m.severity,
                        m.char_len,
                        json_escape(&m.text),
                    ));
                }
                None => {
                    out.push_str(
                        "\x1b]44401;event;cmd;{\"action\":\"danger\",\"active\":false}\x1b\\",
                    );
                }
            }
        }

        if self.unclosed != analysis.unclosed {
            self.unclosed = analysis.unclosed.clone();
            match &analysis.unclosed {
                Some(m) => {
                    let (dx, dy) = delta_at(m.char_start);
                    out.push_str(&format!(
                        "\x1b]44401;event;cmd;{{\"action\":\"unclosed\",\"active\":true,\"from_dx\":{dx},\"from_dy\":{dy},\"kind\":\"{}\"}}\x1b\\",
                        json_escape(m.kind),
                    ));
                }
                None => {
                    out.push_str(
                        "\x1b]44401;event;cmd;{\"action\":\"unclosed\",\"active\":false}\x1b\\",
                    );
                }
            }
        }

        if self.secret != analysis.secret {
            self.secret = analysis.secret;
            out.push_str(&format!(
                "\x1b]44401;event;cmd;{{\"action\":\"secret\",\"active\":{}}}\x1b\\",
                analysis.secret,
            ));
        }

        if self.branch_guard != analysis.branch_guard {
            self.branch_guard = analysis.branch_guard.clone();
            match &analysis.branch_guard {
                Some(m) => {
                    out.push_str(&format!(
                        "\x1b]44401;event;cmd;{{\"action\":\"branch_guard\",\"active\":true,\"branch\":\"{}\",\"cmd\":\"{}\"}}\x1b\\",
                        json_escape(&m.branch),
                        json_escape(&m.cmd),
                    ));
                }
                None => {
                    out.push_str(
                        "\x1b]44401;event;cmd;{\"action\":\"branch_guard\",\"active\":false}\x1b\\",
                    );
                }
            }
        }

        if self.pair_match != analysis.pair_match {
            self.pair_match = analysis.pair_match.clone();
            if let Some(m) = &analysis.pair_match {
                let (odx, ody) = delta_at(m.open_char);
                let (cdx, cdy) = delta_at(m.close_char);
                out.push_str(&format!(
                    "\x1b]44401;event;cmd;{{\"action\":\"pair_match\",\"open_dx\":{odx},\"open_dy\":{ody},\"close_dx\":{cdx},\"close_dy\":{cdy},\"kind\":\"{}\"}}\x1b\\",
                    m.kind,
                ));
            }
        }

        out
    }
}

fn encode_word_check(check: &WordCheck, delta_at: &dyn Fn(usize) -> (i32, i32), out: &mut String) {
    match check {
        WordCheck::Command {
            char_start,
            char_len,
            word,
            status,
        } => {
            let (dx, dy) = delta_at(*char_start);
            match status {
                CommandStatus::Unknown { suggestion } => {
                    let sug = suggestion.as_deref().unwrap_or("");
                    out.push_str(&format!(
                        "\x1b]44401;event;cmd;{{\"action\":\"unknown\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{char_len},\"word\":\"{}\",\"suggestion\":\"{}\"}}\x1b\\",
                        json_escape(word),
                        json_escape(sug),
                    ));
                }
                CommandStatus::Valid { kind, expand } => {
                    let exp = expand.as_deref().unwrap_or("");
                    out.push_str(&format!(
                        "\x1b]44401;event;cmd;{{\"action\":\"valid\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{char_len},\"word\":\"{}\",\"kind\":\"{kind}\",\"expand\":\"{}\"}}\x1b\\",
                        json_escape(word),
                        json_escape(exp),
                    ));
                }
            }
        }
        WordCheck::MissingPath {
            char_start,
            char_len,
            path,
        } => {
            let (dx, dy) = delta_at(*char_start);
            out.push_str(&format!(
                "\x1b]44401;event;cmd;{{\"action\":\"missing_path\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{char_len},\"path\":\"{}\"}}\x1b\\",
                json_escape(path),
            ));
        }
        WordCheck::Clobber {
            char_start,
            char_len,
            path,
        } => {
            let (dx, dy) = delta_at(*char_start);
            out.push_str(&format!(
                "\x1b]44401;event;cmd;{{\"action\":\"clobber\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{char_len},\"path\":\"{}\"}}\x1b\\",
                json_escape(path),
            ));
        }
        WordCheck::GlobNoMatch {
            char_start,
            char_len,
            pattern,
        } => {
            let (dx, dy) = delta_at(*char_start);
            out.push_str(&format!(
                "\x1b]44401;event;cmd;{{\"action\":\"glob_nomatch\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{char_len},\"pattern\":\"{}\"}}\x1b\\",
                json_escape(pattern),
            ));
        }
        WordCheck::Coordinate {
            char_start,
            char_len,
            text,
        } => {
            let (dx, dy) = delta_at(*char_start);
            out.push_str(&format!(
                "\x1b]44401;event;cmd;{{\"action\":\"coord\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{char_len},\"text\":\"{}\"}}\x1b\\",
                json_escape(text),
            ));
        }
        WordCheck::UnsetVar {
            char_start,
            char_len,
            name,
        } => {
            let (dx, dy) = delta_at(*char_start);
            out.push_str(&format!(
                "\x1b]44401;event;cmd;{{\"action\":\"unset_var\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{char_len},\"name\":\"{}\"}}\x1b\\",
                json_escape(name),
            ));
        }
        WordCheck::Operator {
            char_start,
            char_len,
            op,
        } => {
            let (dx, dy) = delta_at(*char_start);
            out.push_str(&format!(
                "\x1b]44401;event;cmd;{{\"action\":\"operator\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{char_len},\"op\":\"{}\"}}\x1b\\",
                json_escape(op),
            ));
        }
    }
}

/// Encode environment context as an OSC 44401 `env` event.
pub fn encode_env_context(ctx: &EnvContext) -> String {
    format!(
        "\x1b]44401;event;env;{{\"action\":\"context\",\"root\":{},\"ssh\":{},\"ssh_host\":\"{}\",\"prod\":{},\"nix\":{},\"label\":\"{}\"}}\x1b\\",
        ctx.root,
        ctx.ssh,
        json_escape(&ctx.ssh_host),
        ctx.prod,
        ctx.nix,
        json_escape(&ctx.label),
    )
}

/// Emit ambient pane environment context when it changes.
pub fn emit_env_context(ctx: &EnvContext) {
    if !super::enabled() {
        return;
    }
    static LAST: OnceLock<Mutex<Option<EnvContext>>> = OnceLock::new();
    let slot = LAST.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        if guard.as_ref() == Some(ctx) {
            return;
        }
        *guard = Some(ctx.clone());
    }
    write_stdout(&encode_env_context(ctx));
}

/// Emit a direnv load/unload/fail transition event.
pub fn emit_direnv(state: &str, dir: &str) {
    if !super::enabled() {
        return;
    }
    let seq = format!(
        "\x1b]44401;event;env;{{\"action\":\"direnv\",\"state\":\"{}\",\"dir\":\"{}\"}}\x1b\\",
        json_escape(state),
        json_escape(&truncate(dir))
    );
    write_stdout(&seq);
}

/// Emit running/stopped background job counts when they change.
pub fn emit_jobs(running: usize, stopped: usize) {
    if !super::enabled() {
        return;
    }
    static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
    let packed =
        ((running.min(u32::MAX as usize) as u64) << 32) | (stopped.min(u32::MAX as usize) as u64);
    if LAST.swap(packed, Ordering::Relaxed) == packed {
        return;
    }
    let seq = format!(
        "\x1b]44401;event;env;{{\"action\":\"jobs\",\"running\":{running},\"stopped\":{stopped}}}\x1b\\"
    );
    write_stdout(&seq);
}

/// Emit a pre-encoded OSC 44401 topic event to stdout.
pub fn emit_raw(topic: &str, body_json: &str) {
    if !super::enabled() {
        return;
    }
    let seq = format!("\x1b]44401;event;{topic};{body_json}\x1b\\");
    write_stdout(&seq);
}

/// Emit a vi mode transition to the editor output stream.
pub fn emit_vi_mode(out: &mut impl Write, mode: &str) {
    if !super::enabled() {
        return;
    }
    let seq = format!("\x1b]44401;event;mode;{{\"action\":\"vi\",\"mode\":\"{mode}\"}}\x1b\\");
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

/// Emit a vi pending-operator state change (`d`, `c`, `y`, or empty on clear).
pub fn emit_vi_op(out: &mut impl Write, op: Option<char>) {
    if !super::enabled() {
        return;
    }
    let label = op.map(|c| c.to_string()).unwrap_or_default();
    let seq = format!("\x1b]44401;event;mode;{{\"action\":\"vi_op\",\"op\":\"{label}\"}}\x1b\\");
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

/// Emit a Shell/Lua language toggle event.
pub fn emit_lang_mode(lang: &str) {
    if !super::enabled() {
        return;
    }
    let seq = format!("\x1b]44401;event;mode;{{\"action\":\"lang\",\"lang\":\"{lang}\"}}\x1b\\");
    write_stdout(&seq);
}

/// Emit a simple editor action event on the editor output stream.
pub fn emit_edit_action(out: &mut impl Write, action: &str) {
    if !super::enabled() {
        return;
    }
    let seq = format!("\x1b]44401;event;edit;{{\"action\":\"{action}\"}}\x1b\\");
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

/// Emit a working-directory arrival event.
pub fn emit_cd(dir: &str, git: bool) {
    if !super::enabled() {
        return;
    }
    let seq = format!(
        "\x1b]44401;event;env;{{\"action\":\"cd\",\"dir\":\"{}\",\"git\":{git}}}\x1b\\",
        json_escape(&truncate(dir))
    );
    write_stdout(&seq);
}

/// Emit a cross-session universal variable or macro store sync event.
pub fn emit_sync(kind: &str) {
    if !super::enabled() {
        return;
    }
    let seq = format!("\x1b]44401;event;env;{{\"action\":\"sync\",\"kind\":\"{kind}\"}}\x1b\\");
    write_stdout(&seq);
}

/// Emit a hook veto event (`pre_cmd` or `exit`).
pub fn emit_veto(kind: &str) {
    if !super::enabled() {
        return;
    }
    let seq = format!("\x1b]44401;event;cmd;{{\"action\":\"veto\",\"kind\":\"{kind}\"}}\x1b\\");
    write_stdout(&seq);
}

/// Emit a resumable chain-stopped event.
pub fn emit_chain_stopped(from: &str) {
    if !super::enabled() {
        return;
    }
    let seq = format!(
        "\x1b]44401;event;cmd;{{\"action\":\"chain_stopped\",\"from\":\"{}\"}}\x1b\\",
        json_escape(&truncate(from))
    );
    write_stdout(&seq);
}

/// Emit a history expansion result event.
pub fn emit_hist_expand(ok: bool) {
    if !super::enabled() {
        return;
    }
    let seq = format!("\x1b]44401;event;cmd;{{\"action\":\"hist_expand\",\"ok\":{ok}}}\x1b\\");
    write_stdout(&seq);
}

fn write_stdout(seq: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

pub(super) fn encode_simple(pending: &Pending) -> Option<String> {
    match pending {
        Pending::Clear => Some("\x1b]44401;event;edit;{\"action\":\"clear\"}\x1b\\".to_string()),
        Pending::Accept { line_len } => Some(format!(
            "\x1b]44401;event;edit;{{\"action\":\"accept\",\"line_len\":{line_len}}}\x1b\\"
        )),
        Pending::Interrupt => {
            Some("\x1b]44401;event;edit;{\"action\":\"interrupt\"}\x1b\\".to_string())
        }
        Pending::CommandEnd {
            status,
            duration_ms,
            elevated,
            danger,
        } => Some(format!(
            "\x1b]44401;event;edit;{{\"action\":\"command_end\",\"status\":{status},\"duration_ms\":{duration_ms},\"elevated\":{elevated},\"danger\":{danger}}}\x1b\\"
        )),
        _ => None,
    }
}

/// Encode `pending` as `\x1b]44401;event;edit;{...}\x1b\\` with cursor-relative coordinates.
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
        Pending::Space { word_len } => format!("{{\"action\":\"space\",\"word_len\":{word_len}}}"),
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
        Pending::EditSpan {
            action,
            start_cursor,
            text,
        } => {
            let (sr, sc) = layout::cell_at(prompt, plain_after, *start_cursor, cols, lead);
            let dx = sc as i32 - cur_col;
            let dy = sr as i32 - cur_row;
            let len = text.chars().count();
            format!(
                "{{\"action\":\"{action}\",\"from_dx\":{dx},\"from_dy\":{dy},\"len\":{len},\"text\":\"{}\"}}",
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
            elevated,
            danger,
        } => format!(
            "{{\"action\":\"command_end\",\"status\":{status},\"duration_ms\":{duration_ms},\"elevated\":{elevated},\"danger\":{danger}}}"
        ),
    };
    format!("\x1b]44401;event;edit;{body}\x1b\\")
}

pub(super) fn truncate(s: &str) -> String {
    s.chars().take(MAX_TEXT).collect()
}

pub(super) fn json_escape(s: &str) -> String {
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
