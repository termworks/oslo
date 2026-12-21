//! The line-editing state machine and terminal loop.
//!
//! [`Session::apply`] updates editor state without terminal access. [`Assist`] supplies
//! highlighting, hints, completion and history.

use super::buffer::{Buffer, Case};
use super::events::{Pending, Tracker, Trigger};
use super::keymap::{Action, action};
use super::screen;
pub use crate::term::Key;
use crate::term::{InputEvent, Keys, PasteError, Restore, Screen};
use std::io::Write;

mod answer;
pub use answer::{ClickOutcome, KeyHook, Placed, PromptClickEvent};

mod assist;
pub use assist::{Assist, NoAssist};

mod preview;

mod recall;
mod shortcuts;
mod start;

/// The line being edited, and where in history it came from.
#[derive(Debug, Default)]
pub struct Session {
    pub buffer: Buffer,
    /// Whether the key before this one was a Tab on an empty line. See [`shortcuts::tab`].
    tab_armed: bool,
    /// What the last `alt-.` inserted, while the next key could be another. See [`recall`].
    last_arg: Option<recall::LastArg>,
    /// Vi mode, when `oslo.vi.enabled` asked for it.
    pub vi: Option<super::vi::Vi>,
    pub(super) event_hint: Option<&'static str>,
}

impl Session {
    /// Apply one key.
    pub fn apply(&mut self, key: Key, assist: &mut dyn Assist) -> Step {
        let changed = |yes: bool| Step::Continue { redraw: yes };

        if key == Key::Resized {
            crate::prompt::invalidate();
            return changed(true);
        }
        let chain = self.last_arg.take();

        if assist.watches_keys()
            && let Some(hook) = assist.key_hook(key, &self.buffer.text(), self.buffer.cursor())
        {
            return match hook {
                KeyHook::Swallow => changed(false),
                KeyHook::Line(placed) => {
                    self.buffer.set(&placed.text, placed.cursor);
                    if placed.submit {
                        Step::Accept {
                            erase: placed.erase,
                        }
                    } else {
                        changed(true)
                    }
                }
            };
        }

        if let Some(bound) = assist.binding(key) {
            return self.perform(bound, assist, chain);
        }

        if let Some(step) = shortcuts::tab(self, key) {
            return step;
        }

        if key == Key::Right
            && self.mode() != Some(super::vi::Mode::Normal)
            && (self.take_hint(true, assist) || self.take_repair(assist))
        {
            return changed(true);
        }

        // Vi gets next refusal. `Passthrough` means the key is not vi's business — insert mode,
        // or Enter in any mode — and falls through to the ordinary keymap below.
        if let Some(vi) = self.vi.as_mut()
            && let super::vi::Outcome::Handled { redraw } = vi.apply(key, &mut self.buffer)
        {
            if redraw && key == Key::Char('u') && vi.mode == super::vi::Mode::Normal {
                self.event_hint = Some("undo");
            }
            return Step::Continue { redraw };
        }

        match action(key) {
            // A space may end an abbreviation. Tried before the space is inserted, because the
            // expansion supplies its own — the two are one step.
            Action::Insert(' ') => {
                if let Some((line, cursor)) =
                    assist.abbreviation(&self.buffer.text(), self.buffer.cursor(), Some(' '))
                {
                    self.buffer.set(&line, cursor);
                    self.event_hint = Some("abbr");
                    return changed(true);
                }
                self.buffer.insert(' ');
                changed(true)
            }
            // A bracket or a quote may bring its partner with it, or step over one already
            // there. See `super::pair`; every other character falls straight through.
            Action::Insert(c) => {
                super::pair::insert(&mut self.buffer, c);
                changed(true)
            }

            Action::Left => {
                self.buffer.move_left();
                changed(true)
            }
            Action::Right => {
                self.buffer.move_right();
                changed(true)
            }
            Action::WordLeft => {
                self.buffer.move_word_left();
                changed(true)
            }
            Action::WordRight => {
                self.buffer.move_word_right();
                changed(true)
            }
            Action::Home => {
                self.buffer.move_home();
                changed(true)
            }
            Action::End => {
                self.buffer.move_end();
                changed(true)
            }

            // **One gesture made both halves, so one gesture removes both** — see `pair`.
            Action::Backspace => changed(super::pair::backspace(&mut self.buffer)),
            // **Ctrl-D is two keys in one.** On a line with text it deletes forward; on an empty
            // one it is end of input, which is how every shell has ended a session since v7.
            // Only here is the line known to be empty, which is why the keymap cannot decide it.
            Action::Delete => {
                if self.buffer.is_empty() {
                    Step::Eof
                } else {
                    changed(self.buffer.delete())
                }
            }
            Action::KillToEnd => changed(self.buffer.kill_to_end()),
            Action::KillToStart => changed(self.buffer.kill_to_start()),
            Action::KillWordLeft => changed(self.buffer.kill_word_left()),
            Action::KillWordRight => changed(self.buffer.kill_word_right()),
            Action::KillSpaceWordLeft => changed(self.buffer.kill_space_word_left()),
            Action::Yank => changed(self.buffer.yank()),
            Action::Transpose => changed(self.buffer.transpose()),
            Action::Upper => changed(self.buffer.case_word(Case::Upper)),
            Action::Lower => changed(self.buffer.case_word(Case::Lower)),
            Action::Capitalise => changed(self.buffer.case_word(Case::Title)),

            Action::Complete | Action::CompleteBack => Step::OpenCompletion {
                backwards: matches!(action(key), Action::CompleteBack),
            },
            Action::HistoryPrev => {
                if self.buffer.move_up() {
                    return changed(true);
                }
                match assist.history_prev(&self.buffer.text()) {
                    Some(line) => {
                        let end = line.chars().count();
                        self.buffer.set(&line, end);
                        changed(true)
                    }
                    None => changed(false),
                }
            }
            Action::HistoryNext => {
                if self.buffer.move_down() {
                    return changed(true);
                }
                match assist.history_next() {
                    Some(line) => {
                        let end = line.chars().count();
                        self.buffer.set(&line, end);
                        changed(true)
                    }
                    None => changed(false),
                }
            }
            // Insert on a history entry copies it; on anything else it does nothing, because
            // there is no entry to copy and inventing one from the typed line would put words
            // on the clipboard nobody recalled.
            Action::CopyHistoryEntry => match assist.history_entry(&self.buffer.text()) {
                Some(entry) if !entry.is_empty() => Step::CopyHistoryEntry(entry),
                _ => changed(false),
            },

            // Said rather than done: the program wants the terminal, and the outer loop is what
            // owns it. Same shape as completion and the tab finder.
            Action::EditExternally => Step::EditExternally,

            Action::SearchHistory => match assist.search_history(&self.buffer.text()) {
                Some(line) => {
                    let end = line.chars().count();
                    self.buffer.set(&line, end);
                    self.event_hint = Some("search_accept");
                    changed(true)
                }
                None => changed(false),
            },

            // **Enter ends a word too, and ends it before the line is taken.** So the expansion is
            // what runs, what is written to history, and what the transcript row above the output
            // shows — all three read the buffer, and all three used to be handed the abbreviation
            // rather than the command it stands for.
            Action::Accept => {
                if let Some((line, cursor)) =
                    assist.abbreviation(&self.buffer.text(), self.buffer.cursor(), None)
                {
                    self.buffer.set(&line, cursor);
                }
                Step::Accept { erase: false }
            }
            Action::Abort => Step::Interrupted,
            Action::Eof => Step::Eof,
            Action::Redraw => Step::ClearScreen,
            // Esc on its own does nothing in emacs mode. It is not "cancel": a shell prompt has
            // nothing to cancel *to*, and abandoning the line is Ctrl-C's job.
            Action::Escape | Action::None => changed(false),
        }
    }
}

#[path = "session/outcome.rs"]
mod outcome;
pub use outcome::Outcome;

/// Read one line.
///
/// `initial` is text to start with and where to put the cursor in it — how a reopened line, a
/// history recall or a finder choice comes back.
///
/// **`render` is a function, not a string, and that is the whole reason a vi-mode indicator can
/// work.** The prompt used to be handed in already rendered, so it was fixed for the life of the
/// line: pressing Esc changed the mode and nothing could redraw it. Asking for it means the loop
/// can rebuild it — but only when [`crate::prompt::generation`] says an input
/// changed, so a prompt that runs another program still runs it once per line while typing, and
/// once more per mode change. It is never called per keystroke.
pub fn read_line(
    render: &mut dyn FnMut() -> crate::prompt::parts::PromptParts,
    initial: (&str, usize),
    assist: &mut dyn Assist,
) -> Outcome {
    if !crate::term::draws() {
        return read_plain(&render().left);
    }
    let Some(mut raw) = Restore::enter(Screen::Line) else {
        return read_plain(&render().left);
    };
    let mut session = Session::new(initial.0, initial.1);
    let mouse_events = raw.mouse_events();
    let mut pending = raw.take_pending();
    let (pos, fl_pending) = crate::term::freshline::ensure_and_position(raw.fd());
    pending.extend(fl_pending);
    let mut output_row: Option<usize> = pos.map(|(r, _)| r);
    let mut pinned_top: Option<usize> = None;
    let mut keys = Keys::editor(raw.fd(), pending, mouse_events);
    let synchronized = crate::term::capability::snapshot().synchronized_output;
    let mut at_row = 0usize;
    let mut out = std::io::stderr();
    if crate::prompt::parts::effective_position() == crate::prompt::parts::PromptPosition::Top {
        let gap = crate::prompt::parts::block_gap();
        if gap > 0 && output_row.is_some_and(|r| r > 1) {
            let _ = out.write_all("\r\n".repeat(gap).as_bytes());
            let _ = out.flush();
            if let Some(r) = output_row.as_mut() {
                *r = r.saturating_add(gap);
            }
        }
    }
    let mut drawn = false;
    let mut idle = false;
    let mut tracker = Tracker::new();
    let mut layers = crate::prompt::layer::PromptLayerEmitter::new();
    let mut repaint = true;
    let mut seen = crate::prompt::generation();
    let mut parts = render();
    let mut active_regions: Vec<crate::prompt::parts::ClickRegion> = Vec::new();
    let mut active_top_rows = 0usize;

    loop {
        if let Some(mode) = session.mode()
            && crate::vi::observe(mode, &crate::settings::current().vi.cursors).is_some()
        {
            let label = match mode {
                super::vi::Mode::Insert => "insert",
                super::vi::Mode::Normal => "normal",
                super::vi::Mode::Replace => "replace",
            };
            Tracker::emit_vi_mode(&mut out, label);
            repaint = true;
        }
        tracker.sync_vi_op(&session, &mut out);

        let ticked = crate::prompt::tick_due();
        let now = crate::prompt::generation();
        if now != seen || ticked {
            seen = now;
            parts = render();
            repaint = true;
        }

        if repaint {
            let (norm_parts, auto_promoted) = parts.normalize_for_style();
            let prev_pin = pinned_top;
            pinned_top =
                frame::compute_pinned_top(&norm_parts, &session, assist, &mut output_row, &mut out);
            let placed = frame::paint_active(
                &mut out,
                at_row,
                &norm_parts,
                &session,
                assist,
                synchronized,
                &mut layers,
                pinned_top,
                prev_pin,
            );
            at_row = placed.cursor_row;
            active_top_rows = placed.divider_rows + placed.top_rows;
            let cols = crate::dropdown::terminal_cols();
            let effective_right_col = placed.right_col.or_else(|| {
                if crate::prompt::layer::right_overlay_active() && !norm_parts.has_top() {
                    let rw = crate::prompt::printed_width(&norm_parts.right);
                    (rw > 0 && cols > rw + 1).then(|| cols.saturating_sub(rw))
                } else {
                    None
                }
            });
            active_regions = crate::prompt::parts::resolve_regions(
                placed.divider_rows,
                placed.top_rows,
                placed.top_right_col,
                effective_right_col,
                auto_promoted,
            );
            let lead = if pinned_top.is_some() {
                0
            } else {
                frame::active_lead()
            };
            tracker.flush(
                &norm_parts.left,
                &session,
                &placed,
                cols,
                lead,
                assist,
                &mut out,
            );
        }

        // **`post-prompt`: the prompt is now on the screen.** Once per line, not once per frame —
        // the loop redraws on every keystroke, and a hook firing there would be an `on-key` with a
        // worse name. This is the first moment anything could be seen, which is what "after the
        // prompt is displayed" has to mean.
        if !drawn {
            drawn = true;
            // Advances the lifecycle to `Input`; the mark is drawn with the frame.
            let _ = crate::marks::input_start();
            // The cursor is shown again here, not on entry. A language switch hides it while the
            // other language's prompt is being built — otherwise it sits at column one in plain
            // sight for however long that takes — and this is the first moment there is something
            // for it to sit *in*. Unconditional, and harmless when it was never hidden.
            let _ = out.write_all(b"\x1b[?25h");
            let _ = out.flush();
            oslo_base::hooks::fire_at_here(oslo_base::hooks::at::POST_PROMPT, &[]);
        }

        // Anything that is not an ordinary key redraws; only `Step::Continue` below may say no.
        repaint = true;
        if crate::prompt::generation() != seen || crate::prompt::tick_due() {
            continue;
        }
        let Some(input) = next_input(&mut keys, &mut idle, seen) else {
            return Outcome::Eof;
        };
        let key = match input {
            InputEvent::Key(key) => key,
            InputEvent::Resized => Key::Resized,
            InputEvent::Paste(text) => {
                let _ = session.paste(&text);
                tracker.record(Trigger::Paste, &mut session);
                continue;
            }
            InputEvent::PasteRejected(error) => {
                let reason = match error {
                    PasteError::TooLarge => "paste exceeds 1 MiB",
                    PasteError::InvalidUtf8 => "paste is not valid UTF-8",
                };
                let _ = out.write_all(format!("\r\noslo: {reason}\r\n").as_bytes());
                let _ = out.flush();
                Tracker::emit_edit_action(&mut out, "paste_rejected");
                at_row = 0;
                continue;
            }
            InputEvent::Focus(focused) => {
                let changed = crate::prompt::set_focused(focused);
                if changed && focused {
                    Tracker::emit_focus_wake(&mut out, &parts.left, &parts.right, at_row);
                } else if focused {
                    frame::sync_cursor(&mut out, &session);
                }
                let val = if focused { "1" } else { "" };
                oslo_base::hooks::fire_at_here(
                    oslo_base::hooks::at::FOCUS_CHANGE,
                    &[("focused", val)],
                );
                repaint = changed;
                continue;
            }
            InputEvent::Refreshed => continue,
            InputEvent::Mouse(event) => {
                let (norm_parts, _) = parts.normalize_for_style();
                match frame::handle_mouse(
                    event,
                    raw.fd(),
                    &mut keys,
                    at_row,
                    pinned_top,
                    active_top_rows,
                    &norm_parts,
                    &active_regions,
                    &mut session,
                    assist,
                ) {
                    ClickOutcome::Unhandled => {}
                    ClickOutcome::Redraw => {
                        crate::prompt::invalidate();
                        repaint = true;
                    }
                    ClickOutcome::Line(placed) => {
                        session.buffer.set(&placed.text, placed.cursor);
                        if placed.submit {
                            return ending::leave(
                                Step::Accept {
                                    erase: placed.erase,
                                },
                                &mut session,
                                ending::Leaving {
                                    out: &mut out,
                                    parts: &parts,
                                    assist,
                                    at_row,
                                    synchronized,
                                    tracker: &mut tracker,
                                    layers: &mut layers,
                                    pinned_top,
                                    output_row,
                                },
                            );
                        }
                        crate::prompt::invalidate();
                        repaint = true;
                    }
                }
                continue;
            }
        };
        match session.apply(key, assist) {
            Step::Continue { redraw } => {
                repaint = redraw;
                if redraw {
                    tracker.record(Trigger::Key(key), &mut session);
                } else if matches!(key, Key::Cancel | Key::Ctrl('[')) {
                    frame::sync_cursor(&mut out, &session);
                }
            }
            Step::OpenCompletion { backwards } => {
                if let Some((line, cursor)) = assist.complete(
                    &session.buffer.text(),
                    session.buffer.cursor(),
                    backwards,
                    &mut keys,
                ) {
                    session.buffer.set(&line, cursor);
                    tracker.record(Trigger::Complete, &mut session);
                }
            }
            Step::ExpandGlob => {
                if let Some((line, cursor)) =
                    assist.expand_glob(&session.buffer.text(), session.buffer.cursor())
                {
                    session.buffer.set(&line, cursor);
                    tracker.record(Trigger::GlobExpand, &mut session);
                }
            }
            Step::ListGlob => {
                assist.list_glob(&session.buffer.text(), session.buffer.cursor(), &mut keys);
            }
            // OSC 52 to the terminal the editor is drawing on, so it works over SSH like the
            // `copy` builtin. Nothing on screen changes, so the row is not repainted.
            Step::CopyHistoryEntry(entry) => {
                let _ = out.write_all(crate::marks::clipboard(&entry).as_bytes());
                let _ = out.flush();
                Tracker::emit_edit_action(&mut out, "copy");
                repaint = false;
            }
            // A tab may have owned the terminal in the meantime, so the prompt is rebuilt rather
            // than the row repainted: what is on the screen now was written by something else.
            Step::OpenScratch => {
                if assist.open_scratch() {
                    crate::prompt::invalidate();
                }
                repaint = true;
            }
            // The manager owns the whole screen while it is open, so what is underneath when it
            // closes was written by something else — the prompt is rebuilt rather than repainted.
            Step::OpenMacros => {
                if assist.open_macros() {
                    crate::prompt::invalidate();
                }
                repaint = true;
            }
            // `$EDITOR` had the whole terminal, so the prompt is rebuilt rather than repainted —
            // what is on the screen now was written by something else. The cursor lands at the end
            // of whatever came back, because that is where you were when you saved.
            Step::EditExternally => {
                if let Some(line) = assist.edit_externally(&session.buffer.text()) {
                    let end = line.chars().count();
                    session.buffer.set(&line, end);
                }
                crate::prompt::invalidate();
                repaint = true;
            }
            Step::ToggleLanguage => {
                return frame::toggle_language(
                    &mut out,
                    at_row,
                    &parts,
                    &session,
                    assist,
                    synchronized,
                    &mut layers,
                );
            }
            Step::ClearScreen => {
                Tracker::emit_now(&mut out, &Pending::Clear);
                frame::clear_screen(&mut out, &mut layers);
                at_row = 0;
                output_row = Some(1);
                pinned_top = None;
                crate::transcript::blanked();
                tracker.clear_semantic();
            }
            step @ (Step::Accept { .. } | Step::Interrupted | Step::Eof) => {
                return ending::leave(
                    step,
                    &mut session,
                    ending::Leaving {
                        out: &mut out,
                        parts: &parts,
                        assist,
                        at_row,
                        synchronized,
                        tracker: &mut tracker,
                        layers: &mut layers,
                        pinned_top,
                        output_row,
                    },
                );
            }
        }
    }
}
mod accept;
mod frame;
#[cfg(test)]
use frame::draw;
use frame::{first_word, into_at, next_input, read_plain};

#[path = "session/keys.rs"]
mod keys;
pub use keys::{Bound, Step};

#[cfg(test)]
#[path = "session/tests.rs"]
mod tests;

#[path = "session/ending.rs"]
mod ending;
