//! Custom glob qualifiers registered from above (e.g. Lua config).

use super::Entry;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Predicate evaluated per candidate entry with an optional qualifier argument.
pub type QualifierFn = Rc<dyn Fn(&Entry, Option<&str>) -> bool>;

#[derive(Clone)]
struct Registered {
    takes_value: bool,
    handler: QualifierFn,
}

thread_local! {
    static QUALIFIERS: RefCell<HashMap<String, Registered>> = RefCell::new(HashMap::new());
}

/// Register a custom glob qualifier under `name`.
pub fn register(name: &str, takes_value: bool, handler: QualifierFn) {
    QUALIFIERS.with(|slot| {
        slot.borrow_mut().insert(
            name.to_string(),
            Registered {
                takes_value,
                handler,
            },
        );
    });
}

/// Remove a custom qualifier by name.
pub fn unregister(name: &str) -> bool {
    QUALIFIERS.with(|slot| slot.borrow_mut().remove(name).is_some())
}

/// Clear all custom qualifiers on this thread.
pub fn clear() {
    QUALIFIERS.with(|slot| slot.borrow_mut().clear());
}

/// Whether a custom qualifier is registered under `name`.
pub fn registered(name: &str) -> bool {
    QUALIFIERS.with(|slot| slot.borrow().contains_key(name))
}

/// Whether `name` is a registered custom qualifier that expects an argument.
pub fn takes_value(name: &str) -> bool {
    QUALIFIERS.with(|slot| slot.borrow().get(name).is_some_and(|q| q.takes_value))
}

/// Return sorted names of all registered custom qualifiers.
pub fn names() -> Vec<String> {
    QUALIFIERS.with(|slot| {
        let mut out: Vec<String> = slot.borrow().keys().cloned().collect();
        out.sort();
        out
    })
}

/// Evaluate a registered custom qualifier against `entry`.
pub fn eval(name: &str, entry: &Entry, arg: Option<&str>) -> bool {
    let handler = QUALIFIERS.with(|slot| slot.borrow().get(name).map(|q| Rc::clone(&q.handler)));
    handler.is_some_and(|f| f(entry, arg))
}
