//! `oslo.secret.hooks` — Lua-configured pre/post lock-unlock and key-unsealing hooks.

use oslo_base::secrets::{Zeroizing, hooked};
use oslo_base::value::{LuaError, LuaResult, Table, Value};
use std::path::Path;
use std::rc::Rc;

/// `oslo.secret.hooks { pre / unlock = fn, post / lock = fn, unseal_key = fn }` or `nil` to clear.
pub(super) fn configure(args: &[Value], is_plugin: bool) -> LuaResult<Vec<Value>> {
    if is_plugin {
        return Err(LuaError::new(
            "oslo.secret.hooks: cannot be configured while a plugin loads",
        ));
    }
    match args.first() {
        None | Some(Value::Nil) => {
            hooked::clear_custom();
            Ok(vec![Value::Bool(true)])
        }
        Some(Value::Table(spec)) => {
            let spec = spec.borrow();
            if let Some(val) = pick(&spec, "pre", "unlock") {
                match val {
                    Value::Bool(false) => hooked::set_pre_access(None),
                    func @ Value::Function(_) => {
                        hooked::set_pre_access(Some(wrap_pre(func)));
                    }
                    other => {
                        return Err(LuaError::new(format!(
                            "oslo.secret.hooks: `pre`/`unlock` must be a function or false, got {}",
                            other.type_name()
                        )));
                    }
                }
            }
            if let Some(val) = pick(&spec, "post", "lock") {
                match val {
                    Value::Bool(false) => hooked::set_post_access(None),
                    func @ Value::Function(_) => {
                        hooked::set_post_access(Some(wrap_post(func)));
                    }
                    other => {
                        return Err(LuaError::new(format!(
                            "oslo.secret.hooks: `post`/`lock` must be a function or false, got {}",
                            other.type_name()
                        )));
                    }
                }
            }
            if let Some(val) = non_nil(&spec, "unseal_key") {
                match val {
                    Value::Bool(false) => hooked::set_unseal_key(None),
                    func @ Value::Function(_) => {
                        hooked::set_unseal_key(Some(wrap_unseal_key(func)));
                    }
                    other => {
                        return Err(LuaError::new(format!(
                            "oslo.secret.hooks: `unseal_key` must be a function or false, got {}",
                            other.type_name()
                        )));
                    }
                }
            }
            Ok(vec![Value::Bool(true)])
        }
        Some(other) => Err(LuaError::new(format!(
            "oslo.secret.hooks: expects a table or nil, got {}",
            other.type_name()
        ))),
    }
}

fn non_nil(table: &Table, key: &str) -> Option<Value> {
    match table.get_str(key) {
        Value::Nil => None,
        v => Some(v),
    }
}

fn pick(table: &Table, primary: &str, alias: &str) -> Option<Value> {
    non_nil(table, primary).or_else(|| non_nil(table, alias))
}

fn wrap_pre(func: Value) -> hooked::PreAccessFn {
    Rc::new(
        move |store: &str, name: &str, how: &str| -> Result<Option<Zeroizing<String>>, String> {
            let mut ctx = Table::new();
            ctx.set_str("store", Value::str(store));
            ctx.set_str("name", Value::str(name));
            ctx.set_str("how", Value::str(how));
            let values = crate::lua::engine::call_here(&func, vec![Value::table(ctx)])
                .map_err(|e| format!("{store}: secret unlock hook failed: {e}"))?;
            if matches!(values.first(), Some(Value::Bool(false))) {
                let reason = match values.get(1) {
                    Some(Value::Str(msg)) if !msg.is_empty() => msg.to_string(),
                    _ => format!("{store}: secret access refused by unlock hook"),
                };
                return Err(reason);
            }
            match values.first() {
                None | Some(Value::Nil) => Ok(None),
                Some(answer) => hooked::interpret_pre_answer(store, answer),
            }
        },
    )
}

fn wrap_post(func: Value) -> hooked::PostAccessFn {
    Rc::new(move |store: &str, name: &str, how: &str, ok: bool| {
        let mut ctx = Table::new();
        ctx.set_str("store", Value::str(store));
        ctx.set_str("name", Value::str(name));
        ctx.set_str("how", Value::str(how));
        ctx.set_str("ok", Value::Bool(ok));
        if let Err(e) = crate::lua::engine::call_here(&func, vec![Value::table(ctx)]) {
            oslo_base::messages::error("post-secret-access hook", e.to_string());
        }
    })
}

fn wrap_unseal_key(func: Value) -> hooked::UnsealKeyFn {
    Rc::new(
        move |raw: &str, path: Option<&Path>| -> Result<Zeroizing<String>, String> {
            let path_val = match path {
                Some(p) => Value::str(p.to_string_lossy()),
                None => Value::Nil,
            };
            let values = crate::lua::engine::call_here(&func, vec![Value::str(raw), path_val])
                .map_err(|e| format!("unseal_key hook failed: {e}"))?;
            match values.first() {
                Some(Value::Str(unwrapped)) if !unwrapped.is_empty() => {
                    Ok(Zeroizing::new(unwrapped.to_string()))
                }
                _ => {
                    let msg = match values.get(1) {
                        Some(Value::Str(err)) if !err.is_empty() => err.to_string(),
                        _ => "unseal_key hook did not return a key".to_string(),
                    };
                    Err(msg)
                }
            }
        },
    )
}
