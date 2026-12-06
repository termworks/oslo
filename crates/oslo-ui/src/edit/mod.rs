//! Oslo's native line editor.
//!
//! * [`buffer`] — the text and the cursor. Pure; every edit is a method and a unit test.
//! * [`layout`] — text, prompt and terminal width to the frame that draws them. Pure.
//! * [`object`] — what `iw`, `a"` and `i(` name. Pure.
//! * [`pair`] — whether typing a bracket or a quote should close it. Pure.
//! * [`session`] — key handling and terminal redraws.

pub mod buffer;
pub mod display;
#[cfg(feature = "spark")]
pub mod events;
#[cfg(not(feature = "spark"))]
#[path = "events_stub.rs"]
pub mod events;
pub mod keymap;
pub mod layout;
pub mod object;
pub mod pair;
pub mod screen;
#[cfg(feature = "spark")]
pub mod semantic;
#[cfg(not(feature = "spark"))]
#[path = "semantic_stub.rs"]
pub mod semantic;
pub mod session;
pub mod vi;
