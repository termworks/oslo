//! Prompt layer chrome (`OSC 44200`, `44201`, `44205`, `44300`) for interactive editing.

use crate::edit::layout::Placed;
use crate::term::capability::{self, Capabilities};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

static SLOT_GEN: AtomicU64 = AtomicU64::new(1);

/// Layer mode for the interactive prompt card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromptLayerMode {
    #[default]
    Auto,
    On,
    Off,
}

/// Explicit opt-in overrides for `OSC 44600` (from `layer.uikit = { ... }`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PromptUikitOverrides {
    pub role: String,
    pub decor: String,
    pub bg: String,
    pub panel_a: Option<u8>,
    pub blur: Option<u8>,
    pub border: String,
    pub border_a: Option<u8>,
    pub border_w: Option<u8>,
    pub radius: Option<u8>,
    pub pad_x: Option<u8>,
    pub pad_y: Option<u8>,
    pub shadow: Option<u8>,
    pub shadow_a: Option<u8>,
}

impl PromptUikitOverrides {
    fn merge_defaults(&self, defaults: &Self) -> Self {
        Self {
            role: pick_str(&self.role, &defaults.role),
            decor: pick_str(&self.decor, &defaults.decor),
            bg: pick_str(&self.bg, &defaults.bg),
            panel_a: self.panel_a.or(defaults.panel_a),
            blur: self.blur.or(defaults.blur),
            border: pick_str(&self.border, &defaults.border),
            border_a: self.border_a.or(defaults.border_a),
            border_w: self.border_w.or(defaults.border_w),
            radius: self.radius.or(defaults.radius),
            pad_x: self.pad_x.or(defaults.pad_x),
            pad_y: self.pad_y.or(defaults.pad_y),
            shadow: self.shadow.or(defaults.shadow),
            shadow_a: self.shadow_a.or(defaults.shadow_a),
        }
    }
}

/// Visual chrome fields for a prompt layer card.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PromptLayerChrome {
    pub enabled: bool,
    pub mode: String,
    pub width: String,
    pub z: Option<i16>,
    pub panel_bg: String,
    pub panel_bg2: String,
    pub panel_grad: String,
    pub panel_a: Option<u8>,
    pub backdrop_blur: Option<u8>,
    pub border: String,
    pub border_a: Option<u8>,
    pub border_w: Option<u8>,
    pub radius: Option<u8>,
    pub pad_x: Option<u8>,
    pub pad_y: Option<u8>,
    pub shadow: String,
    pub shadow_a: Option<u8>,
    pub shadow_x: Option<i8>,
    pub shadow_y: Option<i8>,
    pub shadow_blur: Option<u8>,
    pub shader: String,
    pub uikit: PromptUikitOverrides,
}

impl PromptLayerChrome {
    fn is_overlay(&self) -> bool {
        self.mode.eq_ignore_ascii_case("overlay")
    }

    fn merge_defaults(&self, defaults: &Self) -> Self {
        Self {
            enabled: self.enabled || defaults.enabled,
            mode: pick_str(&self.mode, &defaults.mode),
            width: pick_str(&self.width, &defaults.width),
            z: self.z.or(defaults.z),
            panel_bg: pick_str(&self.panel_bg, &defaults.panel_bg),
            panel_bg2: pick_str(&self.panel_bg2, &defaults.panel_bg2),
            panel_grad: pick_str(&self.panel_grad, &defaults.panel_grad),
            panel_a: self.panel_a.or(defaults.panel_a),
            backdrop_blur: self.backdrop_blur.or(defaults.backdrop_blur),
            border: pick_str(&self.border, &defaults.border),
            border_a: self.border_a.or(defaults.border_a),
            border_w: self.border_w.or(defaults.border_w),
            radius: self.radius.or(defaults.radius),
            pad_x: self.pad_x.or(defaults.pad_x),
            pad_y: self.pad_y.or(defaults.pad_y),
            shadow: pick_str(&self.shadow, &defaults.shadow),
            shadow_a: self.shadow_a.or(defaults.shadow_a),
            shadow_x: self.shadow_x.or(defaults.shadow_x),
            shadow_y: self.shadow_y.or(defaults.shadow_y),
            shadow_blur: self.shadow_blur.or(defaults.shadow_blur),
            shader: pick_str(&self.shader, &defaults.shader),
            uikit: self.uikit.merge_defaults(&defaults.uikit),
        }
    }
}

fn pick_str(primary: &str, fallback: &str) -> String {
    if !primary.is_empty() {
        primary.to_string()
    } else {
        fallback.to_string()
    }
}

/// Pill badge attached to a prompt layer via `OSC 44300`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PromptPillChrome {
    pub col: usize,
    pub len: usize,
    pub bg: String,
    pub alpha: u8,
    pub radius: u8,
    pub pad_x: u8,
    pub pad_y: u8,
    pub border: String,
    pub border_a: u8,
    pub border_w: u8,
}

/// Layer chrome and pill badges reported for one prompt slot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PromptSlotMeta {
    pub layer: Option<PromptLayerChrome>,
    pub pills: Vec<PromptPillChrome>,
}

#[derive(Default)]
struct Store {
    mode: PromptLayerMode,
    defaults: Option<PromptLayerChrome>,
    left: Option<PromptSlotMeta>,
    right: Option<PromptSlotMeta>,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(Store::default()))
}

/// Configure prompt layer mode and default chrome from `oslo.prompt.layer`.
pub fn set_config(mode: PromptLayerMode, defaults: Option<PromptLayerChrome>) {
    if let Ok(mut guard) = store().lock()
        && (guard.mode != mode || guard.defaults != defaults)
    {
        guard.mode = mode;
        guard.defaults = defaults;
        SLOT_GEN.fetch_add(1, Ordering::Release);
    }
}

/// Publish layer metadata produced by an external prompt renderer for `slot`.
pub fn publish_slot(slot: &str, meta: Option<PromptSlotMeta>) {
    if let Ok(mut guard) = store().lock() {
        let changed = match slot {
            "prompt.left" | "left" if guard.left != meta => {
                guard.left = meta;
                true
            }
            "prompt.right" | "right" if guard.right != meta => {
                guard.right = meta;
                true
            }
            _ => false,
        };
        if changed {
            SLOT_GEN.fetch_add(1, Ordering::Release);
        }
    }
}

/// Monotonic generation bumped whenever prompt layer/pill metadata changes.
pub fn slot_generation() -> u64 {
    SLOT_GEN.load(Ordering::Acquire)
}

/// Clear published slot metadata (used in tests and on reset).
pub fn clear_slots() {
    if let Ok(mut guard) = store().lock()
        && (guard.left.is_some() || guard.right.is_some())
    {
        guard.left = None;
        guard.right = None;
        SLOT_GEN.fetch_add(1, Ordering::Release);
    }
}

fn resolve_left(caps: &Capabilities) -> Option<(PromptLayerChrome, Vec<PromptPillChrome>)> {
    if capability::no_osc44xxx() {
        return None;
    }
    if crate::prompt::parts::frame_margins() {
        // Under hexe in `modern` mode, hexe stages the unified `hexe.prompt.*` glass popover.
        return None;
    }
    let guard = store().lock().ok()?;
    if guard.mode == PromptLayerMode::Off {
        return None;
    }
    if guard.mode == PromptLayerMode::Auto && !caps.ext_layers_44200 {
        return None;
    }
    let slot = guard.left.as_ref();
    let mut chrome = match (slot.and_then(|s| s.layer.as_ref()), guard.defaults.as_ref()) {
        (Some(c), Some(d)) if c.enabled => c.merge_defaults(d),
        (Some(c), None) if c.enabled => c.clone(),
        (None, Some(d)) if d.enabled => d.clone(),
        _ => return None,
    };
    if crate::prompt::parts::style() == crate::prompt::parts::PromptStyle::Modern {
        if chrome.uikit.role.is_empty() {
            chrome.uikit.role = "prompt".to_string();
        }
        chrome.width = "full".to_string();
        chrome.pad_x = chrome.pad_x.or(Some(10));
        chrome.pad_y = chrome.pad_y.or(Some(5));
    }
    let pills = slot.map(|s| s.pills.clone()).unwrap_or_default();
    Some((chrome, pills))
}

fn resolve_right_overlay(
    caps: &Capabilities,
) -> Option<(PromptLayerChrome, Vec<PromptPillChrome>)> {
    if capability::no_osc44xxx() {
        return None;
    }
    if crate::prompt::parts::style() == crate::prompt::parts::PromptStyle::Modern {
        return None;
    }
    let guard = store().lock().ok()?;
    if guard.mode == PromptLayerMode::Off {
        return None;
    }
    if guard.mode == PromptLayerMode::Auto && !caps.ext_layers_44200 {
        return None;
    }
    let slot = guard.right.as_ref()?;
    let chrome = slot.layer.as_ref()?;
    if !chrome.enabled || !chrome.is_overlay() {
        return None;
    }
    Some((chrome.clone(), slot.pills.clone()))
}

/// Whether `prompt.right` is rendered onto its own overlay layer instead of Layer 0.
pub fn right_overlay_active() -> bool {
    let caps = capability::snapshot();
    resolve_right_overlay(caps).is_some()
}

/// Differential `OSC 44200`/`44201`/`44205`/`44300` emitter for one editing line.
#[derive(Debug, Default)]
pub struct PromptLayerEmitter {
    left_active: bool,
    left_box_active: bool,
    right_active: bool,
    left_uikit: bool,
    left_box_uikit: bool,
    right_uikit: bool,
    cached_slot_gen: u64,
    cached_caps_key: u8,
    cached_left: Option<(PromptLayerChrome, Vec<PromptPillChrome>)>,
    cached_right: Option<(PromptLayerChrome, Vec<PromptPillChrome>)>,
    last_left_cfg: String,
    last_left_uikit: String,
    last_left_box_cfg: String,
    last_left_shader: String,
    last_left_pills: String,
    last_left_pill_count: usize,
    last_right_cfg: String,
    last_right_uikit: String,
    last_right_text: String,
}

impl PromptLayerEmitter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build differential layer OSC sequences for the current prompt frame.
    pub fn sync_frame(
        &mut self,
        placed: &Placed,
        cols: usize,
        lead: usize,
        prompt_text: &str,
        right_text: &str,
        focused: bool,
    ) -> String {
        let caps = capability::snapshot();
        let slot_gen = SLOT_GEN.load(Ordering::Acquire);
        let caps_key = u8::from(caps.ext_layers_44200)
            | (u8::from(caps.ext_uikit_44600) << 1)
            | (u8::from(capability::no_osc44xxx()) << 2);
        if self.cached_slot_gen != slot_gen || self.cached_caps_key != caps_key {
            self.cached_left = resolve_left(caps);
            self.cached_right = resolve_right_overlay(caps);
            self.cached_slot_gen = slot_gen;
            self.cached_caps_key = caps_key;
        }
        let left = self.cached_left.take();
        let right = self.cached_right.take();
        let out = self.sync_with_resolved(
            caps,
            placed,
            cols,
            lead,
            prompt_text,
            right_text,
            focused,
            left.as_ref(),
            right.as_ref(),
        );
        self.cached_left = left;
        self.cached_right = right;
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_with_resolved(
        &mut self,
        caps: &Capabilities,
        placed: &Placed,
        cols: usize,
        lead: usize,
        prompt_text: &str,
        right_text: &str,
        _focused: bool,
        left: Option<&(PromptLayerChrome, Vec<PromptPillChrome>)>,
        right: Option<&(PromptLayerChrome, Vec<PromptPillChrome>)>,
    ) -> String {
        let mut out = String::new();
        let content_rows = placed.rows.saturating_sub(lead).max(1);
        let offset_up = placed.cursor_row.saturating_sub(lead);
        let (prompt_w, prompt_rows) = prompt_content_dims(prompt_text);

        if let Some((chrome, pills)) = left {
            let outer_z = chrome.z.unwrap_or(-18);
            let inner_z = chrome.z.map_or(-14, |z| (z + 2).min(-1));
            let outer_w = cols.max(1);
            if !self.left_active {
                let _ = write!(
                    out,
                    "\x1b]44200;alloc;name=oslo.prompt;z={outer_z};pin=0;quiet=1\x1b\\"
                );
                self.left_active = true;
                self.last_left_cfg.clear();
                self.last_left_shader.clear();
            }
            let cfg = build_cfg(
                "oslo.prompt",
                outer_z,
                false,
                0,
                offset_up,
                outer_w,
                content_rows,
                chrome,
                false,
                caps.ext_uikit_44600,
            );
            let cfg_changed = cfg != self.last_left_cfg;
            if cfg_changed {
                let _ = write!(out, "\x1b]44200;cfg;{cfg}\x1b\\");
                self.last_left_cfg = cfg;
            }
            if caps.ext_uikit_44600 {
                let uk = build_uikit_set(
                    "oslo.prompt",
                    "prompt",
                    "oslo.prompt",
                    outer_z,
                    &chrome.uikit,
                );
                if cfg_changed || !self.left_uikit || uk != self.last_left_uikit {
                    let _ = write!(out, "\x1b]44600;{uk}\x1b\\");
                    self.last_left_uikit = uk;
                    self.left_uikit = true;
                }
            }
            if caps.ext_layer_shaders_44205 && chrome.shader != self.last_left_shader {
                if chrome.shader.is_empty() {
                    out.push_str("\x1b]44205;clear;layer=oslo.prompt\x1b\\");
                } else {
                    let _ = write!(
                        out,
                        "\x1b]44205;set;layer=oslo.prompt;path={}\x1b\\",
                        chrome.shader
                    );
                }
                self.last_left_shader = chrome.shader.clone();
            }

            if prompt_w > 0
                && crate::prompt::parts::style() != crate::prompt::parts::PromptStyle::Modern
            {
                let left_w = prompt_w.clamp(1, outer_w);
                let left_h = prompt_rows.clamp(1, content_rows);
                if !self.left_box_active {
                    let _ = write!(
                        out,
                        "\x1b]44200;alloc;name=oslo.prompt.left;z={inner_z};pin=0;quiet=1\x1b\\"
                    );
                    self.left_box_active = true;
                    self.last_left_box_cfg.clear();
                    self.last_left_pills.clear();
                }
                let lcfg = build_cfg(
                    "oslo.prompt.left",
                    inner_z,
                    false,
                    0,
                    offset_up,
                    left_w,
                    left_h,
                    chrome,
                    true,
                    caps.ext_uikit_44600,
                );
                let lcfg_changed = lcfg != self.last_left_box_cfg;
                if lcfg_changed {
                    let _ = write!(out, "\x1b]44200;cfg;{lcfg}\x1b\\");
                    self.last_left_box_cfg = lcfg;
                }
                if caps.ext_uikit_44600 && (lcfg_changed || !self.left_box_uikit) {
                    let _ = write!(
                        out,
                        "\x1b]44600;set;id=oslo.prompt.left;role=prompt_left;layer=oslo.prompt.left;z={inner_z};state=focused\x1b\\"
                    );
                    self.left_box_uikit = true;
                }
                if caps.ext_canvas_44300 {
                    let pill_seq = build_pills("oslo.prompt.left", "op_", pills);
                    if pill_seq != self.last_left_pills {
                        for i in 0..self.last_left_pill_count {
                            let _ = write!(out, "\x1b]44300;del;id=op_{i}\x1b\\");
                        }
                        out.push_str(&pill_seq);
                        self.last_left_pills = pill_seq;
                        self.last_left_pill_count = pills.len();
                    }
                }
            } else if self.left_box_active {
                self.free_left_box(&mut out);
            }
        } else if self.left_active || self.left_box_active {
            self.free_left(&mut out);
        }

        let right_w = crate::prompt::printed_width(right_text);
        if let Some((chrome, _pills)) = right.filter(|_| right_w > 0 && cols > right_w + 1) {
            let z = chrome.z.unwrap_or(15);
            let rx = cols.saturating_sub(right_w);
            if !self.right_active {
                let _ = write!(
                    out,
                    "\x1b]44200;alloc;name=oslo.prompt.right;z={z};pin=0;quiet=1\x1b\\"
                );
                self.right_active = true;
                self.last_right_cfg.clear();
                self.last_right_text.clear();
            }
            let cfg = build_cfg(
                "oslo.prompt.right",
                z,
                true,
                rx,
                offset_up,
                right_w,
                1,
                chrome,
                true,
                caps.ext_uikit_44600,
            );
            let cfg_changed = cfg != self.last_right_cfg;
            if cfg_changed {
                let _ = write!(out, "\x1b]44200;cfg;{cfg}\x1b\\");
                self.last_right_cfg = cfg;
            }
            if caps.ext_uikit_44600 {
                let uk = build_uikit_set(
                    "oslo.prompt.right",
                    "prompt_right",
                    "oslo.prompt.right",
                    z,
                    &chrome.uikit,
                );
                if cfg_changed || !self.right_uikit || uk != self.last_right_uikit {
                    let _ = write!(out, "\x1b]44600;{uk}\x1b\\");
                    self.last_right_uikit = uk;
                    self.right_uikit = true;
                }
            }
            if right_text != self.last_right_text {
                let _ = write!(
                    out,
                    "\x1b]44201;use;layer=oslo.prompt.right;own_cursor=1;ba=auto\x1b\\\x1b[H\x1b[2K{right_text}\x1b[0m\x1b]44201;end\x1b\\"
                );
                self.last_right_text = right_text.to_string();
            }
        } else if self.right_active {
            self.free_right(&mut out);
        }

        out
    }

    /// Free all active prompt layers (`Ctrl-L`, `Ctrl-C`, submit, EOF).
    pub fn clear_all(&mut self) -> String {
        let mut out = String::new();
        if self.left_active || self.left_box_active {
            self.free_left(&mut out);
        }
        if self.right_active {
            self.free_right(&mut out);
        }
        out
    }

    fn free_left_box(&mut self, out: &mut String) {
        for i in 0..self.last_left_pill_count {
            let _ = write!(out, "\x1b]44300;del;id=op_{i}\x1b\\");
        }
        if self.left_box_uikit {
            out.push_str("\x1b]44600;del;id=oslo.prompt.left\x1b\\");
            self.left_box_uikit = false;
        }
        if self.left_box_active {
            out.push_str("\x1b]44200;free;layer=oslo.prompt.left\x1b\\");
            self.left_box_active = false;
        }
        self.last_left_box_cfg.clear();
        self.last_left_pills.clear();
        self.last_left_pill_count = 0;
    }

    fn free_left(&mut self, out: &mut String) {
        self.free_left_box(out);
        if self.left_uikit {
            out.push_str("\x1b]44600;del;id=oslo.prompt\x1b\\");
            self.left_uikit = false;
        }
        if self.left_active {
            out.push_str("\x1b]44200;free;layer=oslo.prompt\x1b\\");
            self.left_active = false;
        }
        self.last_left_cfg.clear();
        self.last_left_uikit.clear();
        self.last_left_shader.clear();
    }

    fn free_right(&mut self, out: &mut String) {
        if self.right_uikit {
            out.push_str("\x1b]44600;del;id=oslo.prompt.right\x1b\\");
            self.right_uikit = false;
        }
        out.push_str("\x1b]44200;free;layer=oslo.prompt.right\x1b\\");
        self.right_active = false;
        self.last_right_cfg.clear();
        self.last_right_uikit.clear();
        self.last_right_text.clear();
    }
}

#[path = "layer_fmt.rs"]
mod layer_fmt;

use layer_fmt::{build_cfg, build_pills, build_uikit_set, prompt_content_dims};

#[cfg(test)]
#[path = "layer_tests.rs"]
mod tests;
