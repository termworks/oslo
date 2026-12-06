//! Running the directory environment, which is the half [`oslo_shell::direnv`] cannot do itself.
//!
//! That module owns the lifecycle — what applies, whether it is allowed, and what to undo on the
//! way out — but running the file needs the Lua engine, which belongs to the read loop and not to a
//! module about directories. So this is where a `.env.lua` is actually run, and where the result is
//! reported.

mod live;
mod report;

use crate::lua::LuaEngine;
use oslo_shell::Environment;
use oslo_shell::direnv::find::Rc;
use oslo_shell::direnv::{self, Direnv, Event};
use std::cell::RefCell;
use std::io::{Read, Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::Path;
use std::sync::Mutex;

thread_local! {
    /// The prompt to put back when the loaded directory environment unloads.
    ///
    /// Thread-local because a Lua value is not `Send` and only the read loop's thread ever touches
    /// a prompt. `Some(None)` is meaningful and different from `None`: it says there was no prompt
    /// function before, so unloading must *remove* the directory's rather than leave it behind.
    static PREVIOUS_PROMPT: RefCell<Option<Option<oslo_base::value::Value>>> =
        const { RefCell::new(None) };

    /// What each abbreviation the loaded directory touched was before it did.
    ///
    /// `None` against a name means the shell had no such abbreviation and leaving removes it;
    /// `Some` means the directory redefined one and leaving puts the old expansion back.
    ///
    /// Here rather than in `direnv` for the same reason the prompt is: `oslo.abbr` is a *Lua*
    /// table, and it is read after the file has run rather than watched — a module about
    /// directories has no business holding either.
    static PREVIOUS_ABBR: RefCell<Vec<(String, Option<oslo_ui::abbr::Abbreviation>)>> =
        const { RefCell::new(Vec::new()) };
}

/// Apply whatever the `.env.lua` just assigned to `oslo.abbr`, and record what to put back.
///
/// **Read after the file rather than watched during it.** `oslo.abbr` is an ordinary Lua table that
/// a config assigns into; nothing in the shell notices the assignment, which is why setting one in
/// a `.env.lua` used to do nothing at all — the config reader had run once, at startup, and was
/// never going to run again.
fn take_abbreviations(lua: &LuaEngine) {
    let mut problems = Vec::new();
    let defined = oslo_ui::settings::from_lua::abbreviations(&lua.oslo_table(), &mut problems);
    for problem in &problems {
        oslo_base::messages::warn("direnv", problem);
    }
    let mut previous = Vec::new();
    for (name, expansion, anywhere) in defined {
        let placement = match anywhere {
            true => oslo_ui::abbr::Placement::Anywhere,
            false => oslo_ui::abbr::Placement::Command,
        };
        let was = oslo_ui::abbr::definition_of(&name);
        // Unchanged is not touched: a directory that names an abbreviation the shell already had,
        // with the same expansion, has added nothing and must take nothing away on the way out.
        if was
            .as_ref()
            .is_some_and(|had| had.expansion == expansion && had.placement == placement)
        {
            continue;
        }
        oslo_ui::abbr::add(&name, &expansion, placement);
        previous.push((name, was));
    }
    PREVIOUS_ABBR.with(|slot| *slot.borrow_mut() = previous);
}

/// Put back every abbreviation the loaded directory touched.
fn give_abbreviations_back() {
    for (name, was) in PREVIOUS_ABBR.with(|slot| slot.borrow_mut().split_off(0)) {
        match was {
            Some(had) => oslo_ui::abbr::add(&name, &had.expansion, had.placement),
            None => {
                oslo_ui::abbr::remove(&name);
            }
        }
    }
}

/// Give an interactive shell its directory environment.
///
/// Interactive only, and that is the same rule the tracking store follows: a script's environment
/// comes from whoever ran it, and a file sitting in the working directory quietly changing it would
/// make scripts behave differently depending on where they were invoked from.
pub(super) fn start() {
    direnv::install(Direnv::new(
        std::env::var("XDG_DATA_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    ));
}

/// Bring the environment into line with `dir`, running whatever needs running, and report.
///
/// The rc file's own output is captured and printed *under* the line naming the file, rather than
/// being left to land above a summary that does not mention it. On a noisy file that is the
/// difference between eight loose `command not found` lines and one labelled block.
pub(super) fn arrive(env: &Mutex<Environment>, lua: &LuaEngine, dir: &Path) {
    // The `oslo.feature.when` and `oslo.command.when` predicates have already been re-decided for
    // this directory by `arrival::arrive`, which calls them before this — see `arrival::decide` for
    // why they live outside the feature wall rather than here.
    let mut said = String::new();
    // The prompt as it was before the directory that is loading got to touch it. Recorded at load
    // time and put back at unload time, which is the same record-and-restore shape the variables
    // use — it lives here rather than in `direnv` because a Lua value is not something a module
    // about directories should be holding.
    let mut base_prompt: Option<Option<oslo_base::value::Value>> = None;
    let events = direnv::with(|state| {
        state.arrive(
            env,
            dir,
            &mut |rc| {
                base_prompt = Some(lua.prompt_handler());
                let (outcome, output) = capturing(|| source_lua(lua, rc));
                said.push_str(&output);
                // After the file, because `oslo.abbr` is a table it assigns into rather than a
                // call the shell can watch. Applied even when the file failed half way, on the
                // same grounds the variable diff is taken regardless: what ran, ran.
                take_abbreviations(lua);
                outcome
            },
            &mut || {
                // **The file's own callbacks first, then the prompt.** A callback that installed
                // the prompt should see it while taking it down, and both run here — before
                // `Direnv::unload` takes the environment lock — which is what gives them the whole
                // API rather than the handful of calls that do not reach the shell.
                crate::lua::api::direnv::run_unload();
                give_abbreviations_back();
                if let Some(previous) = PREVIOUS_PROMPT.with(|slot| slot.borrow_mut().take()) {
                    lua.restore_prompt(previous);
                }
            },
        )
    });
    if let Some(base) = base_prompt {
        PREVIOUS_PROMPT.with(|slot| *slot.borrow_mut() = Some(base));
    }
    // After the whole arrival, for the reason `PREVIOUS_PROMPT` is written here rather than inside
    // the load: the unload half runs *during* `arrive`, so anything the incoming file registered
    // must not be visible to it.
    crate::lua::api::direnv::promote_unload();
    for event in events.unwrap_or_default() {
        match &event {
            Event::Loaded { owner, .. } => {
                oslo_ui::edit::events::Tracker::emit_direnv("loaded", &owner.to_string_lossy());
            }
            Event::Unloaded { owner } => {
                oslo_ui::edit::events::Tracker::emit_direnv("unloaded", &owner.to_string_lossy());
            }
            Event::Failed { path, .. } => {
                oslo_ui::edit::events::Tracker::emit_direnv("failed", &path.to_string_lossy());
            }
            Event::Blocked { path, .. } => {
                oslo_ui::edit::events::Tracker::emit_direnv("blocked", &path.to_string_lossy());
            }
            Event::Denied { path, .. } => {
                oslo_ui::edit::events::Tracker::emit_direnv("denied", &path.to_string_lossy());
            }
        }
        report::event(&event);
        // The detail belongs under the failure it explains, and nowhere else — a successful load
        // that printed nothing should not be followed by an empty block.
        if matches!(event, Event::Failed { .. }) && !said.trim().is_empty() {
            report::detail(&said);
            said.clear();
        }
    }
    // Output from a file that did not fail is still the file's, and still worth showing: an
    // file that prints a warning and succeeds has said something the user chose to say.
    if !said.trim().is_empty() {
        report::detail(&said);
    }
}

/// Run `f` with stdout and stderr redirected, and hand back what it wrote *and has not shown*.
///
/// A temporary file rather than a pipe, deliberately: a pipe has a fixed capacity and nothing is
/// draining it while the rc file runs, so a file chatty enough to fill it would block forever
/// on its own output. A file has no such limit and the whole thing is read once at the end.
///
/// **Read once at the end is not enough for a rc file that takes a minute.** `use flake` against a
/// cold store fetches and builds, saying so the whole way, and every word of that went into a file
/// nobody was reading — so the shell printed nothing until it was over and a long build was
/// indistinguishable from a hang. [`live`] tails the same file while `f` runs and puts what has
/// arrived on the real terminal; what it showed is subtracted here, so nothing is printed twice.
/// Nothing is shown at all for a file that finishes quickly.
///
/// Both descriptors are restored whatever happens, including when the evaluator panics, because
/// leaving the shell's stdout pointing at a deleted temp file would silently swallow everything
/// typed afterwards.
fn capturing<T>(f: impl FnOnce() -> T) -> (T, String) {
    let _ = std::io::stdout().flush();
    let Ok(mut scratch) = tempfile::tempfile() else {
        return (f(), String::new());
    };
    let out = std::io::stdout().as_raw_fd();
    let err = std::io::stderr().as_raw_fd();
    let (Ok(saved_out), Ok(saved_err)) = (nix::unistd::dup(out), nix::unistd::dup(err)) else {
        return (f(), String::new());
    };
    // Both measured before the redirect: afterwards stdout is the scratch file, which is not a
    // terminal and has no width. A shell whose output is piped shows no progress — there is nobody
    // watching it arrive, and it would land in the middle of somebody's data.
    let watching = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let columns = oslo_ui::dropdown::width::terminal_cols();
    let _ = nix::unistd::dup2(scratch.as_raw_fd(), out);
    let _ = nix::unistd::dup2(scratch.as_raw_fd(), err);
    // **Told to the panic hook, because the `catch_unwind` below never returns.** The release
    // profile is `panic = "abort"`, so a panic anywhere in `f` skipped the restore at the bottom of
    // this function and wrote its message into a scratch file that is already unlinked: an
    // interactive shell died on a `cd` with nothing at all on the terminal. The hook puts these
    // back first, so the message lands somewhere a person can read it.
    oslo_ui::term::rescue::holding(out, saved_out);
    oslo_ui::term::rescue::holding(err, saved_err);
    let live = watching.then(|| live::Live::start(&scratch, saved_out, columns));

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));

    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    // Before the saved descriptors are reclaimed below, because the tail writes to one of them.
    let shown = live.map_or(0, live::Live::stop);
    // Reclaimed as owned so the duplicates are closed rather than leaked: this runs on every `cd`,
    // and a descriptor per directory change would exhaust the table in an afternoon.
    let saved_out = unsafe { std::os::fd::OwnedFd::from_raw_fd(saved_out) };
    let saved_err = unsafe { std::os::fd::OwnedFd::from_raw_fd(saved_err) };
    let _ = nix::unistd::dup2(saved_out.as_raw_fd(), out);
    let _ = nix::unistd::dup2(saved_err.as_raw_fd(), err);
    // Put back the ordinary way, so the hook has nothing left to do — and, more to the point, no
    // stale descriptor number to dup2 over a later redirect.
    oslo_ui::term::rescue::released(out);
    oslo_ui::term::rescue::released(err);

    let mut said = String::new();
    let _ = scratch.seek(std::io::SeekFrom::Start(0));
    let _ = scratch.read_to_string(&mut said);
    // Only what the tail did not already put on screen. The boundary is a `\n` it counted, so it
    // lands on a character boundary; the check is there because a lossy decode of invalid UTF-8
    // could have moved it, and printing the lot twice beats slicing a string in half.
    let said = match said.is_char_boundary(shown) {
        true => said.split_off(shown),
        false => said,
    };

    match outcome {
        Ok(value) => (value, said),
        Err(panic) => {
            // Restored first, so the panic message is visible rather than written into the scratch
            // file nobody will read.
            std::panic::resume_unwind(panic)
        }
    }
}

/// Run an `.env.lua`, which may set more than variables.
///
/// **The working directory is the file's own, as direnv does it too.** It was not, and
/// that was a real bug rather than an inconsistency: a `.env.lua` one directory up saying
/// `oslo.env.path_add("./bin")`, entered as `cd ~/proj/app/src`, resolved `./bin` against
/// `app/src` — so it put a directory that does not exist onto `$PATH`, silently, and left it there
/// for as long as you stood in the project. Every relative path in the file had the same problem,
/// and which answer you got depended on how deep you happened to walk in.
///
/// Restored afterwards whatever happens, panic included: a
/// shell left standing in a directory the user did not walk into is a far worse outcome than a
/// directory environment that failed.
fn source_lua(lua: &LuaEngine, rc: &Rc) -> Result<(), String> {
    let source = std::fs::read_to_string(&rc.path).map_err(|e| e.to_string())?;
    let Some(home) = rc.path.parent().map(Path::to_path_buf) else {
        return Err("the file has no directory".to_string());
    };
    // **`oslo.mark()` inside one of these means the file's directory, not the shell's.** A
    // `.env.lua` governs everything below it, so walking straight into `app/src/deep` runs
    // `app/.env.lua` with the shell three levels down — and a mark that took the shell's word for
    // it would name `deep` after the project. Dropped on the way out, raise or no raise.
    //
    // It is also what `oslo.direnv.dir()` answers with, so the file can name its own directory
    // rather than inferring it from a working directory that used to be somewhere else entirely.
    let _loading = crate::lua::api::mark::Loading::directory(&home);

    let came_from = std::env::current_dir().ok();
    std::env::set_current_dir(&home).map_err(|e| e.to_string())?;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        lua.eval_as(&source, &rc.path.to_string_lossy())
            .map_err(|e| e.to_string())
    }));
    if let Some(back) = came_from {
        let _ = std::env::set_current_dir(back);
    }
    match outcome {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}
