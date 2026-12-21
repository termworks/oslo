//! Multi-row prompt parts, layout configuration, contextual footer, and clickable prompt regions.

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// Structured prompt rows rendered by the editor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptParts {
    pub top_left: String,
    pub top_right: String,
    pub left: String,
    pub right: String,
    pub footer: String,
}

impl PromptParts {
    pub fn has_top(&self) -> bool {
        !self.top_left.is_empty() || !self.top_right.is_empty()
    }

    /// Normalize prompt slots according to `oslo.prompt.style` (`classic` = 1 row, `modern` = 2+ rows).
    /// Returns `(normalized_parts, auto_promoted)` where `auto_promoted` is true when `left`/`right`
    /// were promoted to `top_left`/`top_right` because no explicit top row was configured.
    pub fn normalize_for_style(&self) -> (Self, bool) {
        match style() {
            PromptStyle::Classic => (
                Self {
                    top_left: String::new(),
                    top_right: String::new(),
                    left: self.left.clone(),
                    right: self.right.clone(),
                    footer: String::new(),
                },
                false,
            ),
            PromptStyle::Modern => {
                if self.has_top() {
                    (self.clone(), false)
                } else {
                    let input_prompt = if crate::theme::depth() >= crate::theme::Depth::Ansi256 {
                        "\x1b[38;5;1m❯\x1b[0m ".to_string()
                    } else {
                        "> ".to_string()
                    };
                    (
                        Self {
                            top_left: self.left.clone(),
                            top_right: self.right.clone(),
                            left: input_prompt,
                            right: String::new(),
                            footer: self.footer.clone(),
                        },
                        true,
                    )
                }
            }
        }
    }
}

/// Overall prompt layout style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromptStyle {
    /// Strictly 1 line, top/inline only, with clickable buttons.
    #[default]
    Classic,
    /// Always 2+ lines (info row + input row), may sit at top or bottom, and signals `frame=1` in OSC 133;A.
    Modern,
}

/// Vertical placement of the active prompt block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromptPosition {
    #[default]
    Top,
    Bottom,
    BottomChat,
}

/// How prompt clicks are negotiated with the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromptClickMode {
    #[default]
    Auto,
    Semantic,
    Legacy,
    Off,
}

/// How the bottom contextual footer row is rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromptFooterMode {
    #[default]
    Off,
    Auto,
    Custom,
}

static STYLE: AtomicU8 = AtomicU8::new(0);
static POSITION: AtomicU8 = AtomicU8::new(0);
static CLICK_MODE: AtomicU8 = AtomicU8::new(0);
static FOOTER_MODE: AtomicU8 = AtomicU8::new(0);
static BLOCK_GAP: AtomicU8 = AtomicU8::new(0);
static DIVIDER_ENABLED: AtomicU8 = AtomicU8::new(0);
static HAS_CLICK_HANDLERS: AtomicU8 = AtomicU8::new(0);
static LAST_ERASED: AtomicU8 = AtomicU8::new(0);
static PINNED_TOP_ROW: AtomicUsize = AtomicUsize::new(0);
static OUTPUT_ROW: AtomicUsize = AtomicUsize::new(0);

pub fn set_last_erased(erased: bool) {
    LAST_ERASED.store(u8::from(erased), Ordering::Relaxed);
}

pub fn take_last_erased() -> bool {
    LAST_ERASED.swap(0, Ordering::Relaxed) != 0
}

pub fn set_has_click_handlers(enabled: bool) {
    HAS_CLICK_HANDLERS.store(u8::from(enabled), Ordering::Relaxed);
}

pub fn has_click_handlers() -> bool {
    HAS_CLICK_HANDLERS.load(Ordering::Relaxed) != 0
}

pub fn set_block_gap(rows: u8) {
    BLOCK_GAP.store(rows.min(2), Ordering::Relaxed);
}

pub fn block_gap() -> usize {
    BLOCK_GAP.load(Ordering::Relaxed) as usize
}

pub fn set_divider(enabled: bool) {
    DIVIDER_ENABLED.store(u8::from(enabled), Ordering::Relaxed);
}

pub fn divider_enabled() -> bool {
    DIVIDER_ENABLED.load(Ordering::Relaxed) != 0
}

/// Subtle full-width horizontal hairline separating command blocks from the active prompt.
pub fn render_divider(cols: usize) -> String {
    let width = cols.max(1);
    let line = "─".repeat(width);
    if crate::theme::depth() >= crate::theme::Depth::Ansi256 {
        format!("\x1b[38;5;237m{line}\x1b[0m")
    } else {
        format!("\x1b[2m{line}\x1b[0m")
    }
}

pub fn set_style(s: PromptStyle) {
    STYLE.store(u8::from(s == PromptStyle::Modern), Ordering::Relaxed);
}

pub fn style() -> PromptStyle {
    match STYLE.load(Ordering::Relaxed) {
        1 => PromptStyle::Modern,
        _ => PromptStyle::Classic,
    }
}

/// Active prompt position after enforcing `classic` (top-only) vs `modern` (top or bottom).
pub fn effective_position() -> PromptPosition {
    match style() {
        PromptStyle::Classic => PromptPosition::Top,
        PromptStyle::Modern => position(),
    }
}

/// Whether `OSC 133;A` should emit `frame=1` so the multiplexer draws a border around the prompt.
pub fn frame_active_prompt() -> bool {
    style() == PromptStyle::Modern
}

/// Whether to reserve 1 blank row above/below the `modern` prompt for `hexe`'s top/bottom borders.
pub fn frame_margins() -> bool {
    style() == PromptStyle::Modern && std::env::var_os("HEXE_PANE_UUID").is_some()
}

pub fn set_position(pos: PromptPosition) {
    let v = match pos {
        PromptPosition::Top => 0,
        PromptPosition::Bottom => 1,
        PromptPosition::BottomChat => 2,
    };
    POSITION.store(v, Ordering::Relaxed);
}

pub fn position() -> PromptPosition {
    match POSITION.load(Ordering::Relaxed) {
        1 => PromptPosition::Bottom,
        2 => PromptPosition::BottomChat,
        _ => PromptPosition::Top,
    }
}

pub fn set_click_mode(mode: PromptClickMode) {
    let v = match mode {
        PromptClickMode::Auto => 0,
        PromptClickMode::Semantic => 1,
        PromptClickMode::Legacy => 2,
        PromptClickMode::Off => 3,
    };
    CLICK_MODE.store(v, Ordering::Relaxed);
}

pub fn click_mode() -> PromptClickMode {
    match CLICK_MODE.load(Ordering::Relaxed) {
        1 => PromptClickMode::Semantic,
        2 => PromptClickMode::Legacy,
        3 => PromptClickMode::Off,
        _ => PromptClickMode::Auto,
    }
}

pub fn set_footer_mode(mode: PromptFooterMode) {
    let v = match mode {
        PromptFooterMode::Off => 0,
        PromptFooterMode::Auto => 1,
        PromptFooterMode::Custom => 2,
    };
    FOOTER_MODE.store(v, Ordering::Relaxed);
}

pub fn footer_mode() -> PromptFooterMode {
    match FOOTER_MODE.load(Ordering::Relaxed) {
        1 => PromptFooterMode::Auto,
        2 => PromptFooterMode::Custom,
        _ => PromptFooterMode::Off,
    }
}

/// Record the 1-based row where a bottom-pinned prompt starts (`0` when unpinned) and output row.
pub fn set_pinned_bounds(pinned_top: usize, output_row: usize) {
    PINNED_TOP_ROW.store(pinned_top, Ordering::Relaxed);
    OUTPUT_ROW.store(output_row, Ordering::Relaxed);
}

/// Current 1-based pinned prompt top row and output row (`0` when unpinned).
pub fn pinned_bounds() -> (usize, usize) {
    (
        PINNED_TOP_ROW.load(Ordering::Relaxed),
        OUTPUT_ROW.load(Ordering::Relaxed),
    )
}

fn paint_footer_pairs(pairs: &[(&str, &str)]) -> String {
    let rich = crate::theme::depth() >= crate::theme::Depth::Ansi256;
    let mut out = String::new();
    for (idx, (key, label)) in pairs.iter().enumerate() {
        if idx > 0 {
            if rich {
                out.push_str("\x1b[38;5;238m  ·  \x1b[0m");
            } else {
                out.push_str("\x1b[2m  ·  \x1b[0m");
            }
        }
        if rich {
            out.push_str("\x1b[38;5;8m");
            out.push_str(key);
            if !label.is_empty() {
                out.push_str(" \x1b[38;5;7m");
                out.push_str(label);
            }
            out.push_str("\x1b[0m");
        } else {
            out.push_str("\x1b[2m");
            out.push_str(key);
            if !label.is_empty() {
                out.push(' ');
                out.push_str(label);
            }
            out.push_str("\x1b[0m");
        }
    }
    out
}

/// Zero-spawn dimmed contextual keybinding hint footer.
pub fn default_footer(
    has_text: bool,
    has_hint: bool,
    vi_mode: Option<crate::vi::Mode>,
    language: &str,
    multiline: bool,
) -> String {
    match vi_mode {
        Some(crate::vi::Mode::Normal) => paint_footer_pairs(&[
            ("NORMAL", ""),
            ("i", "insert"),
            ("a", "append"),
            ("d/c/y", "edit"),
            ("u", "undo"),
            ("⏎", "run"),
        ]),
        Some(crate::vi::Mode::Replace) => {
            paint_footer_pairs(&[("REPLACE", ""), ("type", "overwrite"), ("esc", "normal")])
        }
        _ if multiline => paint_footer_pairs(&[
            ("⇧⏎", "newline"),
            ("⏎", "run"),
            ("↑↓", "lines"),
            ("^c", "cancel"),
        ]),
        _ if language == "lua" && !has_text => paint_footer_pairs(&[
            ("LUA", ""),
            ("⏎", "newline"),
            ("^⏎", "run"),
            ("⇧⇥", "sh"),
            ("^r", "history"),
        ]),
        _ if has_hint => paint_footer_pairs(&[
            ("→", "accept"),
            ("⇥", "complete"),
            ("⇧⏎", "newline"),
            ("⏎", "run"),
        ]),
        _ if has_text => paint_footer_pairs(&[
            ("⏎", "run"),
            ("⇥", "complete"),
            ("⇧⏎", "newline"),
            ("esc", "normal"),
        ]),
        _ => paint_footer_pairs(&[
            ("⏎", "run"),
            ("␣␣", "nav"),
            ("⇥", "complete"),
            ("^r", "history"),
            ("⇧⇥", "lua"),
            ("esc", "normal"),
        ]),
    }
}

/// A clickable segment reported for one prompt slot, with slot-relative coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotRegion {
    pub id: String,
    pub value: String,
    pub row: usize,
    pub col: usize,
    pub len: usize,
}

/// A resolved clickable region in block-relative coordinates (0-based from row after `lead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickRegion {
    pub id: String,
    pub value: String,
    pub slot: String,
    pub row: usize,
    pub col: usize,
    pub len: usize,
}

#[derive(Default)]
struct RegionStore {
    top_left: Vec<SlotRegion>,
    top_right: Vec<SlotRegion>,
    left: Vec<SlotRegion>,
    right: Vec<SlotRegion>,
}

fn region_store() -> &'static Mutex<RegionStore> {
    static STORE: OnceLock<Mutex<RegionStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(RegionStore::default()))
}

/// Publish slot-relative clickable regions produced by an external prompt or segment list.
pub fn publish_regions(slot: &str, regions: Vec<SlotRegion>) {
    if let Ok(mut guard) = region_store().lock() {
        match slot {
            "prompt.top_left" | "top_left" => guard.top_left = regions,
            "prompt.top_right" | "top_right" => guard.top_right = regions,
            "prompt.left" | "left" => guard.left = regions,
            "prompt.right" | "right" => guard.right = regions,
            _ => {}
        }
    }
}

/// Clear all published slot regions.
pub fn clear_regions() {
    if let Ok(mut guard) = region_store().lock() {
        guard.top_left.clear();
        guard.top_right.clear();
        guard.left.clear();
        guard.right.clear();
    }
}

/// Resolve published slot regions into block-relative coordinates for the active frame.
pub fn resolve_regions(
    divider_rows: usize,
    top_rows: usize,
    top_right_col: Option<usize>,
    right_col: Option<usize>,
    auto_promoted: bool,
) -> Vec<ClickRegion> {
    let Ok(guard) = region_store().lock() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if top_rows > 0 {
        let top_left_src = if auto_promoted {
            &guard.left
        } else {
            &guard.top_left
        };
        let top_right_src = if auto_promoted {
            &guard.right
        } else {
            &guard.top_right
        };
        for r in top_left_src {
            out.push(ClickRegion {
                id: r.id.clone(),
                value: r.value.clone(),
                slot: "top_left".to_string(),
                row: divider_rows + r.row,
                col: r.col,
                len: r.len,
            });
        }
        if let Some(tr_col) = top_right_col {
            for r in top_right_src {
                out.push(ClickRegion {
                    id: r.id.clone(),
                    value: r.value.clone(),
                    slot: "top_right".to_string(),
                    row: divider_rows + r.row,
                    col: tr_col + r.col,
                    len: r.len,
                });
            }
        }
    }
    if !auto_promoted {
        for r in &guard.left {
            out.push(ClickRegion {
                id: r.id.clone(),
                value: r.value.clone(),
                slot: "left".to_string(),
                row: divider_rows + top_rows + r.row,
                col: r.col,
                len: r.len,
            });
        }
        if let Some(r_col) = right_col {
            for r in &guard.right {
                out.push(ClickRegion {
                    id: r.id.clone(),
                    value: r.value.clone(),
                    slot: "right".to_string(),
                    row: divider_rows + top_rows + r.row,
                    col: r_col + r.col,
                    len: r.len,
                });
            }
        }
    }
    out
}

/// Return the first region containing `(row, col)` (0-based relative to prompt top).
pub fn hit_test(regions: &[ClickRegion], row: usize, col: usize) -> Option<&ClickRegion> {
    regions
        .iter()
        .find(|r| r.row == row && col >= r.col && col < r.col.saturating_add(r.len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_and_hits_multi_row_regions() {
        clear_regions();
        publish_regions(
            "top_left",
            vec![SlotRegion {
                id: "hostname".into(),
                value: "core".into(),
                row: 0,
                col: 2,
                len: 4,
            }],
        );
        publish_regions(
            "top_right",
            vec![SlotRegion {
                id: "git_branch".into(),
                value: "develop".into(),
                row: 0,
                col: 1,
                len: 7,
            }],
        );
        let resolved = resolve_regions(0, 1, Some(60), None, false);
        assert_eq!(
            hit_test(&resolved, 0, 3).map(|r| r.id.as_str()),
            Some("hostname")
        );
        assert_eq!(
            hit_test(&resolved, 0, 63).map(|r| r.id.as_str()),
            Some("git_branch")
        );
        assert_eq!(hit_test(&resolved, 1, 3), None);
        clear_regions();
    }
}
