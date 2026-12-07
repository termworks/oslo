//! Terminal focus state tracked from DECSET `?1004h` reports (`CSI I` / `CSI O`).

use std::sync::atomic::{AtomicBool, Ordering};

static FOCUSED: AtomicBool = AtomicBool::new(true);

/// Whether this terminal pane or window currently has focus.
pub fn focused() -> bool {
    FOCUSED.load(Ordering::Relaxed)
}

/// Update terminal focus state, invalidating prompts when it changes.
pub fn set_focused(value: bool) -> bool {
    let prev = FOCUSED.swap(value, Ordering::Relaxed);
    if prev != value {
        if !value {
            super::animation::settle();
        }
        super::invalidate();
        true
    } else {
        false
    }
}
