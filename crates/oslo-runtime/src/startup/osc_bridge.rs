//! Central bridge forwarding lifecycle hooks and user `emit` events to OSC 1334.

use oslo_base::hooks::at;
use oslo_base::value::Value;
use oslo_ui::edit::events::{self, Tracker};

/// Emit OSC 1334 notifications for selected shell lifecycle hooks.
pub(crate) fn on_hook(index: usize, fields: &[(&str, &str)]) {
    if !events::enabled() {
        return;
    }
    match index {
        at::JOB_FINISH => {
            let id: i64 = field(fields, "id").parse().unwrap_or(0);
            let status: i64 = field(fields, "status").parse().unwrap_or(0);
            let text = esc(truncate(field(fields, "text"), 48));
            let body = format!(
                "{{\"action\":\"finish\",\"id\":{id},\"status\":{status},\"text\":\"{text}\"}}"
            );
            Tracker::emit_raw("job", &body);
        }
        at::JOB_ESCALATED => {
            let kind = esc(truncate(field(fields, "action"), 24));
            let presses: i64 = field(fields, "presses").parse().unwrap_or(0);
            let text = esc(truncate(field(fields, "text"), 48));
            let body = format!(
                "{{\"action\":\"escalated\",\"kind\":\"{kind}\",\"presses\":{presses},\"text\":\"{text}\"}}"
            );
            Tracker::emit_raw("job", &body);
        }
        at::POST_SECRET_ACCESS => {
            let store = esc(truncate(field(fields, "store"), 24));
            let how = esc(truncate(field(fields, "how"), 16));
            let ok = field(fields, "ok") == "true";
            let body = format!(
                "{{\"action\":\"secret_access\",\"store\":\"{store}\",\"how\":\"{how}\",\"ok\":{ok}}}"
            );
            Tracker::emit_raw("env", &body);
        }
        at::IDLE_TIMEOUT => {
            let seconds: u64 = field(fields, "seconds").parse().unwrap_or(0);
            let body = format!("{{\"action\":\"idle\",\"seconds\":{seconds}}}");
            Tracker::emit_raw("env", &body);
        }
        _ => {}
    }
}

/// Forward user `emit <name> [payload]` events to OSC 1334 under topic `user`.
pub(crate) fn on_user_emit(name: &str, payload: &Value) {
    if !events::enabled() || name.is_empty() {
        return;
    }
    let text = match payload {
        Value::Nil => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => format!("{n}"),
        Value::Str(s) => s.to_string(),
        _ => String::new(),
    };
    let body = format!(
        "{{\"action\":\"{}\",\"text\":\"{}\"}}",
        esc(truncate(name, 32)),
        esc(truncate(&text, 96)),
    );
    Tracker::emit_raw("user", &body);
}

fn field<'a>(fields: &'a [(&str, &str)], key: &str) -> &'a str {
    fields
        .iter()
        .find_map(|(k, v)| (*k == key).then_some(*v))
        .unwrap_or("")
}

fn truncate(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' | '\r' | '\t' => out.push(' '),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}
