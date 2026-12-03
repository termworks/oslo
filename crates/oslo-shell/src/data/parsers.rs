//! External command parsers registered via `oslo.register_parser`.

use super::Record;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Predicate deciding whether a parser claims an external command's `argv`.
pub type ClaimsFn = Rc<dyn Fn(&[String]) -> bool>;

/// Function turning captured command stdout and `argv` into structured rows.
pub type ParseFn = Rc<dyn Fn(&str, &[String]) -> Result<Vec<Record>, String>>;

#[derive(Clone)]
struct Entry {
    name: String,
    claims: ClaimsFn,
    parse: ParseFn,
    columns: Option<Vec<String>>,
}

static REGISTERED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static PARSERS: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
}

/// Fast process-wide check before inspecting thread-local parsers.
pub fn any_registered() -> bool {
    REGISTERED.load(Ordering::Relaxed)
}

/// Register a parser, replacing any previous entry with the same non-empty `name`.
pub fn register(name: String, claims: ClaimsFn, parse: ParseFn, columns: Option<Vec<String>>) {
    PARSERS.with(|slot| {
        let mut list = slot.borrow_mut();
        if !name.is_empty()
            && let Some(existing) = list.iter_mut().find(|p| p.name == name)
        {
            existing.claims = claims;
            existing.parse = parse;
            existing.columns = columns;
        } else {
            list.push(Entry {
                name,
                claims,
                parse,
                columns,
            });
        }
    });
    REGISTERED.store(true, Ordering::Relaxed);
}

/// Clear all parsers on this thread.
pub fn clear() {
    PARSERS.with(|slot| slot.borrow_mut().clear());
}

/// Sorted names of registered parsers.
pub fn names() -> Vec<String> {
    PARSERS.with(|slot| {
        let mut out: Vec<String> = slot
            .borrow()
            .iter()
            .filter(|p| !p.name.is_empty())
            .map(|p| p.name.clone())
            .collect();
        out.sort();
        out
    })
}

fn find(argv: &[String]) -> Option<Entry> {
    if !any_registered() || argv.is_empty() {
        return None;
    }
    let candidates: Vec<Entry> = PARSERS.with(|slot| slot.borrow().clone());
    candidates.into_iter().find(|entry| (entry.claims)(argv))
}

/// Whether any registered parser claims `argv`.
pub fn claims(argv: &[String]) -> bool {
    find(argv).is_some()
}

/// Declared columns for the parser claiming `argv`, merged with derived columns.
pub fn columns_for(argv: &[String]) -> Option<Vec<String>> {
    let entry = find(argv)?;
    let mut cols = entry.columns?;
    let mut append_derived = |key: &str| {
        for col in super::derive::column_names(key) {
            if !cols.iter().any(|existing| existing == &col) {
                cols.push(col);
            }
        }
    };
    if !entry.name.is_empty() {
        append_derived(&entry.name);
    }
    if let Some(cmd) = argv.first()
        && cmd != &entry.name
    {
        append_derived(cmd);
    }
    Some(cols)
}

/// Name of the parser claiming `argv`, falling back to `argv[0]`.
pub fn name_for(argv: &[String]) -> Option<String> {
    let entry = find(argv)?;
    if entry.name.is_empty() {
        argv.first().cloned()
    } else {
        Some(entry.name)
    }
}

/// Decode `text` using the parser claiming `argv`.
pub fn parse(argv: &[String], text: &str) -> Option<(String, Result<Vec<Record>, String>)> {
    let entry = find(argv)?;
    let label = if entry.name.is_empty() {
        argv.first().cloned().unwrap_or_default()
    } else {
        entry.name.clone()
    };
    Some((label, (entry.parse)(text, argv)))
}
