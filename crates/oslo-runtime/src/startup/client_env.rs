//! Syncs attaching-client session variables from `$HEXE_CLIENT_ENV`.

use oslo_shell::env::Environment;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Cached file identity so unchanged polls do only one `stat`.
#[derive(Default)]
pub(super) struct Held {
    path: String,
    stamp: Option<(u64, u64, i64, i64)>,
}

/// Seed the cache and apply any existing snapshot at shell startup.
pub(super) fn install(env: &Arc<Mutex<Environment>>) -> Held {
    let mut held = Held::default();
    refresh(env, &mut held);
    held
}

/// Re-read `$HEXE_CLIENT_ENV` when its metadata changes, returning true if any binding changed.
pub(super) fn refresh(env: &Arc<Mutex<Environment>>, held: &mut Held) -> bool {
    let path = {
        let Ok(guard) = env.try_lock() else {
            return false;
        };
        match guard.get_var("HEXE_CLIENT_ENV") {
            Some(p) if !p.is_empty() => p.to_string(),
            _ => return false,
        }
    };

    let Some(stamp) = file_stamp(Path::new(&path)) else {
        return false;
    };
    if held.path == path && held.stamp == Some(stamp) {
        return false;
    }

    let Ok(contents) = std::fs::read_to_string(&path) else {
        return false;
    };

    let Ok(mut guard) = env.try_lock() else {
        return false;
    };
    held.path = path;
    held.stamp = Some(stamp);
    let (changed, ext_osc_changed) = apply(&mut guard, &contents);
    drop(guard);
    if ext_osc_changed {
        let caps_changed = oslo_ui::term::capability::sync_ext_osc_from_env();
        crate::lua::api::external::clear_cache();
        if caps_changed {
            oslo_ui::prompt::invalidate();
        }
    }
    changed
}

fn file_stamp(path: &Path) -> Option<(u64, u64, i64, i64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino(), meta.mtime(), meta.mtime_nsec()))
}

fn is_valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn apply(env: &mut Environment, contents: &str) -> (bool, bool) {
    let mut changed = false;
    let mut ext_osc_changed = false;
    for raw_line in contents.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if let Some(key) = line.strip_prefix('!') {
            if is_valid_key(key) && (env.get_var(key).is_some() || std::env::var_os(key).is_some())
            {
                env.unset_var(key);
                changed = true;
                if key == "TERM_EXT_OSC" || key == "NO_OSC44XXX" {
                    ext_osc_changed = true;
                }
            }
            continue;
        }
        if let Some((key, val)) = line.split_once('=')
            && is_valid_key(key)
        {
            let same =
                env.get_var(key) == Some(val) && std::env::var(key).ok().as_deref() == Some(val);
            if !same {
                env.set_var(key, val, true);
                changed = true;
                if key == "TERM_EXT_OSC" || key == "NO_OSC44XXX" {
                    ext_osc_changed = true;
                }
            }
        }
    }
    (changed, ext_osc_changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_path(tag: &str) -> std::path::PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "oslo-client-env-test-{}-{}-{n}",
            std::process::id(),
            tag
        ))
    }

    fn write_atomic(path: &Path, content: &str) {
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, content).expect("write tmp");
        std::fs::rename(&tmp, path).expect("rename snapshot");
    }

    #[test]
    fn refresh_skips_without_deadlocking_when_env_is_locked() {
        let path = unique_path("busy");
        let path_str = path.to_string_lossy().into_owned();
        write_atomic(&path, "WAYLAND_DISPLAY=wayland-9\n");

        let env = Arc::new(Mutex::new(Environment::new()));
        let mut held = Held::default();
        {
            let mut guard = env.lock().expect("lock env");
            guard.set_var("HEXE_CLIENT_ENV", &path_str, true);
            assert!(!refresh(&env, &mut held));
        }
        assert!(refresh(&env, &mut held));
        assert_eq!(
            env.lock().expect("lock env").get_var("WAYLAND_DISPLAY"),
            Some("wayland-9")
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn refresh_tracks_atomic_updates_and_preserves_manual_override_when_unchanged() {
        let path = unique_path("sync");
        let path_str = path.to_string_lossy().into_owned();
        write_atomic(
            &path,
            "WAYPIPE_SOCK=/tmp/wp-1.sock\nWAYLAND_DISPLAY=wayland-1\n!SSH_CONNECTION\n",
        );

        let env = Arc::new(Mutex::new(Environment::new()));
        {
            let mut g = env.lock().unwrap();
            g.set_var("HEXE_CLIENT_ENV", &path_str, true);
            g.set_var("SSH_CONNECTION", "stale", true);
        }

        let mut held = install(&env);
        {
            let g = env.lock().unwrap();
            assert_eq!(g.get_var("WAYPIPE_SOCK"), Some("/tmp/wp-1.sock"));
            assert_eq!(g.get_var("WAYLAND_DISPLAY"), Some("wayland-1"));
            assert_eq!(g.get_var("SSH_CONNECTION"), None);
            assert_eq!(
                std::env::var("WAYPIPE_SOCK").ok().as_deref(),
                Some("/tmp/wp-1.sock")
            );
            assert!(std::env::var("SSH_CONNECTION").is_err());
        }

        // Unchanged snapshot does not clobber a manual override.
        env.lock()
            .unwrap()
            .set_var("WAYPIPE_SOCK", "/tmp/manual.sock", true);
        assert!(!refresh(&env, &mut held));
        assert_eq!(
            env.lock().unwrap().get_var("WAYPIPE_SOCK"),
            Some("/tmp/manual.sock")
        );

        // Atomic rewrite simulates reattach from SSH.
        write_atomic(
            &path,
            "WAYPIPE_SOCK=/tmp/wp-2.sock\n!WAYLAND_DISPLAY\nSSH_CONNECTION=10.0.0.1 1 10.0.0.2 22\n",
        );
        assert!(refresh(&env, &mut held));
        {
            let g = env.lock().unwrap();
            assert_eq!(g.get_var("WAYPIPE_SOCK"), Some("/tmp/wp-2.sock"));
            assert_eq!(g.get_var("WAYLAND_DISPLAY"), None);
            assert_eq!(g.get_var("SSH_CONNECTION"), Some("10.0.0.1 1 10.0.0.2 22"));
            assert_eq!(
                std::env::var("WAYPIPE_SOCK").ok().as_deref(),
                Some("/tmp/wp-2.sock")
            );
            assert!(std::env::var("WAYLAND_DISPLAY").is_err());
        }

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn refresh_returns_false_when_var_or_file_missing() {
        let env = Arc::new(Mutex::new(Environment::new()));
        let mut held = Held::default();
        assert!(!refresh(&env, &mut held));

        let missing = unique_path("missing");
        env.lock()
            .unwrap()
            .set_var("HEXE_CLIENT_ENV", &missing.to_string_lossy(), true);
        assert!(!refresh(&env, &mut held));
    }

    #[test]
    fn refresh_toggles_osc44200_capabilities_on_term_ext_osc_change() {
        let path = unique_path("ext-osc");
        let path_str = path.to_string_lossy().into_owned();
        write_atomic(
            &path,
            "TERM_EXT_OSC=44000:1,44200:1,44300:1,44205:1\nWAYLAND_DISPLAY=wayland-7\n",
        );

        let env = Arc::new(Mutex::new(Environment::new()));
        env.lock()
            .unwrap()
            .set_var("HEXE_CLIENT_ENV", &path_str, true);

        let mut held = install(&env);
        assert!(oslo_ui::term::capability::snapshot().ext_layers_44200);
        assert!(oslo_ui::term::capability::snapshot().ext_canvas_44300);
        assert!(oslo_ui::term::capability::snapshot().ext_layer_shaders_44205);

        write_atomic(
            &path,
            "TERM_EXT_OSC=44000:1,44100:1,44101:1,44102:1,44400:1,44401:1\nWAYLAND_DISPLAY=wayland-9\n",
        );
        assert!(refresh(&env, &mut held));
        assert!(!oslo_ui::term::capability::snapshot().ext_layers_44200);
        assert!(!oslo_ui::term::capability::snapshot().ext_canvas_44300);
        assert!(!oslo_ui::term::capability::snapshot().ext_layer_shaders_44205);
        assert_eq!(
            env.lock().unwrap().get_var("WAYLAND_DISPLAY"),
            Some("wayland-9")
        );

        let _ = std::fs::remove_file(&path);
    }
}
