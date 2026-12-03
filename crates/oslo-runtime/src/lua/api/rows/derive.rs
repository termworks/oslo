//! `oslo.rows.derive` — attach computed columns and default display lists to structured tools.

use super::super::util::{list, ok, put, text};
use oslo_base::value::{LuaError, Table, Value};
use oslo_shell::data::lua::{from_lua, record_table, rows_value};
use oslo_shell::data::{Record, Val};
use std::rc::Rc;

/// Install `derive` onto `oslo.rows`.
pub(super) fn install(rows: &mut Table) {
    put(rows, "derive", |_, args| {
        let Some(Value::Table(spec)) = args.first() else {
            return Err(LuaError::new(
                "oslo.rows.derive: expects a table".to_string(),
            ));
        };
        let spec = spec.borrow();
        let Value::Str(tool) = spec.get_str("tool") else {
            return Err(LuaError::new(
                "oslo.rows.derive: `tool` must be a string".to_string(),
            ));
        };
        let mut columns = Vec::new();
        match spec.get_str("columns") {
            Value::Nil => {}
            Value::Table(map) => {
                for (key, value) in map.borrow().pairs() {
                    let Value::Str(col_name) = key else {
                        return Err(LuaError::new(
                            "oslo.rows.derive: `columns` keys must be strings".to_string(),
                        ));
                    };
                    if !matches!(value, Value::Function(_)) {
                        return Err(LuaError::new(format!(
                            "oslo.rows.derive: column `{col_name}` must be a function, got {}",
                            value.type_name()
                        )));
                    }
                    let func = value.clone();
                    let col_fn = Rc::new(move |row: &Record| -> Val {
                        let arg = Value::table(record_table(row));
                        match crate::lua::engine::call_here(&func, vec![arg]) {
                            Ok(vals) => vals.first().map(from_lua).unwrap_or(Val::Null),
                            Err(e) => Val::Error(e.to_string()),
                        }
                    });
                    columns.push((col_name.to_string(), col_fn as _));
                }
            }
            other => {
                return Err(LuaError::new(format!(
                    "oslo.rows.derive: `columns` must be a table, got {}",
                    other.type_name()
                )));
            }
        }
        let show = match spec.get_str("show") {
            Value::Nil => None,
            Value::Table(list) => {
                let mut names = Vec::new();
                for item in list.borrow().sequence() {
                    match item {
                        Value::Str(s) => names.push(s.to_string()),
                        other => {
                            return Err(LuaError::new(format!(
                                "oslo.rows.derive: `show` entries must be strings, got {}",
                                other.type_name()
                            )));
                        }
                    }
                }
                Some(names)
            }
            other => {
                return Err(LuaError::new(format!(
                    "oslo.rows.derive: `show` must be a list of strings, got {}",
                    other.type_name()
                )));
            }
        };
        if columns.is_empty() && show.is_none() {
            return Err(LuaError::new(
                "oslo.rows.derive: supply `columns` or `show`".to_string(),
            ));
        }
        oslo_shell::data::derive::register(&tool, columns, show);
        ok(Value::Bool(true))
    });

    put(rows, "var", |_, args| {
        let name = text(&args, 1, "oslo.rows.var")?;
        match oslo_shell::data::sinks::get_rows_var(&name) {
            Some(stored) => ok(rows_value(&stored)),
            None => ok(Value::Nil),
        }
    });

    put(rows, "vars", |_, _| {
        ok(list(
            oslo_shell::data::sinks::rows_var_names()
                .into_iter()
                .map(Value::str),
        ))
    });
}
