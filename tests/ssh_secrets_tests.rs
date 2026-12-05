#![cfg(all(feature = "secrets", feature = "crypt"))]

use oslo::env::Environment;
use oslo::lua::LuaEngine;
use oslo::secrets::agent::{AgentGuard, Policy};
use oslo::secrets::{Store, remote};
use std::process::Command;
use std::sync::{Arc, Mutex};

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// End-to-end test: host agent serves an encrypted store over Unix socket,
/// remote client reads via `OSLO_SECRET_SOCK` through CLI and `Store`.
#[test]
fn agent_serves_scoped_secrets_and_cli_reads_transparently() {
    let _env_lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let host_dir = tempfile::tempdir().unwrap();
    let host_data = host_dir.path().join("data");
    let host_state = host_dir.path().join("state");
    std::fs::create_dir_all(&host_data).unwrap();
    std::fs::create_dir_all(&host_state).unwrap();

    let bin = env!("CARGO_BIN_EXE_oslo");

    // Seed two secrets on the "host" side using the real CLI.
    for (name, val) in [
        ("gh-token", "secret-gh-123"),
        ("private-key", "never-share"),
    ] {
        let mut child = Command::new(bin)
            .args(["secret", "set", name])
            .env("XDG_DATA_HOME", &host_data)
            .env("XDG_STATE_HOME", &host_state)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(val.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success());
    }

    // Point this process at the host XDG dirs while serving the agent.
    let prev_data = std::env::var_os("XDG_DATA_HOME");
    let prev_state = std::env::var_os("XDG_STATE_HOME");
    unsafe {
        std::env::set_var("XDG_DATA_HOME", &host_data);
        std::env::set_var("XDG_STATE_HOME", &host_state);
    }

    let sock_dir = tempfile::tempdir().unwrap();
    let sock_path = sock_dir.path().join("fwd.sock");
    let policy = Policy {
        store: None,
        allow: vec!["gh-*".to_string()],
        ..Policy::default()
    };
    let agent = AgentGuard::start_at(sock_path.clone(), policy).unwrap();
    assert!(remote::ping_at(agent.path()));

    // Verify allowlist filtering directly over the wire.
    let listed = remote::list_at(agent.path(), "user").unwrap();
    assert_eq!(listed, vec!["gh-token".to_string()]);
    let got = remote::get_at(agent.path(), "user", "gh-token").unwrap();
    assert_eq!(got.as_slice(), b"secret-gh-123");
    assert!(remote::get_at(agent.path(), "user", "private-key").is_err());

    // Simulate a clean "remote" machine with empty XDG dirs and OSLO_SECRET_SOCK set.
    let remote_dir = tempfile::tempdir().unwrap();
    let remote_data = remote_dir.path().join("data");
    let remote_state = remote_dir.path().join("state");
    std::fs::create_dir_all(&remote_data).unwrap();
    std::fs::create_dir_all(&remote_state).unwrap();

    let out = Command::new(bin)
        .args(["secret", "get", "gh-token"])
        .env("XDG_DATA_HOME", &remote_data)
        .env("XDG_STATE_HOME", &remote_state)
        .env(remote::ENV_SOCK, agent.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"secret-gh-123");

    let list_out = Command::new(bin)
        .args(["secret", "list"])
        .env("XDG_DATA_HOME", &remote_data)
        .env("XDG_STATE_HOME", &remote_state)
        .env(remote::ENV_SOCK, agent.path())
        .output()
        .unwrap();
    assert!(list_out.status.success());
    assert_eq!(String::from_utf8_lossy(&list_out.stdout).trim(), "gh-token");

    let run_out = Command::new(bin)
        .args([
            "secret",
            "run",
            "TOKEN=gh-token",
            "--",
            "/bin/sh",
            "-c",
            "printf %s \"$TOKEN\"",
        ])
        .env("XDG_DATA_HOME", &remote_data)
        .env("XDG_STATE_HOME", &remote_state)
        .env(remote::ENV_SOCK, agent.path())
        .output()
        .unwrap();
    assert!(run_out.status.success());
    assert_eq!(run_out.stdout, b"secret-gh-123");

    // Denied secret stays invisible on the remote side.
    let denied = Command::new(bin)
        .args(["secret", "get", "private-key"])
        .env("XDG_DATA_HOME", &remote_data)
        .env("XDG_STATE_HOME", &remote_state)
        .env(remote::ENV_SOCK, agent.path())
        .output()
        .unwrap();
    assert!(!denied.status.success());

    // Dropping the guard closes the socket cleanly.
    drop(agent);
    assert!(!sock_path.exists());
    assert!(!remote::ping_at(&sock_path));

    // Restore env.
    unsafe {
        match prev_data {
            Some(v) => std::env::set_var("XDG_DATA_HOME", v),
            None => std::env::remove_var("XDG_DATA_HOME"),
        }
        match prev_state {
            Some(v) => std::env::set_var("XDG_STATE_HOME", v),
            None => std::env::remove_var("XDG_STATE_HOME"),
        }
    }
    let _ = Store::named("user");
}

/// Lua settings parse `oslo.ssh.secrets` rules, interface lists, host patterns, and enable flag.
#[test]
fn lua_config_parses_ssh_secret_settings() {
    let env = Arc::new(Mutex::new(Environment::new()));
    let lua = LuaEngine::new().unwrap();
    lua.setup_bindings(env).unwrap();
    lua.eval_script(
        r#"
        oslo.ssh.secrets.enabled = true
        oslo.ssh.secrets.ifaces = { "netbird0" }
        oslo.ssh.secrets.hosts = { "*.netbird", "dev-*" }
        oslo.ssh.secrets.rules = {
            { iface = "netbird0", host = "lama.*", direct = true, store = "work", allow = { "gh-*" } },
        }
        "#,
    )
    .unwrap();
    let (settings, problems) = lua.read_settings();
    assert!(problems.is_empty(), "problems: {problems:?}");
    assert!(settings.ssh.secrets.enabled);
    assert_eq!(settings.ssh.secrets.ifaces, vec!["netbird0"]);
    assert_eq!(settings.ssh.secrets.hosts, vec!["*.netbird", "dev-*"]);
    assert_eq!(settings.ssh.secrets.rules.len(), 1);
    let rule = &settings.ssh.secrets.rules[0];
    assert_eq!(rule.iface.as_deref(), Some("netbird0"));
    assert_eq!(rule.host.as_deref(), Some("lama.*"));
    assert!(rule.direct);
    assert_eq!(rule.store.as_deref(), Some("work"));
    assert_eq!(rule.allow, vec!["gh-*"]);
}

/// Runtime feature toggle enables and disables the `ssh` builtin cleanly.
#[test]
fn feature_toggle_controls_ssh_builtin() {
    let _guard = oslo::feature::TEST_STATE.write().unwrap();
    oslo::feature::reset();
    let env = Environment::new();
    assert!(env.is_builtin("ssh"));
    oslo::feature::set(oslo::feature::at::SSH, false);
    assert!(!env.is_builtin("ssh"));
    oslo::feature::set(oslo::feature::at::SSH, true);
    assert!(env.is_builtin("ssh"));
    oslo::feature::reset();
}

/// Enabling `oslo.ssh.secrets` without filters emits a diagnostic instead of failing open.
#[test]
fn lua_config_warns_when_ssh_secrets_enabled_without_filters() {
    let env = Arc::new(Mutex::new(Environment::new()));
    let lua = LuaEngine::new().unwrap();
    lua.setup_bindings(env).unwrap();
    lua.eval_script("oslo.ssh.secrets = true").unwrap();
    let (settings, problems) = lua.read_settings();
    assert!(settings.ssh.secrets.enabled);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("no hosts, ifaces, or rules")),
        "expected filter diagnostic, got {problems:?}"
    );
}

/// Host-side decryption failures surface as `RemoteError::Failed`, not `NotFound`.
#[test]
fn agent_propagates_host_decrypt_errors_instead_of_not_found() {
    let _env_lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let host_dir = tempfile::tempdir().unwrap();
    let host_data = host_dir.path().join("data");
    let host_state = host_dir.path().join("state");
    let store_dir = host_data.join("oslo/secrets");
    std::fs::create_dir_all(&store_dir).unwrap();
    std::fs::create_dir_all(&host_state).unwrap();
    std::fs::write(
        store_dir.join("broken.sealed"),
        "OSLO-SYNC-1 1 0 00000000000000000000000000000000\ncorrupt-ciphertext\n",
    )
    .unwrap();

    let prev_data = std::env::var_os("XDG_DATA_HOME");
    let prev_state = std::env::var_os("XDG_STATE_HOME");
    unsafe {
        std::env::set_var("XDG_DATA_HOME", &host_data);
        std::env::set_var("XDG_STATE_HOME", &host_state);
    }

    let sock_dir = tempfile::tempdir().unwrap();
    let sock_path = sock_dir.path().join("err.sock");
    let agent = AgentGuard::start_at(sock_path, Policy::default()).unwrap();

    let err = remote::get_at(agent.path(), "user", "broken").unwrap_err();
    assert!(
        matches!(err, remote::RemoteError::Failed(_)),
        "expected RemoteError::Failed, got {err:?}"
    );
    let missing = remote::get_at(agent.path(), "user", "nonexistent").unwrap_err();
    assert!(
        matches!(missing, remote::RemoteError::NotFound),
        "expected RemoteError::NotFound, got {missing:?}"
    );

    drop(agent);
    unsafe {
        match prev_data {
            Some(v) => std::env::set_var("XDG_DATA_HOME", v),
            None => std::env::remove_var("XDG_DATA_HOME"),
        }
        match prev_state {
            Some(v) => std::env::set_var("XDG_STATE_HOME", v),
            None => std::env::remove_var("XDG_STATE_HOME"),
        }
    }
}

#[test]
fn lua_dynamic_secrets_bind_inject_and_subprocess_socket() {
    let _env_lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    oslo_base::secrets::dynamic::clear();
    oslo_base::secrets::agent::stop_local_session();

    let env = Arc::new(Mutex::new(Environment::new()));
    {
        let mut g = env.lock().unwrap();
        g.unset_var(remote::ENV_SOCK);
    }
    let lua = LuaEngine::new().unwrap();
    lua.setup_bindings(Arc::clone(&env)).unwrap();
    lua.eval_script(
        r#"
        assert(oslo.secret.bind("machine-pass", { "/bin/sh", "-c", "printf 'core-secret'" }))
        assert(oslo.secret.inject("session-tok", "ephemeral-42"))
        assert(oslo.secret.get("machine-pass") == "core-secret")
        assert(oslo.secret.get("session-tok") == "ephemeral-42")
        local dyn = oslo.secret.dynamic()
        assert(#dyn == 2)
        assert(oslo.secret.unbind("session-tok"))
        assert(oslo.secret.get("session-tok") == nil)
        "#,
    )
    .unwrap();

    let sock = env
        .lock()
        .unwrap()
        .get_var(remote::ENV_SOCK)
        .expect("local session OSLO_SECRET_SOCK should be exported")
        .to_string();

    let remote_dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_oslo"))
        .args(["secret", "get", "machine-pass"])
        .env("XDG_DATA_HOME", remote_dir.path().join("data"))
        .env("XDG_STATE_HOME", remote_dir.path().join("state"))
        .env(remote::ENV_SOCK, &sock)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"core-secret");

    // Rebinding dynamically updates what child processes see immediately.
    lua.eval_script(
        r#"assert(oslo.secret.bind("machine-pass", { "/bin/sh", "-c", "printf 'gate-secret'" }))"#,
    )
    .unwrap();
    let out2 = Command::new(env!("CARGO_BIN_EXE_oslo"))
        .args(["secret", "get", "machine-pass"])
        .env("XDG_DATA_HOME", remote_dir.path().join("data"))
        .env("XDG_STATE_HOME", remote_dir.path().join("state"))
        .env(remote::ENV_SOCK, &sock)
        .output()
        .unwrap();
    assert!(out2.status.success());
    assert_eq!(out2.stdout, b"gate-secret");

    // Registering oslo.on.ssh_secrets succeeds and sets the watched bit.
    lua.eval_script(
        r#"
        oslo.on.ssh_secrets(function(ctx)
          return { ["machine-pass"] = { "/bin/sh", "-c", "printf '%s' " .. ctx.alias } }
        end)
        "#,
    )
    .unwrap();
    assert!(oslo_base::hooks::watched(oslo_base::hooks::at::SSH_SECRETS));

    oslo_base::secrets::agent::stop_local_session();
    oslo_base::secrets::dynamic::clear();
}

#[test]
fn secret_builtin_temp_piped_bind_get_unbind_end_to_end() {
    let bin = env!("CARGO_BIN_EXE_oslo");
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let state = dir.path().join("state");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&state).unwrap();

    // Piped `secret temp` populates the parent shell overlay and exports `$OSLO_SECRET_SOCK`
    // so both `secret get` and child `oslo secret get` resolve it without touching disk.
    let script = format!(
        r#"
        printf 'temp-pass-99\n' | secret temp sudo-pass || exit 10
        secret bind lazy-tok -- /bin/sh -c "printf 'lazy-val'" || exit 11
        listed=$(secret list | tr '\n' ',')
        [ "$listed" = "lazy-tok,sudo-pass," ] || exit 12
        a=$(secret get sudo-pass)
        [ "$a" = "temp-pass-99" ] || exit 13
        b=$("{bin}" secret get sudo-pass)
        [ "$b" = "temp-pass-99" ] || exit 14
        c=$("{bin}" secret get lazy-tok)
        [ "$c" = "lazy-val" ] || exit 15
        secret unbind sudo-pass || exit 16
        if "{bin}" secret get sudo-pass 2>/dev/null; then exit 17; fi
        if printf '' | secret temp empty-one 2>/dev/null; then exit 18; fi
        secret unbind --all || exit 19
        [ -z "$(secret list)" ] || exit 20
        "#
    );

    let out = Command::new(bin)
        .args(["-c", &script])
        .env("XDG_DATA_HOME", &data)
        .env("XDG_STATE_HOME", &state)
        .env_remove(remote::ENV_SOCK)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    // Nothing written to disk in the store directory.
    assert!(!data.join("oslo/secrets/sudo-pass.sealed").exists());
    assert!(!data.join("oslo/secrets/lazy-tok.sealed").exists());
}

#[test]
fn secret_builtin_temp_forwards_over_ssh_agent() {
    let _env_lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    oslo_base::secrets::dynamic::clear();
    oslo_base::secrets::agent::stop_local_session();

    let host_dir = tempfile::tempdir().unwrap();
    let prev_data = std::env::var_os("XDG_DATA_HOME");
    let prev_state = std::env::var_os("XDG_STATE_HOME");
    unsafe {
        std::env::set_var("XDG_DATA_HOME", host_dir.path().join("data"));
        std::env::set_var("XDG_STATE_HOME", host_dir.path().join("state"));
    }

    // Set a temporary in-RAM secret and bind a lazy secret in the host shell.
    oslo_base::secrets::dynamic::inject("tmp-ssh-pass", b"ssh-temp-42".to_vec()).unwrap();
    oslo_base::secrets::dynamic::bind(
        "tmp-ssh-cmd",
        vec!["/bin/sh".into(), "-c".into(), "printf 'ssh-lazy-77'".into()],
    )
    .unwrap();

    // Start a read-only forwarded SSH agent (same path `builtin_ssh` uses).
    let sock_dir = tempfile::tempdir().unwrap();
    let agent = AgentGuard::start_at(sock_dir.path().join("ssh.sock"), Policy::default()).unwrap();

    // Remote machine with empty store reads both via `oslo secret get` and `secret get`.
    let remote_dir = tempfile::tempdir().unwrap();
    let bin = env!("CARGO_BIN_EXE_oslo");
    let remote_script = format!(
        r#"
        v1=$("{bin}" secret get tmp-ssh-pass)
        [ "$v1" = "ssh-temp-42" ] || exit 30
        v2=$(secret get tmp-ssh-cmd)
        [ "$v2" = "ssh-lazy-77" ] || exit 31
        "#
    );
    let out = Command::new(bin)
        .args(["-c", &remote_script])
        .env("XDG_DATA_HOME", remote_dir.path().join("data"))
        .env("XDG_STATE_HOME", remote_dir.path().join("state"))
        .env(remote::ENV_SOCK, agent.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "status={:?}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );

    // Unbinding on host immediately revokes remote access.
    assert!(oslo_base::secrets::dynamic::unbind("tmp-ssh-pass"));
    assert!(matches!(
        remote::get_at(agent.path(), "", "tmp-ssh-pass"),
        Err(remote::RemoteError::NotFound)
    ));

    drop(agent);
    oslo_base::secrets::dynamic::clear();
    unsafe {
        match prev_data {
            Some(v) => std::env::set_var("XDG_DATA_HOME", v),
            None => std::env::remove_var("XDG_DATA_HOME"),
        }
        match prev_state {
            Some(v) => std::env::set_var("XDG_STATE_HOME", v),
            None => std::env::remove_var("XDG_STATE_HOME"),
        }
    }
}
