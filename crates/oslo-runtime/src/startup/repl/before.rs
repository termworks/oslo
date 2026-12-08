//! Everything the shell does between one command ending and the next prompt being drawn.
//!
//! Six phases, and what they have in common is that none of them is about the line you are about
//! to type: they reconcile the session with whatever changed while it was busy. The directory it
//! is standing in, the macros another window edited, the universal variables another window set,
//! what this shell publishes about itself, and the two hooks a prompt integration hangs off.
//!
//! **They are here rather than in the loop because they are one thing.** Each is cheap when nothing
//! has changed — a comparison, two `stat`s, one `stat`, a relaxed load — and the reason they can
//! afford to run before *every* prompt is that the common answer is "nothing to do". Read together
//! that is obvious; read spread through the loop it looks like six unrelated costs.

use super::super::{arrival, client_env, integration, stored, timing};
use crate::lua::LuaEngine;
use crate::lua::api::hooks;
use oslo_shell::Environment;
use std::sync::{Arc, Mutex};

/// Shared live-refresh caches polled at prompt, pre-command, and idle wakes.
pub(super) struct SyncState {
    pub(super) macros: Arc<Mutex<stored::Held>>,
    pub(super) client_env: Arc<Mutex<client_env::Held>>,
}

impl SyncState {
    pub(super) fn install(env: &Arc<Mutex<Environment>>) -> Self {
        Self {
            macros: Arc::new(Mutex::new(stored::install(env))),
            client_env: Arc::new(Mutex::new(client_env::install(env))),
        }
    }

    pub(super) fn refresh_for_command(&self, env: &Arc<Mutex<Environment>>) {
        if let Ok(mut held) = self.macros.lock() {
            stored::refresh(env, &mut held);
        }
        if let Ok(mut held) = self.client_env.lock() {
            client_env::refresh(env, &mut held);
        }
    }
}

/// Bring the session up to date, then let a config draw what it wants to.
///
/// `settled` is the directory the shell last reconciled against, and is updated in place.
pub(super) fn each_prompt(
    env: &Arc<Mutex<Environment>>,
    lua: &LuaEngine,
    sync: &SyncState,
    settled: &mut String,
    last_status: i32,
) {
    // Startup held echo off so a late query reply was not printed; the editor owns
    // the terminal from here.
    oslo_ui::term::query::release_echo();

    // **Wherever the shell got here from, the prompt is the moment it has to be true.**
    //
    // The directory environment used to be reconciled in one place only: after a command line
    // whose start and end directories differed. That misses every other way of moving — a key
    // binding that jumps, a Lua hook, a `cd` in a sourced file, anything that does not straddle a
    // whole command — and what is left behind is not nothing. It is the previous project's
    // `$PATH`, its exported variables and its aliases, in a shell standing somewhere else. An
    // alias like `_b` then still builds the repository you walked out of, and the only cure was a
    // `cd` round trip to force the check to run.
    //
    // Comparing against the directory last *settled* rather than against where the last command
    // happened to start makes the route irrelevant. `arrive` itself is cheap when nothing has
    // changed, and this only calls it when the directory actually differs.
    timing::phase("direnv", || {
        let here = super::current_directory();
        if here != *settled {
            oslo_ui::edit::events::Tracker::emit_cd(&here, in_git_repo(&here));
            arrival::arrive(env, lua, std::path::Path::new(&here));
            *settled = here;
        }
    });

    timing::phase("macros", || {
        if let Ok(mut held) = sync.macros.lock()
            && stored::refresh(env, &mut held)
        {
            oslo_ui::edit::events::Tracker::emit_sync("macros");
        }
    });

    timing::phase("client-env", || {
        if let Ok(mut held) = sync.client_env.lock()
            && client_env::refresh(env, &mut held)
        {
            oslo_ui::edit::events::Tracker::emit_sync("client-env");
        }
    });

    #[cfg(feature = "universal")]
    timing::phase("universal", || {
        if let Ok(mut env) = env.lock()
            && !oslo_shell::env::universal::sync_into(&mut env).is_empty()
        {
            oslo_ui::edit::events::Tracker::emit_sync("universal");
        }
    });

    // What the shell says about itself: the terminal's size, and — only while serving — the
    // control socket's fallback copy of the environment. See `session::publish`.
    timing::phase("publish", || super::session::publish(env));

    // A prompt is about to be drawn. This is bash's `PROMPT_COMMAND` and zsh's `precmd`, and the
    // hook a prompt integration written in Lua needs — the shell-side one already exists as
    // `$PROMPT_COMMAND` below.
    timing::phase("pre-prompt", || {
        lua.fire_at(hooks::at::PRE_PROMPT, Vec::new())
    });

    // `$PROMPT_COMMAND` runs before every prompt. It is the other half of the DEBUG trap —
    // together they are bash's preexec/precmd pair, and every integration written for bash is
    // built on the two of them: starship redraws `PS1` here, hexe reports the command that just
    // finished. Fired before the line is read rather than after a command, so it also runs for the
    // first prompt of the session, which is where a prompt integration draws itself.
    timing::phase("prompt-command", || {
        integration::prompt_command(env, last_status)
    });

    if oslo_ui::edit::events::enabled() {
        if let Ok(guard) = env.lock() {
            let is_root = nix::unistd::Uid::effective().is_root();
            let ctx = oslo_ui::edit::semantic::detect_env_context(is_root, |k| guard.get_var(k));
            oslo_ui::edit::events::Tracker::emit_env_context(&ctx);
        }
        let (running, stopped) = oslo_shell::exec::job::with_jobs(|table| {
            let mut r = 0usize;
            let mut s = 0usize;
            for job in table.jobs() {
                match job.state {
                    oslo_shell::exec::job::JobState::Running => r += 1,
                    oslo_shell::exec::job::JobState::Stopped => s += 1,
                    _ => {}
                }
            }
            (r, s)
        });
        oslo_ui::edit::events::Tracker::emit_jobs(running, stopped);
    }
}

fn in_git_repo(dir: &str) -> bool {
    let mut cur = Some(std::path::Path::new(dir));
    for _ in 0..8 {
        let Some(p) = cur else { break };
        if p.join(".git").exists() {
            return true;
        }
        cur = p.parent();
    }
    false
}
