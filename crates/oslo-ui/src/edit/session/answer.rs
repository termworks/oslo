//! What a handler answered, on its way from Lua into the editor.
//!
//! Split from [`super`] because it is the shape the two sides agree on rather than part of the
//! state machine: `oslo-runtime` builds these out of a Lua table, and [`super::Session::apply`]
//! only ever reads them.

/// What a `key` hook asked the editor to do with the keystroke it just saw.
///
/// The third possibility — carry on as normal — is the `None` the hook answers with, so it needs
/// no variant here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyHook {
    /// Consume the keystroke: the editor never sees it, and the line is untouched.
    Swallow,
    /// Put this line in place instead.
    Line(Placed),
}

/// A line a handler asked for, with its cursor already in characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub text: String,
    pub cursor: usize,
    /// Run it, as though Enter had been pressed.
    pub submit: bool,
    /// Run it without ever showing it. See [`crate::editor::Answer::erase`].
    pub erase: bool,
}

/// Click on a named prompt region, passed to Lua click handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptClickEvent {
    pub region: String,
    pub value: String,
    pub slot: String,
    pub button: &'static str,
    pub row: usize,
    pub col: usize,
    pub region_col: usize,
    pub region_width: usize,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// What a prompt-click handler asked the editor to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickOutcome {
    /// Handler declined; fall through to ordinary cursor positioning.
    Unhandled,
    /// Handler ran an action (e.g. switched git branch) and wants the prompt refreshed.
    Redraw,
    /// Handler returned a line to place or submit.
    Line(Placed),
}
