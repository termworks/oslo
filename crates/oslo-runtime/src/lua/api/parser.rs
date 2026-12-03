//! `oslo.register_parser` — decode external command output into structured rows.

use super::util::{native, put};
use oslo_base::value::{LuaError, Table, Value};
use oslo_shell::data::Record;
use oslo_shell::data::lua::records_of;
use std::cell::RefCell;
use std::rc::Rc;

/// Install `oslo.register_parser` and `oslo.parsers`.
pub fn install(oslo: &mut Table) {
    put(oslo, "register_parser", |_, args| {
        let Some(Value::Table(spec)) = args.first() else {
            return Err(LuaError::new(
                "oslo.register_parser: expects a table".to_string(),
            ));
        };
        let spec = spec.borrow();
        let name = match spec.get_str("name") {
            Value::Str(s) => s.to_string(),
            Value::Nil => String::new(),
            other => {
                return Err(LuaError::new(format!(
                    "oslo.register_parser: `name` must be a string, got {}",
                    other.type_name()
                )));
            }
        };
        let claims_val = spec.get_str("claims");
        let claims = build_claims(&claims_val, &name)?;
        let parse_val = spec.get_str("parse");
        if !matches!(parse_val, Value::Function(_)) {
            return Err(LuaError::new(
                "oslo.register_parser: `parse` must be a function".to_string(),
            ));
        }
        let columns = columns_of(&spec.get_str("columns"))?;

        let parse = Rc::new(
            move |text: &str, argv: &[String]| -> Result<Vec<Record>, String> {
                let argv_val = argv_table(argv);
                match crate::lua::engine::call_here(&parse_val, vec![Value::str(text), argv_val]) {
                    Ok(values) => Ok(records_of(values.first().unwrap_or(&Value::Nil))),
                    Err(e) => Err(e.to_string()),
                }
            },
        );

        let resolved_name = if name.is_empty() {
            match &claims_val {
                Value::Str(cmd) => cmd.to_string(),
                _ => String::new(),
            }
        } else {
            name
        };

        oslo_shell::data::parsers::register(resolved_name, claims, parse, columns);
        Ok(vec![Value::Bool(true)])
    });

    oslo.set(
        Value::str("parsers"),
        native("oslo.parsers", |_, _| {
            let mut list = Table::new();
            for (i, name) in oslo_shell::data::parsers::names().iter().enumerate() {
                list.set(Value::int(i as i64 + 1), Value::str(name));
            }
            Ok(vec![Value::Table(Rc::new(RefCell::new(list)))])
        }),
    );
}

fn build_claims(
    value: &Value,
    fallback_name: &str,
) -> Result<oslo_shell::data::parsers::ClaimsFn, LuaError> {
    match value {
        Value::Function(_) => {
            let func = value.clone();
            Ok(Rc::new(move |argv: &[String]| {
                let argv_val = argv_table(argv);
                crate::lua::engine::call_here(&func, vec![argv_val])
                    .ok()
                    .and_then(|vals| vals.into_iter().next())
                    .is_some_and(|v| v.truthy())
            }))
        }
        Value::Str(cmd) => {
            let cmd = cmd.to_string();
            Ok(Rc::new(move |argv: &[String]| {
                argv.first().is_some_and(|first| first == &cmd)
            }))
        }
        Value::Table(prefix) => {
            let mut words = Vec::new();
            for item in prefix.borrow().sequence() {
                match item {
                    Value::Str(s) => words.push(s.to_string()),
                    other => {
                        return Err(LuaError::new(format!(
                            "oslo.register_parser: `claims` prefix entry must be a string, got {}",
                            other.type_name()
                        )));
                    }
                }
            }
            if words.is_empty() {
                return Err(LuaError::new(
                    "oslo.register_parser: `claims` prefix list cannot be empty".to_string(),
                ));
            }
            Ok(Rc::new(move |argv: &[String]| {
                argv.len() >= words.len() && argv[..words.len()] == words[..]
            }))
        }
        Value::Nil if !fallback_name.is_empty() => {
            let cmd = fallback_name.to_string();
            Ok(Rc::new(move |argv: &[String]| {
                argv.first().is_some_and(|first| first == &cmd)
            }))
        }
        _ => Err(LuaError::new(
            "oslo.register_parser: `claims` must be a function, command name, or prefix table"
                .to_string(),
        )),
    }
}

fn columns_of(value: &Value) -> Result<Option<Vec<String>>, LuaError> {
    match value {
        Value::Nil => Ok(None),
        Value::Table(table) => {
            let mut names = Vec::new();
            for entry in table.borrow().sequence() {
                match entry {
                    Value::Str(name) => names.push(name.to_string()),
                    other => {
                        return Err(LuaError::new(format!(
                            "oslo.register_parser: column name must be a string, got {}",
                            other.type_name()
                        )));
                    }
                }
            }
            Ok(Some(names))
        }
        other => Err(LuaError::new(format!(
            "oslo.register_parser: `columns` must be a list of strings, got {}",
            other.type_name()
        ))),
    }
}

fn argv_table(argv: &[String]) -> Value {
    let mut list = Table::new();
    for (i, word) in argv.iter().enumerate() {
        list.set(Value::int(i as i64 + 1), Value::str(word));
    }
    Value::Table(Rc::new(RefCell::new(list)))
}
