//! Tools a config adds, registered from above and consulted from here.
//!
//! `oslo.register_tool("k8s", { rows = function(argv) … end })` lets a config supply a data source
//! the shell has never heard of, and `k8s | where phase == "Running"` then works like any built-in
//! one.
//!
//! # Why the table is here rather than beside `register_tool`
//!
//! It used to live in `lua::api::tool`, and `data::tools::run` reached up into the Lua API
//! to ask whether a name was registered. That is the wrong direction: the Lua API is how a config
//! reaches the shell, so it sits *above* it, and the pipeline asking it a question put the shell
//! above the API as well.
//!
//! Inverted the same way the hook registry is. The table is here, where it is read; a handler is an
//! opaque closure, so this knows nothing about what is inside one. `lua::api::tool` puts a closure
//! in that calls Lua, and could as easily be something that does not.
//!
//! Thread-local because a handler is Lua and only the shell's own thread ever runs one.

use super::Record;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// What a registered tool does: turn its arguments — and the rows that came before it, if it asked
/// for any — into rows, or say why it could not.
///
/// **The input used to be missing, and that was the whole limitation.** `run_tool` had the previous
/// stage's rows in hand and dropped them, so a Lua tool could only ever be a *source*: `notes` was
/// possible and `redact` was not, because a verb is a function of what reached it. The planner
/// already read `accepts` to decide the edge; only the handler could not see across it.
///
/// `None` means the tool declared `accepts = "nothing"`, which is still the common case and still
/// gets no input rather than an empty list — "I was given nothing" and "I was given no rows" are
/// different, and a verb that filters wants to tell them apart.
pub type Handler =
    Rc<dyn Fn(&[String], Option<&[Record]>, Option<&str>) -> Result<Vec<Record>, String>>;

/// Callback receiving one streamed row; returns `false` when downstream wants no more rows.
pub type EmitSink = Rc<RefCell<dyn FnMut(Record) -> bool>>;

/// Streaming Lua tool producer taking `(argv, input, bytes, yield)`.
pub type EmitHandler =
    Rc<dyn Fn(&[String], Option<&[Record]>, Option<&str>, EmitSink) -> Result<(), String>>;

thread_local! {
    static TOOLS: RefCell<HashMap<String, Handler>> = RefCell::new(HashMap::new());
    static EMITTERS: RefCell<HashMap<String, EmitHandler>> = RefCell::new(HashMap::new());
}

/// Add a tool under `name`, replacing any earlier one of the same name.
pub fn register(name: &str, handler: Handler) {
    EMITTERS.with(|slot| slot.borrow_mut().remove(name));
    TOOLS.with(|slot| slot.borrow_mut().insert(name.to_string(), handler));
}

/// Add a streaming emitter tool under `name`, replacing any earlier one of the same name.
pub fn register_emitter(name: &str, handler: EmitHandler) {
    TOOLS.with(|slot| slot.borrow_mut().remove(name));
    EMITTERS.with(|slot| slot.borrow_mut().insert(name.to_string(), handler));
}

/// Run the tool called `name`, or `None` if nothing was registered under it.
pub fn rows_of(
    name: &str,
    argv: &[String],
    input: Option<&[Record]>,
    bytes: Option<&str>,
) -> Option<Result<Vec<Record>, String>> {
    if let Some(handler) = TOOLS.with(|slot| slot.borrow().get(name).cloned()) {
        return Some(handler(argv, input, bytes));
    }
    let emitter = EMITTERS.with(|slot| slot.borrow().get(name).cloned())?;
    let collected: Rc<RefCell<Vec<Record>>> = Rc::new(RefCell::new(Vec::new()));
    let into = Rc::clone(&collected);
    let sink: EmitSink = Rc::new(RefCell::new(move |record: Record| {
        into.borrow_mut().push(record);
        true
    }));
    match emitter(argv, input, bytes, sink) {
        Ok(()) => Some(Ok(collected.borrow_mut().drain(..).collect())),
        Err(e) => Some(Err(e)),
    }
}

/// Stream rows from an emitter tool into `sink`, or `None` if `name` is not an emitter.
pub fn emit_of(
    name: &str,
    argv: &[String],
    input: Option<&[Record]>,
    bytes: Option<&str>,
    sink: EmitSink,
) -> Option<Result<(), String>> {
    let emitter = EMITTERS.with(|slot| slot.borrow().get(name).cloned())?;
    Some(emitter(argv, input, bytes, sink))
}

/// Whether `name` was registered with a streaming `emit` producer.
pub fn has_emitter(name: &str) -> bool {
    EMITTERS.with(|slot| slot.borrow().contains_key(name))
}

/// Whether a tool of this name was registered, without running it.
pub fn registered(name: &str) -> bool {
    TOOLS.with(|slot| slot.borrow().contains_key(name)) || has_emitter(name)
}
