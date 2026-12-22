//! Terminal features selected once before the first prompt.

use std::sync::atomic::{AtomicPtr, Ordering};

/// Return true when a `NO_OSC44XXX` value disables OSC 44xxx support.
pub fn no_osc44xxx_value(val: Option<&str>) -> bool {
    let Some(raw) = val else {
        return false;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    !(trimmed == "0"
        || trimmed.eq_ignore_ascii_case("false")
        || trimmed.eq_ignore_ascii_case("no")
        || trimmed.eq_ignore_ascii_case("off"))
}

/// Return true when `NO_OSC44XXX` is active in the current process environment.
pub fn no_osc44xxx() -> bool {
    no_osc44xxx_value(std::env::var("NO_OSC44XXX").ok().as_deref())
}

/// The semantic protocol used for command lifecycle events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticProtocol {
    None,
    Osc133,
    Vscode633,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Disabled,
    Portable,
    Host,
    Verified,
    OptIn,
}

impl Origin {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Portable => "portable",
            Self::Host => "host",
            Self::Verified => "verified",
            Self::OptIn => "opt-in",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origins {
    pub semantic: Origin,
    pub bracketed_paste: Origin,
    pub kitty_keyboard: Origin,
    pub synchronized_output: Origin,
    pub semantic_clicks: Origin,
    pub legacy_clicks: Origin,
    pub osc99_notifications: Origin,
    pub fallback_notifications: Origin,
}

impl Origins {
    const fn disabled() -> Self {
        Self {
            semantic: Origin::Disabled,
            bracketed_paste: Origin::Disabled,
            kitty_keyboard: Origin::Disabled,
            synchronized_output: Origin::Disabled,
            semantic_clicks: Origin::Disabled,
            legacy_clicks: Origin::Disabled,
            osc99_notifications: Origin::Disabled,
            fallback_notifications: Origin::Disabled,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncOverride {
    Auto,
    On,
    Off,
}

/// Features available for one terminal session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub semantic: SemanticProtocol,
    pub semantic_basic: bool,
    pub semantic_secondary: bool,
    pub semantic_right_prompt: bool,
    pub osc133_cmdline_url: bool,
    pub synchronized_output: bool,
    pub bracketed_paste: bool,
    pub kitty_keyboard: bool,
    pub semantic_clicks: bool,
    pub legacy_clicks: bool,
    pub vscode_rich: bool,
    pub osc1337_user_vars: bool,
    pub osc9_progress: bool,
    pub osc99_notifications: bool,
    pub osc99_unfocused: bool,
    pub ext_layers_44200: bool,
    pub ext_layer_cur_anchor: bool,
    pub ext_canvas_44300: bool,
    pub ext_layer_shaders_44205: bool,
    pub ext_uikit_44600: bool,
    pub origins: Origins,
    sync_override: SyncOverride,
}

impl Capabilities {
    pub const fn disabled() -> Self {
        Self {
            semantic: SemanticProtocol::None,
            semantic_basic: false,
            semantic_secondary: false,
            semantic_right_prompt: false,
            osc133_cmdline_url: false,
            synchronized_output: false,
            bracketed_paste: false,
            kitty_keyboard: false,
            semantic_clicks: false,
            legacy_clicks: false,
            vscode_rich: false,
            osc1337_user_vars: false,
            osc9_progress: false,
            osc99_notifications: false,
            osc99_unfocused: false,
            ext_layers_44200: false,
            ext_layer_cur_anchor: false,
            ext_canvas_44300: false,
            ext_layer_shaders_44205: false,
            ext_uikit_44600: false,
            origins: Origins::disabled(),
            sync_override: SyncOverride::Off,
        }
    }

    /// Conservative features that are safe on an otherwise unknown terminal.
    pub const fn portable() -> Self {
        Self {
            semantic: SemanticProtocol::Osc133,
            semantic_basic: true,
            semantic_secondary: false,
            semantic_right_prompt: false,
            osc133_cmdline_url: false,
            synchronized_output: false,
            bracketed_paste: true,
            kitty_keyboard: false,
            semantic_clicks: false,
            legacy_clicks: false,
            vscode_rich: false,
            osc1337_user_vars: false,
            osc9_progress: false,
            osc99_notifications: false,
            osc99_unfocused: false,
            ext_layers_44200: false,
            ext_layer_cur_anchor: false,
            ext_canvas_44300: false,
            ext_layer_shaders_44205: false,
            ext_uikit_44600: false,
            origins: Origins {
                semantic: Origin::Portable,
                bracketed_paste: Origin::Portable,
                fallback_notifications: Origin::Portable,
                ..Origins::disabled()
            },
            sync_override: SyncOverride::Auto,
        }
    }

    /// Select features guaranteed by an exact host contract.
    pub fn from_environment(term_program: Option<&str>) -> Self {
        let mut capabilities = Self::portable();
        match term_program {
            Some("vscode") => {
                capabilities.semantic = SemanticProtocol::Vscode633;
                capabilities.vscode_rich = true;
                capabilities.origins.semantic = Origin::Host;
            }
            Some("iTerm.app") => {
                capabilities.osc1337_user_vars = true;
                capabilities.osc9_progress = true;
            }
            Some("WezTerm") => {
                capabilities.osc1337_user_vars = true;
            }
            _ => {}
        }
        capabilities
    }

    /// Apply editor features requested explicitly by the user.
    pub fn with_editor_opt_ins(mut self, click_events: Option<&str>) -> Self {
        self.semantic_clicks = click_events == Some("1");
        self.legacy_clicks = click_events == Some("legacy");
        if self.semantic_clicks {
            self.origins.semantic_clicks = Origin::OptIn;
        }
        if self.legacy_clicks {
            self.origins.legacy_clicks = Origin::OptIn;
        }
        self
    }

    /// Apply output and input modes requested explicitly by the user.
    pub fn with_explicit_opt_ins(
        mut self,
        synchronized_output: Option<&str>,
        click_events: Option<&str>,
        semantic_extensions: Option<&str>,
    ) -> Self {
        if let Some(value) = synchronized_output {
            self.synchronized_output = value == "1";
            self.sync_override = if self.synchronized_output {
                self.origins.synchronized_output = Origin::OptIn;
                SyncOverride::On
            } else {
                SyncOverride::Off
            };
        }
        if semantic_extensions == Some("kitty") {
            self.semantic_secondary = true;
            self.osc133_cmdline_url = true;
        }
        self.with_editor_opt_ins(click_events)
    }

    /// Apply features established by bounded negotiation.
    pub fn with_verified(mut self, verified: Verified) -> Self {
        self.semantic_secondary |= verified.semantic_secondary;
        self.semantic_right_prompt |= verified.semantic_right_prompt;
        self.osc133_cmdline_url |= verified.semantic_cmdline_url;
        if verified.synchronized_output && self.sync_override != SyncOverride::Off {
            if !self.synchronized_output {
                self.origins.synchronized_output = Origin::Verified;
            }
            self.synchronized_output = true;
        }
        if verified.kitty_keyboard {
            self.kitty_keyboard = true;
            self.origins.kitty_keyboard = Origin::Verified;
        }
        if verified.semantic_clicks && !self.semantic_clicks {
            self.semantic_clicks = true;
            self.origins.semantic_clicks = Origin::Verified;
        }
        self.osc9_progress |= verified.osc9_progress;
        if verified.osc99_notifications {
            self.osc99_notifications = true;
            self.origins.osc99_notifications = Origin::Verified;
        }
        self.osc99_unfocused |= verified.osc99_unfocused;
        if !no_osc44xxx() {
            self.ext_layers_44200 |= verified.ext_layers_44200;
            self.ext_layer_cur_anchor |= verified.ext_layer_cur_anchor;
            self.ext_canvas_44300 |= verified.ext_canvas_44300;
            self.ext_layer_shaders_44205 |= verified.ext_layer_shaders_44205;
            self.ext_uikit_44600 |= verified.ext_uikit_44600;
        }
        self
    }

    /// Effective `(semantic_clicks, legacy_clicks)` applying `oslo.prompt.clicks`.
    pub fn effective_clicks(&self) -> (bool, bool) {
        use crate::prompt::parts::PromptClickMode;
        match crate::prompt::parts::click_mode() {
            PromptClickMode::Off => (false, false),
            PromptClickMode::Semantic => (true, false),
            PromptClickMode::Legacy => (false, true),
            PromptClickMode::Auto => {
                if self.semantic_clicks || self.legacy_clicks {
                    (self.semantic_clicks, self.legacy_clicks)
                } else if crate::prompt::parts::has_click_handlers() {
                    (false, true)
                } else {
                    (false, false)
                }
            }
        }
    }

    /// Parse `TERM_EXT_OSC` capability pairs (e.g. `44200:1,44300:1,44205:1`).
    pub fn with_ext_osc(mut self, spec: Option<&str>) -> Self {
        let Some(raw) = spec else {
            return self;
        };
        for item in raw.split(',') {
            let trimmed = item.trim();
            let Some((code, ver)) = trimmed.split_once(':') else {
                continue;
            };
            let ok = ver.trim().parse::<u32>().is_ok_and(|v| v >= 1);
            if !ok {
                continue;
            }
            match code.trim() {
                "44200" => {
                    self.ext_layers_44200 = true;
                    self.ext_layer_cur_anchor = true;
                }
                "44300" => self.ext_canvas_44300 = true,
                "44205" => self.ext_layer_shaders_44205 = true,
                "44600" => self.ext_uikit_44600 = true,
                _ => {}
            }
        }
        self
    }

    /// Build a `TERM_EXT_OSC` string from verified layer capabilities for child tools.
    pub fn ext_osc_env_value(self) -> Option<String> {
        if no_osc44xxx() || !self.ext_layers_44200 {
            return None;
        }
        let mut out = String::from("44000:1,44102:1,44200:1,44201:1,44202:1,44203:1");
        if self.ext_canvas_44300 {
            out.push_str(",44300:1");
        }
        if self.ext_layer_shaders_44205 {
            out.push_str(",44205:1");
        }
        if self.ext_uikit_44600 {
            out.push_str(",44600:1");
        }
        Some(out)
    }

    /// Upgrade an existing `TERM_EXT_OSC` value with verified `442xx`/`443xx` entries when absent.
    pub fn merged_ext_osc_env(self, existing: Option<&str>) -> Option<String> {
        if no_osc44xxx() || !self.ext_layers_44200 {
            return None;
        }
        let Some(raw) = existing.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.ext_osc_env_value();
        };
        let has_code = |code: &str| {
            raw.split(',')
                .any(|e| e.trim().split(':').next() == Some(code))
        };
        let mut out = String::from(raw);
        let mut added = false;
        for tok in [
            "44000:1", "44102:1", "44200:1", "44201:1", "44202:1", "44203:1",
        ] {
            let code = tok.split(':').next().unwrap_or("");
            if !has_code(code) {
                out.push(',');
                out.push_str(tok);
                added = true;
            }
        }
        if self.ext_canvas_44300 && !has_code("44300") {
            out.push_str(",44300:1");
            added = true;
        }
        if self.ext_layer_shaders_44205 && !has_code("44205") {
            out.push_str(",44205:1");
            added = true;
        }
        if self.ext_uikit_44600 && !has_code("44600") {
            out.push_str(",44600:1");
            added = true;
        }
        added.then_some(out)
    }

    /// Stable diagnostic data with no environment reads or terminal queries.
    pub const fn summary(self) -> Summary {
        Summary {
            semantic: self.semantic,
            semantic_basic: self.semantic_basic,
            semantic_secondary: self.semantic_secondary,
            semantic_right_prompt: self.semantic_right_prompt,
            semantic_cmdline_url: self.osc133_cmdline_url,
            synchronized_output: self.synchronized_output,
            bracketed_paste: self.bracketed_paste,
            kitty_keyboard_disambiguate: self.kitty_keyboard,
            semantic_clicks: self.semantic_clicks,
            legacy_clicks: self.legacy_clicks,
            vscode_rich: self.vscode_rich,
            osc1337_user_vars: self.osc1337_user_vars,
            osc9_progress: self.osc9_progress,
            osc99_notifications: self.osc99_notifications,
            osc99_unfocused: self.osc99_unfocused,
            ext_layers_44200: self.ext_layers_44200,
            ext_layer_cur_anchor: self.ext_layer_cur_anchor,
            ext_canvas_44300: self.ext_canvas_44300,
            ext_layer_shaders_44205: self.ext_layer_shaders_44205,
            ext_uikit_44600: self.ext_uikit_44600,
            origins: self.origins,
        }
    }
}

impl Default for Capabilities {
    fn default() -> Self {
        Self::portable()
    }
}

/// Results that may only be set by a successful query or verified transport.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Verified {
    pub semantic_secondary: bool,
    pub semantic_right_prompt: bool,
    pub semantic_cmdline_url: bool,
    pub synchronized_output: bool,
    pub kitty_keyboard: bool,
    pub semantic_clicks: bool,
    pub osc9_progress: bool,
    pub osc99_notifications: bool,
    pub osc99_unfocused: bool,
    pub ext_layers_44200: bool,
    pub ext_layer_cur_anchor: bool,
    pub ext_canvas_44300: bool,
    pub ext_layer_shaders_44205: bool,
    pub ext_uikit_44600: bool,
}

/// Read-only view used by tests and future diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub semantic: SemanticProtocol,
    pub semantic_basic: bool,
    pub semantic_secondary: bool,
    pub semantic_right_prompt: bool,
    pub semantic_cmdline_url: bool,
    pub synchronized_output: bool,
    pub bracketed_paste: bool,
    pub kitty_keyboard_disambiguate: bool,
    pub semantic_clicks: bool,
    pub legacy_clicks: bool,
    pub vscode_rich: bool,
    pub osc1337_user_vars: bool,
    pub osc9_progress: bool,
    pub osc99_notifications: bool,
    pub osc99_unfocused: bool,
    pub ext_layers_44200: bool,
    pub ext_layer_cur_anchor: bool,
    pub ext_canvas_44300: bool,
    pub ext_layer_shaders_44205: bool,
    pub ext_uikit_44600: bool,
    pub origins: Origins,
}

/// The session's capabilities, replaceable.
///
/// **It was a `OnceLock`, and once is exactly the problem.** Detection is one bounded exchange with
/// a 100 ms budget, run before the first prompt — and a terminal that misses that window, on a
/// machine busy enough to lose it, left the shell with the degraded answer for the rest of its life.
/// Nothing could ask again: `reset` cannot reach this, because it is the shell's own memory rather
/// than the terminal's state.
///
/// A pointer to a leaked value rather than a lock, so that [`snapshot`] still hands out
/// `&'static Capabilities` and none of its thirty-odd readers change. Re-probing is rare and asked
/// for, so the handful of bytes each one leaks is not a cost worth a lock on the read path.
static SESSION: AtomicPtr<Capabilities> = AtomicPtr::new(std::ptr::null_mut());

/// Install `capabilities` as the session's, replacing whatever was there.
fn install(capabilities: Capabilities) -> &'static Capabilities {
    let leaked: &'static mut Capabilities = Box::leak(Box::new(capabilities));
    SESSION.store(leaked as *mut Capabilities, Ordering::Release);
    leaked
}

/// Forget the session snapshot, so the next read detects again.
///
/// The shell calls this when the terminal has been reset under it: what was true of the old terminal
/// state is no longer known to be true, and a stale "no, this terminal cannot do that" is the answer
/// that never comes right on its own.
pub fn forget() {
    SESSION.store(std::ptr::null_mut(), Ordering::Release);
}

/// Detect host-contract features without installing the session snapshot.
pub fn detect_host() -> Capabilities {
    let click_env = std::env::var("OSLO_CLICK_EVENTS").ok();
    let ext_osc_env = if no_osc44xxx() {
        None
    } else {
        std::env::var("TERM_EXT_OSC").ok()
    };
    let mut caps = Capabilities::from_environment(std::env::var("TERM_PROGRAM").ok().as_deref())
        .with_ext_osc(ext_osc_env.as_deref())
        .with_explicit_opt_ins(
            std::env::var("OSLO_SYNC_OUTPUT").ok().as_deref(),
            click_env.as_deref(),
            std::env::var("OSLO_TERMINAL_EXTENSIONS").ok().as_deref(),
        );
    if std::env::var_os("HEXE_PANE_UUID").is_some() {
        caps.osc133_cmdline_url = true;
    }
    if click_env.is_none()
        && !caps.semantic_clicks
        && !caps.legacy_clicks
        && (std::env::var_os("HEXE_PANE_UUID").is_some()
            || std::env::var_os("KITTY_WINDOW_ID").is_some()
            || matches!(
                std::env::var("TERM_PROGRAM").ok().as_deref(),
                Some("WezTerm" | "ghostty" | "kitty")
            ))
    {
        caps.semantic_clicks = true;
        caps.origins.semantic_clicks = Origin::Host;
    }
    caps
}

/// Install query results before any prompt or editor reads the snapshot.
///
/// **Replaces what is there**, which is what makes a second negotiation mean anything: this is how
/// a re-probe hands its answer back, and the answer is worth having only if it is allowed to differ
/// from the one that was wrong.
pub fn initialize_with_verified(verified: Verified) -> &'static Capabilities {
    install(detect_host().with_verified(verified))
}

/// Return the session snapshot, detecting from the environment if nothing is installed.
pub fn initialize() -> &'static Capabilities {
    let installed = SESSION.load(Ordering::Acquire);
    if !installed.is_null() {
        // SAFETY: only `install` ever stores here, and what it stores is leaked for the process's
        // lifetime, so a non-null pointer is always a live `Capabilities`.
        return unsafe { &*installed };
    }
    install(detect_host())
}

/// Return the immutable session snapshot.
pub fn snapshot() -> &'static Capabilities {
    initialize()
}

/// Update the session snapshot's OSC 44xxx layer flags from the current `TERM_EXT_OSC` env var.
pub fn sync_ext_osc_from_env() -> bool {
    let current = *initialize();
    let mut updated = current;
    updated.ext_layers_44200 = false;
    updated.ext_layer_cur_anchor = false;
    updated.ext_canvas_44300 = false;
    updated.ext_layer_shaders_44205 = false;
    updated.ext_uikit_44600 = false;
    let ext_osc_env = if no_osc44xxx() {
        None
    } else {
        std::env::var("TERM_EXT_OSC").ok()
    };
    let updated = updated.with_ext_osc(ext_osc_env.as_deref());
    if updated == current {
        return false;
    }
    install(updated);
    true
}

/// Return the installed session without performing detection or terminal I/O.
pub fn snapshot_if_initialized() -> Option<&'static Capabilities> {
    let installed = SESSION.load(Ordering::Acquire);
    // SAFETY: as in `initialize` — non-null means a leaked, live `Capabilities`.
    (!installed.is_null()).then(|| unsafe { &*installed })
}

#[cfg(test)]
#[path = "capability/tests.rs"]
mod tests;
