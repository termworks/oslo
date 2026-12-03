//! `oslo.register_sink` — virtual redirection targets on structured pipelines.

use super::util::{native, put};
use oslo_base::value::{LuaError, Table, Value};
use oslo_shell::data::Record;
use oslo_shell::data::lua::rows_value;
use std::cell::RefCell;
use std::rc::Rc;

/// Install `oslo.register_sink` and `oslo.sinks`.
pub fn install(oslo: &mut Table) {
    put(oslo, "register_sink", |_, args| {
        let Some(Value::Table(spec)) = args.first() else {
            return Err(LuaError::new(
                "oslo.register_sink: expects a table".to_string(),
            ));
        };
        let spec = spec.borrow();
        let Value::Str(prefix) = spec.get_str("prefix") else {
            return Err(LuaError::new(
                "oslo.register_sink: `prefix` must be a string".to_string(),
            ));
        };
        if prefix.is_empty() {
            return Err(LuaError::new(
                "oslo.register_sink: `prefix` cannot be empty".to_string(),
            ));
        }
        let write_val = spec.get_str("write");
        if !matches!(write_val, Value::Function(_)) {
            return Err(LuaError::new(
                "oslo.register_sink: `write` must be a function".to_string(),
            ));
        }
        let handler = Rc::new(
            move |target: &str, rows: Option<&[Record]>, text: &str| -> Result<(), String> {
                let rows_val = match rows {
                    Some(records) => rows_value(records),
                    None => Value::Nil,
                };
                crate::lua::engine::call_here(
                    &write_val,
                    vec![Value::str(target), rows_val, Value::str(text)],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
            },
        );
        oslo_shell::data::sinks::register(&prefix, handler);
        Ok(vec![Value::Bool(true)])
    });

    oslo.set(
        Value::str("sinks"),
        native("oslo.sinks", |_, _| {
            let mut list = Table::new();
            for (i, prefix) in oslo_shell::data::sinks::prefixes().iter().enumerate() {
                list.set(Value::int(i as i64 + 1), Value::str(prefix));
            }
            Ok(vec![Value::Table(Rc::new(RefCell::new(list)))])
        }),
    );
}
