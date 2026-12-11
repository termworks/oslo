//! `oslo.sync` — shared-dotfiles sync policy configuration.

use crate::lua::LuaEngine;
use oslo_base::mesh::MeshConfig;
use oslo_base::value::{Table, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// Install `oslo.sync` policy table (host-agnostic: no identity, role, or peer list).
pub fn install(oslo: &mut Table) {
    let mut sync = Table::new();
    sync.set_str("trusted", Value::Table(Rc::new(RefCell::new(Table::new()))));
    sync.set_str("only", Value::Table(Rc::new(RefCell::new(Table::new()))));
    sync.set_str("timeout", Value::int(30));
    sync.set_str("auto_trust", Value::Bool(false));
    oslo.set_str("sync", Value::table(sync));
}

/// Extract `MeshConfig` policy from `oslo.sync` after `init.lua` has executed.
pub fn extract(oslo_table: &Value) -> MeshConfig {
    let mut cfg = MeshConfig::default();
    let Value::Table(root) = oslo_table else {
        return cfg;
    };
    let sync_val = root.borrow().get_str("sync");
    let Value::Table(sync_rc) = sync_val else {
        return cfg;
    };
    let sync = sync_rc.borrow();

    if let Value::Number(n) = sync.get_str("timeout") {
        let v = n.as_int().unwrap_or_else(|| n.as_float() as i64);
        if v > 0 {
            cfg.timeout_sec = v as u64;
        }
    }
    if let Value::Bool(b) = sync.get_str("auto_trust") {
        cfg.auto_trust = b;
    }
    if let Value::Table(trusted_rc) = sync.get_str("trusted") {
        for (_, val) in trusted_rc.borrow().pairs() {
            if let Value::Str(s) = val
                && !s.trim().is_empty()
            {
                cfg.trusted.push(s.to_string());
            }
        }
    }
    if let Value::Table(only_rc) = sync.get_str("only") {
        for (_, val) in only_rc.borrow().pairs() {
            if let Value::Str(s) = val
                && !s.trim().is_empty()
            {
                cfg.only.push(s.to_string());
            }
        }
    }

    cfg
}

/// Load `~/.config/oslo/init.lua` into a fresh engine to read `oslo.sync` policy and fire `oslo.on.sync`.
pub fn load_config() -> (MeshConfig, Option<LuaEngine>) {
    let env_struct = std::sync::Arc::new(std::sync::Mutex::new(oslo_shell::Environment::new()));
    let files = {
        let env = env_struct.lock().unwrap_or_else(|p| p.into_inner());
        crate::startup::lua_init::config_files(&env)
    };
    if files.is_empty() {
        return (MeshConfig::default(), None);
    }
    let Ok(engine) = LuaEngine::new() else {
        return (MeshConfig::default(), None);
    };
    if !crate::startup::lua_init::install_bindings(&engine, env_struct) {
        return (MeshConfig::default(), None);
    }
    for path in &files {
        crate::startup::lua_init::load_config(&engine, path);
    }
    let cfg = extract(&engine.oslo_table());
    (cfg, Some(engine))
}

/// Fire registered `oslo.on.sync` handlers with a summary table.
pub fn fire_on_sync(
    peer: &str,
    host: &str,
    ok: bool,
    dry_run: bool,
    pulled: usize,
    pushed: usize,
    error: Option<&str>,
) {
    let pulled_s = pulled.to_string();
    let pushed_s = pushed.to_string();
    let ok_s = if ok { "true" } else { "false" };
    let dry_s = if dry_run { "true" } else { "false" };
    let err_s = error.unwrap_or("");
    crate::lua::engine::fire_at_here(
        oslo_base::hooks::at::ON_SYNC,
        &[
            ("peer", peer),
            ("host", host),
            ("ok", ok_s),
            ("dry_run", dry_s),
            ("pulled", &pulled_s),
            ("pushed", &pushed_s),
            ("error", err_s),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lua_sync_policy_extracts_shared_settings() {
        let engine = LuaEngine::new().expect("lua engine");
        let env = std::sync::Arc::new(std::sync::Mutex::new(oslo_shell::Environment::new()));
        assert!(crate::startup::lua_init::install_bindings(&engine, env));
        engine
            .eval_as(
                r#"
                oslo.sync.timeout = 45
                oslo.sync.auto_trust = true
                oslo.sync.trusted = { "100.68.0.0/16", "192.168.1.0/24" }
                oslo.sync.only = { "history", "macros", "secrets", "marks" }
                "#,
                "test_sync_policy",
            )
            .expect("eval lua sync policy");
        let cfg = extract(&engine.oslo_table());
        assert_eq!(cfg.timeout_sec, 45);
        assert_eq!(cfg.timeout_ms(), 45_000);
        assert!(cfg.auto_trust);
        assert_eq!(cfg.trusted, vec!["100.68.0.0/16", "192.168.1.0/24"]);
        assert_eq!(cfg.only, vec!["history", "macros", "secrets", "marks"]);
    }
}
