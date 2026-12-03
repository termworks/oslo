//! Derived columns and default display projections registered via `oslo.rows.derive`.

use super::{Record, Val};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Function computing one derived column value from an existing row.
pub type ColumnFn = Rc<dyn Fn(&Record) -> Val>;

#[derive(Clone, Default)]
struct Rule {
    columns: Vec<(String, ColumnFn)>,
    show: Option<Vec<String>>,
}

static REGISTERED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static RULES: RefCell<HashMap<String, Rule>> = RefCell::new(HashMap::new());
}

/// Fast process-wide check before inspecting thread-local rules.
pub fn any_registered() -> bool {
    REGISTERED.load(Ordering::Relaxed)
}

/// Register derived columns and/or default display columns for `tool`.
pub fn register(tool: &str, columns: Vec<(String, ColumnFn)>, show: Option<Vec<String>>) {
    RULES.with(|slot| {
        let mut map = slot.borrow_mut();
        let entry = map.entry(tool.to_string()).or_default();
        for (name, func) in columns {
            if let Some((_, existing)) = entry.columns.iter_mut().find(|(n, _)| n == &name) {
                *existing = func;
            } else {
                entry.columns.push((name, func));
            }
        }
        if let Some(cols) = show {
            entry.show = Some(cols);
        }
    });
    REGISTERED.store(true, Ordering::Relaxed);
}

/// Clear all derivation rules on this thread.
pub fn clear() {
    RULES.with(|slot| slot.borrow_mut().clear());
}

/// Compute and attach derived columns for `tool` onto each row.
pub fn apply(tool: &str, mut rows: Vec<Record>) -> Vec<Record> {
    if !any_registered() || rows.is_empty() {
        return rows;
    }
    let funcs: Vec<(String, ColumnFn)> = RULES.with(|slot| {
        slot.borrow()
            .get(tool)
            .map(|r| r.columns.clone())
            .unwrap_or_default()
    });
    if funcs.is_empty() {
        return rows;
    }
    for row in &mut rows {
        for (name, func) in &funcs {
            let val = func(row);
            row.set(name, val);
        }
    }
    rows
}

/// Derived column names declared for `tool`.
pub fn column_names(tool: &str) -> Vec<String> {
    if !any_registered() {
        return Vec::new();
    }
    RULES.with(|slot| {
        slot.borrow()
            .get(tool)
            .map(|r| r.columns.iter().map(|(n, _)| n.clone()).collect())
            .unwrap_or_default()
    })
}

/// Default display column list for `tool`, when configured.
pub fn show_columns(tool: &str) -> Option<Vec<String>> {
    if !any_registered() {
        return None;
    }
    RULES.with(|slot| slot.borrow().get(tool).and_then(|r| r.show.clone()))
}

/// Whether `verb` preserves the stream's column set and therefore keeps a `show` projection.
pub fn preserves_show(verb: &str) -> bool {
    matches!(
        verb,
        "where"
            | "sort-by"
            | "reverse"
            | "first"
            | "final"
            | "skip"
            | "every"
            | "distinct"
            | "compact"
    )
}
