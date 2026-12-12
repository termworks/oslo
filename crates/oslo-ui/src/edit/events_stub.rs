//! No-op OSC 44401 event tracker when built without the `spark` feature.

use super::layout::Placed;
use super::semantic::EnvContext;
use super::session::{Assist, Key, Session};
use std::io::Write;

pub fn enabled() -> bool {
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Key(Key),
    Paste,
    Complete,
    GlobExpand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    Clear,
    Accept { line_len: usize },
    Interrupt,
}

#[derive(Default)]
pub struct Tracker;

impl Tracker {
    pub fn new() -> Self {
        Self
    }

    pub fn clear_semantic(&mut self) {}

    pub fn sync_vi_op(&mut self, _session: &Session, _out: &mut impl Write) {}

    pub fn note_drawn(&mut self, _session: &Session, _placed: &Placed) {}

    pub fn record(&mut self, _trigger: Trigger, session: &mut Session) {
        session.event_hint = None;
    }

    pub fn record_signal(&mut self, _pending: Pending) {}

    pub fn emit_now(_out: &mut impl Write, _pending: &Pending) {}

    pub fn emit_command_end(_status: i32, _duration_ms: u64) {}

    pub fn emit_command_end_ex(_status: i32, _duration_ms: u64, _elevated: bool, _danger: bool) {}

    pub fn emit_env_context(_ctx: &EnvContext) {}

    pub fn emit_direnv(_state: &str, _dir: &str) {}

    pub fn emit_jobs(_running: usize, _stopped: usize) {}

    pub fn emit_raw(_topic: &str, _body_json: &str) {}

    pub fn emit_vi_mode(_out: &mut impl Write, _mode: &str) {}

    pub fn emit_lang_mode(_lang: &str) {}

    pub fn emit_edit_action(_out: &mut impl Write, _action: &str) {}

    pub fn emit_focus_wake(_out: &mut impl Write, _prompt: &str, _right: &str, _at_row: usize) {}

    pub fn emit_cd(_dir: &str, _git: bool) {}

    pub fn emit_sync(_kind: &str) {}

    pub fn emit_veto(_kind: &str) {}

    pub fn emit_chain_stopped(_from: &str) {}

    pub fn emit_hist_expand(_ok: bool) {}

    #[allow(clippy::too_many_arguments)]
    pub fn flush(
        &mut self,
        _prompt: &str,
        _session: &Session,
        _placed: &Placed,
        _cols: usize,
        _lead: usize,
        _assist: &mut dyn Assist,
        _out: &mut impl Write,
    ) {
    }
}
