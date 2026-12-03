//! Virtual redirection sinks (`/dev/void`, `/dev/rows:VAR`, `/dev/clip`, and Lua `oslo.register_sink`).

use super::Record;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::rc::Rc;

/// Custom sink callback receiving `(target_path, rows_if_any, rendered_text)`.
pub type SinkFn = Rc<dyn Fn(&str, Option<&[Record]>, &str) -> Result<(), String>>;

thread_local! {
    static SINKS: RefCell<Vec<(String, SinkFn)>> = const { RefCell::new(Vec::new()) };
    static ROW_VARS: RefCell<HashMap<String, Vec<Record>>> = RefCell::new(HashMap::new());
}

/// Register a custom sink matching `prefix`, replacing any earlier entry with the same prefix.
pub fn register(prefix: &str, handler: SinkFn) {
    SINKS.with(|slot| {
        let mut list = slot.borrow_mut();
        if let Some((_, existing)) = list.iter_mut().find(|(p, _)| p == prefix) {
            *existing = handler;
        } else {
            list.push((prefix.to_string(), handler));
        }
    });
}

/// Clear all custom sinks and stored row variables on this thread.
pub fn clear() {
    SINKS.with(|slot| slot.borrow_mut().clear());
    ROW_VARS.with(|slot| slot.borrow_mut().clear());
}

/// Sorted list of registered custom sink prefixes.
pub fn prefixes() -> Vec<String> {
    SINKS.with(|slot| {
        let mut out: Vec<String> = slot.borrow().iter().map(|(p, _)| p.clone()).collect();
        out.sort();
        out
    })
}

/// Store typed rows under `name` (for `/dev/rows:NAME`).
pub fn set_rows_var(name: &str, rows: Vec<Record>) {
    ROW_VARS.with(|slot| {
        slot.borrow_mut().insert(name.to_string(), rows);
    });
}

/// Retrieve typed rows stored under `name`.
pub fn get_rows_var(name: &str) -> Option<Vec<Record>> {
    ROW_VARS.with(|slot| slot.borrow().get(name).cloned())
}

/// Sorted list of row variable names currently stored.
pub fn rows_var_names() -> Vec<String> {
    ROW_VARS.with(|slot| {
        let mut out: Vec<String> = slot.borrow().keys().cloned().collect();
        out.sort();
        out
    })
}

/// Whether `target` names a virtual sink (real files on disk always win).
pub fn matches(target: &str) -> bool {
    if target.is_empty() || Path::new(target).exists() {
        return false;
    }
    let custom = SINKS.with(|slot| {
        slot.borrow()
            .iter()
            .any(|(prefix, _)| target == prefix || target.starts_with(prefix.as_str()))
    });
    custom
        || target == "/dev/void"
        || target == "/dev/clip"
        || target
            .strip_prefix("/dev/rows:")
            .is_some_and(|name| !name.is_empty())
}

/// Deliver structured rows and/or rendered text to virtual sink `target`.
pub fn deliver(target: &str, rows: Option<&[Record]>, text: &str) -> Result<(), String> {
    let custom = SINKS.with(|slot| {
        slot.borrow()
            .iter()
            .find(|(prefix, _)| target == prefix || target.starts_with(prefix.as_str()))
            .map(|(_, f)| Rc::clone(f))
    });
    if let Some(handler) = custom {
        return handler(target, rows, text);
    }
    if target == "/dev/void" {
        return Ok(());
    }
    if let Some(name) = target.strip_prefix("/dev/rows:") {
        if name.is_empty() {
            return Err("sink /dev/rows: requires a variable name".to_string());
        }
        let stored = match rows {
            Some(records) => records.to_vec(),
            None => super::tools::bridge::lines(text),
        };
        set_rows_var(name, stored);
        return Ok(());
    }
    if target == "/dev/clip" {
        let encoded = encode_base64(text.as_bytes());
        let osc52 = format!("\x1b]52;c;{encoded}\x07");
        if let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
            let _ = tty.write_all(osc52.as_bytes());
            let _ = tty.flush();
        } else {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(osc52.as_bytes());
            let _ = out.flush();
        }
        return Ok(());
    }
    Err(format!("{target}: unknown virtual sink"))
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}
