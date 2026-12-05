//! In-memory dynamic secret overlay sitting on top of the normal encrypted store.

use super::{LARGEST, child, key, name};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;
use zeroize::Zeroizing;

/// One dynamic secret entry: a lazy command or an ephemeral in-memory value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DynamicSecret {
    Command(Vec<String>),
    Value(Zeroizing<Vec<u8>>),
}

static REGISTRY: Mutex<BTreeMap<String, DynamicSecret>> = Mutex::new(BTreeMap::new());

/// Bind `name` to a lazy external command executed on demand.
pub fn bind(secret_name: &str, argv: Vec<String>) -> Result<(), String> {
    name::check(secret_name)?;
    if argv.is_empty() || argv[0].is_empty() {
        return Err("dynamic secret command must not be empty".to_string());
    }
    crate::forksafe::guarded(|| {
        let mut reg = REGISTRY
            .lock()
            .map_err(|_| "dynamic secrets lock poisoned".to_string())?;
        reg.insert(secret_name.to_string(), DynamicSecret::Command(argv));
        Ok(())
    })
}

/// Inject an ephemeral in-memory secret value under `name` (zeroized on removal/exit).
pub fn inject(secret_name: &str, value: Vec<u8>) -> Result<(), String> {
    name::check(secret_name)?;
    crate::forksafe::guarded(|| {
        let mut reg = REGISTRY
            .lock()
            .map_err(|_| "dynamic secrets lock poisoned".to_string())?;
        reg.insert(
            secret_name.to_string(),
            DynamicSecret::Value(Zeroizing::new(value)),
        );
        Ok(())
    })
}

/// Remove one dynamic secret by name.
pub fn unbind(secret_name: &str) -> bool {
    crate::forksafe::guarded(|| {
        REGISTRY
            .lock()
            .map(|mut reg| reg.remove(secret_name).is_some())
            .unwrap_or(false)
    })
}

/// Clear all dynamic secrets.
pub fn clear() {
    crate::forksafe::guarded(|| {
        if let Ok(mut reg) = REGISTRY.lock() {
            reg.clear();
        }
    });
}

/// Sorted names of all registered dynamic secrets.
pub fn names() -> Vec<String> {
    crate::forksafe::guarded(|| {
        REGISTRY
            .lock()
            .map(|reg| reg.keys().cloned().collect())
            .unwrap_or_default()
    })
}

/// Resolve a dynamic secret from the global overlay if registered.
pub fn get(secret_name: &str, timeout: Duration) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    let entry = crate::forksafe::guarded(|| {
        Ok::<_, String>(
            REGISTRY
                .lock()
                .map_err(|_| "dynamic secrets lock poisoned".to_string())?
                .get(secret_name)
                .cloned(),
        )
    })?;
    match entry {
        Some(secret) => resolve(&secret, timeout).map(Some),
        None => Ok(None),
    }
}

/// Resolve a single [`DynamicSecret`] entry into zeroized plaintext bytes.
pub fn resolve(entry: &DynamicSecret, timeout: Duration) -> Result<Zeroizing<Vec<u8>>, String> {
    match entry {
        DynamicSecret::Value(bytes) => Ok(bytes.clone()),
        DynamicSecret::Command(argv) => {
            if key::no_exec() {
                return Err(format!(
                    "$OSLO_SECRET_NO_EXEC is set, so `{}` was not run",
                    argv.join(" ")
                ));
            }
            let mut out = child::run(argv, None, timeout, LARGEST as usize)?;
            if out.ends_with(b"\n") {
                out.pop();
                if out.ends_with(b"\r") {
                    out.pop();
                }
            }
            Ok(Zeroizing::new(out))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::agent::{AgentGuard, Policy};
    use crate::secrets::remote;
    use std::collections::BTreeMap;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn bind_inject_unbind_roundtrip() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear();

        bind(
            "dyn-cmd",
            vec!["/bin/sh".into(), "-c".into(), "printf 'from-cmd\\n'".into()],
        )
        .unwrap();
        inject("dyn-val", b"in-ram-val".to_vec()).unwrap();

        assert_eq!(names(), vec!["dyn-cmd", "dyn-val"]);
        let v1 = get("dyn-cmd", Duration::from_secs(5)).unwrap().unwrap();
        assert_eq!(&*v1, b"from-cmd");
        let v2 = get("dyn-val", Duration::from_secs(5)).unwrap().unwrap();
        assert_eq!(&*v2, b"in-ram-val");

        assert!(unbind("dyn-val"));
        assert!(get("dyn-val", Duration::from_secs(5)).unwrap().is_none());
        clear();
        assert!(names().is_empty());
    }

    #[test]
    fn agent_serves_per_session_dynamic_overrides_and_hiding() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear();
        inject("local-only", b"local-secret".to_vec()).unwrap();
        inject("hidden-one", b"should-hide".to_vec()).unwrap();

        let mut overrides = BTreeMap::new();
        overrides.insert(
            "machine-pass".to_string(),
            Some(DynamicSecret::Command(vec![
                "/bin/sh".into(),
                "-c".into(),
                "printf 'gate-pass'".into(),
            ])),
        );
        overrides.insert("hidden-one".to_string(), None);

        let policy = Policy {
            store: None,
            allow: vec!["hidden-one".into()],
            overrides,
        };

        let sock = std::env::temp_dir().join(format!("oslo-dyn-test-{}.sock", std::process::id()));
        let agent = AgentGuard::start_at(sock.clone(), policy).unwrap();
        assert!(remote::ping_at(agent.path()));

        let listed = remote::list_at(agent.path(), "").unwrap();
        assert!(listed.contains(&"machine-pass".to_string()));
        assert!(!listed.contains(&"hidden-one".to_string()));
        assert!(!listed.contains(&"local-only".to_string()));

        let got = remote::get_at(agent.path(), "", "machine-pass").unwrap();
        assert_eq!(&*got, b"gate-pass");
        assert!(matches!(
            remote::get_at(agent.path(), "", "hidden-one"),
            Err(remote::RemoteError::NotFound)
        ));
        assert!(matches!(
            remote::get_at(agent.path(), "", "local-only"),
            Err(remote::RemoteError::NotFound)
        ));

        drop(agent);
        clear();
    }
}
