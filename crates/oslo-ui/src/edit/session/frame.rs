//! Turning the session's state into the bytes a terminal draws, and reading the key that changes
//! it next.
//!
//! Split from the loop when `session.rs` crossed the 600-line limit. These are the four things the
//! loop delegates whole rather than inlines: waiting for a key, laying out a frame, converting a
//! layout into a cursor position, and the no-terminal path that does none of it.

use super::super::{layout, screen};
use super::{Assist, Outcome, Session};
use crate::dropdown::terminal_cols;
use crate::edit::display::DisplayMap;
use crate::term::{InputEvent, Keys};

/// The next key, firing `on-idle-timeout` if the prompt sits untouched long enough.
///
/// **The blocking read is the default and stays the default.** A timed read is only asked for when
/// `oslo.misc.idle_timeout` is set *and* something is attached to the hook — otherwise the editor
/// would wake up on a timer for the rest of the session to ask a question nobody is listening for.
///
/// `reported` is what stops it firing over and over: idleness is a state you enter once, not a
/// tick. It resets the moment a key arrives, so walking away twice reports twice.
pub(super) fn next_input(
    keys: &mut Keys,
    reported: &mut bool,
    prompt_seen: u64,
) -> Option<InputEvent> {
    let seconds = crate::settings::current().misc.idle_timeout;
    let idle_hook = seconds != 0
        && (oslo_base::hooks::watched(oslo_base::hooks::at::IDLE_TIMEOUT)
            || crate::edit::events::enabled());
    // **A blocking wait is only safe when nothing else can change the screen.** An asynchronous
    // prompt is rebuilt off this thread, and a wait with no deadline cannot notice it finishing —
    // so the fresh prompt sat in the cache until the next keystroke, and the prompt on screen went
    // on describing the command before last.
    if crate::prompt::generation() != prompt_seen {
        return Some(InputEvent::Refreshed);
    }
    if !idle_hook && !crate::pending::waiting() {
        return note_input_focus(keys.read_event());
    }

    // Short enough that a prompt lands as soon as it exists, long enough to be nothing: this only
    // runs while an answer is outstanding, which is a few tens of milliseconds after a command.
    const REFRESH_SLICE_MS: i32 = 15;
    let idle_ms = seconds.saturating_mul(1000).min(i32::MAX as u64) as i32;
    let seen = crate::pending::generation();
    let mut waited: i64 = 0;
    loop {
        if crate::prompt::generation() != prompt_seen {
            return Some(InputEvent::Refreshed);
        }
        let refreshing = crate::pending::waiting();
        let slice = match (refreshing, idle_hook) {
            // Never longer than the moment somebody asked for a turn at, so a provider's debounce
            // expires when it said it would rather than up to a slice late.
            (true, _) => crate::pending::slice_ms(REFRESH_SLICE_MS),
            (false, true) => idle_ms,
            // Nothing left to wait for but a key, and the idle hook is not installed.
            (false, false) => return note_input_focus(keys.read_event()),
        };
        match keys.read_event_within(slice) {
            crate::term::EventPressed::Event(event) => {
                *reported = false;
                return note_input_focus(Some(event));
            }
            crate::term::EventPressed::Ended => return None,
            crate::term::EventPressed::Timeout => {
                // Something landed and the frame is stale — a prompt rebuilt behind the line, a
                // suggestion that had to be asked for. Hand the loop a turn so it can redraw; it is
                // not a key and nothing binds it.
                // A turn was asked for and its moment has come — a debounce expiring, which is a
                // redraw rather than a key: the frame asks the providers again on the way past.
                if crate::pending::generation() != seen
                    || crate::prompt::generation() != prompt_seen
                    || crate::pending::due()
                {
                    return Some(InputEvent::Refreshed);
                }
                waited = waited.saturating_add(slice as i64);
                if idle_hook && !*reported && waited >= idle_ms as i64 {
                    *reported = true;
                    oslo_base::hooks::fire_at_here(
                        oslo_base::hooks::at::IDLE_TIMEOUT,
                        &[("seconds", &seconds.to_string())],
                    );
                }
            }
        }
    }
}

/// Build the frame for the current state.
/// Lay the line out. `ghost` is whether the suggestion is drawn with it.
///
/// **Off for the last frame of a line.** The ghost is a proposal, not text you typed — so once the
/// line is finished it has to go, or the transcript shows a command that was never run. Typing
/// `cat ~/` with `lis/` suggested and pressing Enter left `cat ~/lis/` on screen above the output
/// of `cat ~/`, which is a scrollback that lies about what happened.
fn note_input_focus(event: Option<InputEvent>) -> Option<InputEvent> {
    if matches!(
        &event,
        Some(InputEvent::Key(_) | InputEvent::Paste(_))
            | Some(InputEvent::Mouse(crate::term::mouse::Event {
                pressed: true,
                ..
            }))
    ) {
        crate::prompt::set_focused(true);
    }
    event
}

pub(super) fn active_lead() -> usize {
    if crate::prompt::parts::effective_position() == crate::prompt::parts::PromptPosition::Top {
        let base = crate::transcript::lead();
        if crate::prompt::parts::frame_margins() {
            base.max(1)
        } else {
            base
        }
    } else {
        0
    }
}

pub(super) fn draw_parts(
    parts: &crate::prompt::parts::PromptParts,
    session: &Session,
    assist: &mut dyn Assist,
    ghost: bool,
) -> layout::Placed {
    let raw = session.buffer.text();
    let display = DisplayMap::new(&raw);
    let plain = display.plain();
    let painted = assist.highlight(plain);
    let hint = if ghost {
        assist
            .hint_text(&raw, session.buffer.cursor())
            .map(|hint| {
                let safe = DisplayMap::new(&hint);
                assist.paint_hint(safe.plain())
            })
            .or_else(|| coordinate(session, assist))
            .or_else(|| repair(session, assist))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let footer_owned;
    let footer: &str = if !ghost {
        ""
    } else if !parts.footer.is_empty() {
        parts.footer.as_str()
    } else if crate::prompt::parts::footer_mode() == crate::prompt::parts::PromptFooterMode::Auto {
        let lang = crate::row::language().unwrap_or_else(|| "sh".to_string());
        footer_owned = crate::prompt::parts::default_footer(
            !plain.is_empty(),
            !hint.is_empty(),
            session.mode(),
            &lang,
            plain.contains('\n'),
        );
        footer_owned.as_str()
    } else {
        ""
    };
    let marks = crate::marks::block_marks();
    let cols = terminal_cols();
    let divider_owned = if ghost && crate::prompt::parts::divider_enabled() {
        crate::prompt::parts::render_divider(cols)
    } else {
        String::new()
    };
    let lead = active_lead();
    let collapse_chrome = !ghost && parts.has_top();
    let top_left = if collapse_chrome { "" } else { &parts.top_left };
    let top_right = if collapse_chrome {
        ""
    } else {
        &parts.top_right
    };
    let right = if collapse_chrome { "" } else { &parts.right };
    layout::place(&layout::Row {
        divider: &divider_owned,
        top_left,
        top_right,
        prompt: &parts.left,
        text: &painted,
        plain,
        cursor: display.rendered_cursor(session.buffer.cursor()),
        hint: &hint,
        right,
        footer,
        cols,
        lead,
        prompt_mark: &marks.prompt,
        input_mark: &marks.input,
    })
}

#[cfg(test)]
pub(super) fn draw(
    prompt: &str,
    right: &str,
    session: &Session,
    assist: &mut dyn Assist,
    ghost: bool,
) -> layout::Placed {
    let parts = crate::prompt::parts::PromptParts {
        left: prompt.to_string(),
        right: right.to_string(),
        ..Default::default()
    };
    draw_parts(&parts, session, assist, ghost)
}

/// The correction, drawn after the line as ` -> [lsblk]` rather than appended to it.
///
/// The leading space is outside the styling and the arrow is inside it: the gap belongs to the line
/// rather than to the annotation, and a reversed block that starts flush against the last character
/// typed would read as part of that word.
fn repair(session: &Session, assist: &mut dyn Assist) -> Option<String> {
    let raw = session.buffer.text();
    let fixed = assist.repair_text(&raw, session.buffer.cursor())?;
    let safe = DisplayMap::new(&fixed);
    Some(format!(" {}", assist.paint_repair(&raw, safe.plain())))
}

/// What the line's last stream coordinate will become, drawn after it as ` ↳ one.txt`.
///
/// The arrow rather than the repair's `->`: they sit in the same place and mean different things,
/// and one of them can be accepted. Painted as a hint, because it is the same kind of grey
/// not-yet-real text — see [`super::preview`] for why only the session axis can be shown.
fn coordinate(session: &Session, assist: &mut dyn Assist) -> Option<String> {
    let text = super::preview::preview(&session.buffer.text())?;
    let safe = DisplayMap::new(&text);
    Some(format!(
        " {}",
        assist.paint_hint(&format!("↳ {}", safe.plain()))
    ))
}

pub(super) fn into_at(placed: &layout::Placed) -> screen::At {
    screen::At {
        rows: placed.rows,
        cursor_row: placed.cursor_row,
        cursor_col: placed.cursor_col,
    }
}

/// Paint the active editing row and sync prompt layer chrome in one frame.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_active(
    out: &mut dyn std::io::Write,
    at_row: usize,
    parts: &crate::prompt::parts::PromptParts,
    session: &Session,
    assist: &mut dyn Assist,
    synchronized: bool,
    layers: &mut crate::prompt::layer::PromptLayerEmitter,
    pinned_top: Option<usize>,
    prev_pinned_top: Option<usize>,
) -> layout::Placed {
    let mut render_parts = parts.clone();
    if crate::prompt::layer::right_overlay_active() && !render_parts.has_top() {
        render_parts.right.clear();
    }
    let placed = draw_parts(&render_parts, session, assist, true);
    let mut frame = if let Some(top) = pinned_top {
        let erase_from = prev_pinned_top.map(|p| p.min(top)).unwrap_or(top);
        let mut s = format!("\x1b[{erase_from};1H\x1b[J\x1b[{top};1H");
        s.push_str(&placed.text);
        s.push('\r');
        let last = placed.rows.saturating_sub(1);
        if last > placed.cursor_row {
            s.push_str(&format!("\x1b[{}A", last - placed.cursor_row));
        }
        if placed.cursor_col > 0 {
            s.push_str(&format!("\x1b[{}C", placed.cursor_col));
        }
        s
    } else {
        screen::redraw(at_row, &placed.text, into_at(&placed))
    };
    let cols = terminal_cols();
    let lead = if pinned_top.is_some() {
        0
    } else {
        active_lead()
    };
    let layer_prompt = if parts.has_top() {
        parts.top_left.as_str()
    } else {
        parts.left.as_str()
    };
    let layer_right = if parts.has_top() {
        parts.top_right.as_str()
    } else {
        parts.right.as_str()
    };
    let layer_seq = layers.sync_frame(
        &placed,
        cols,
        lead,
        layer_prompt,
        layer_right,
        crate::prompt::focused(),
    );
    frame.push_str(&layer_seq);
    if let Some(mode) = session.mode() {
        let shape = crate::settings::current().vi.cursors.for_mode(mode);
        frame.push_str(shape.escape());
    }
    let _ = out.write_all(crate::paint::Frame::new(&frame, synchronized).as_bytes());
    let _ = out.flush();
    placed
}

/// Re-emit the active vi cursor shape without repainting the line.
pub(super) fn sync_cursor(out: &mut dyn std::io::Write, session: &Session) {
    if let Some(mode) = session.mode() {
        let shape = crate::settings::current().vi.cursors.for_mode(mode);
        let _ = out.write_all(shape.escape().as_bytes());
        let _ = out.flush();
    }
}

/// Compute 1-based pinned prompt top row when bottom-pinning is active.
pub(super) fn compute_pinned_top(
    parts: &crate::prompt::parts::PromptParts,
    session: &Session,
    assist: &mut dyn Assist,
    output_row: &mut Option<usize>,
    out: &mut dyn std::io::Write,
) -> Option<usize> {
    if crate::prompt::parts::effective_position() == crate::prompt::parts::PromptPosition::Top {
        crate::prompt::parts::set_pinned_bounds(0, 0);
        return None;
    }
    let placed = draw_parts(parts, session, assist, true);
    let term_rows = crate::dropdown::width::terminal_rows().max(1);
    let framed = crate::prompt::parts::frame_margins();
    let bottom_pad = usize::from(framed);
    let top_pad = usize::from(framed);
    let target = term_rows
        .saturating_sub(placed.rows.saturating_sub(1) + bottom_pad)
        .max(1 + top_pad);
    let limit = target.saturating_sub(top_pad);
    if let Some(out_r) = *output_row
        && out_r > limit
    {
        let need = out_r - limit;
        let _ = out.write_all(format!("\x1b[{term_rows};1H{}", "\r\n".repeat(need)).as_bytes());
        let _ = out.flush();
        *output_row = Some(limit);
    }
    crate::prompt::parts::set_pinned_bounds(target, output_row.unwrap_or(1));
    Some(target)
}

/// Hit-test a mouse press against clickable prompt regions or move cursor inside the input line.
#[allow(clippy::too_many_arguments)]
pub(super) fn handle_mouse(
    event: crate::term::mouse::Event,
    fd: i32,
    keys: &mut Keys,
    at_row: usize,
    pinned_top: Option<usize>,
    top_rows: usize,
    parts: &crate::prompt::parts::PromptParts,
    regions: &[crate::prompt::parts::ClickRegion],
    session: &mut Session,
    assist: &mut dyn Assist,
) -> super::ClickOutcome {
    if !event.pressed {
        return super::ClickOutcome::Unhandled;
    }
    let (sem_clicks, leg_clicks) = crate::term::capability::snapshot().effective_clicks();
    let rel_row = if sem_clicks {
        event.row
    } else if leg_clicks {
        if let Some(pin) = pinned_top {
            let Some(r) = event.row.checked_sub(pin.saturating_sub(1)) else {
                return super::ClickOutcome::Unhandled;
            };
            r
        } else {
            let (position, pending) = crate::term::mouse::cursor_position(fd);
            keys.extend_pending(pending);
            let Some((cursor_row, _)) = position else {
                return super::ClickOutcome::Unhandled;
            };
            let lead = active_lead();
            let top = cursor_row.saturating_sub(at_row.saturating_sub(lead));
            let Some(r) = event.row.checked_sub(top) else {
                return super::ClickOutcome::Unhandled;
            };
            r
        }
    } else {
        return super::ClickOutcome::Unhandled;
    };

    if let Some(hit) = crate::prompt::parts::hit_test(regions, rel_row, event.column) {
        let button = match event.button {
            crate::term::mouse::Button::Left => "left",
            crate::term::mouse::Button::Middle => "middle",
            crate::term::mouse::Button::Right => "right",
            crate::term::mouse::Button::Other(_) => "other",
        };
        let click = super::PromptClickEvent {
            region: hit.id.clone(),
            value: hit.value.clone(),
            slot: hit.slot.clone(),
            button,
            row: rel_row,
            col: event.column,
            region_col: hit.col,
            region_width: hit.len,
            shift: event.shift,
            alt: event.alt,
            ctrl: event.ctrl,
        };
        let outcome = assist.prompt_click(&click, &session.buffer.text(), session.buffer.cursor());
        if !matches!(outcome, super::ClickOutcome::Unhandled) {
            return outcome;
        }
    }

    if event.button == crate::term::mouse::Button::Left
        && !event.shift
        && !event.alt
        && !event.ctrl
        && let Some(input_row) = rel_row.checked_sub(top_rows)
    {
        let cursor = layout::cursor_for_cell(
            &parts.left,
            &session.buffer.text(),
            terminal_cols(),
            input_row,
            event.column,
        );
        session.buffer.set_cursor(cursor);
    }
    super::ClickOutcome::Unhandled
}

/// Clear active prompt layers and erase the terminal display.
pub(super) fn clear_screen(
    out: &mut dyn std::io::Write,
    layers: &mut crate::prompt::layer::PromptLayerEmitter,
) {
    let cleared = layers.clear_all();
    if !cleared.is_empty() {
        let _ = out.write_all(cleared.as_bytes());
    }
    let _ = out.write_all(b"\x1b[H\x1b[2J");
}

/// Clear active layers and park cursor at the prompt origin before switching language.
#[allow(clippy::too_many_arguments)]
pub(super) fn toggle_language(
    out: &mut dyn std::io::Write,
    at_row: usize,
    parts: &crate::prompt::parts::PromptParts,
    session: &Session,
    assist: &mut dyn Assist,
    synchronized: bool,
    layers: &mut crate::prompt::layer::PromptLayerEmitter,
) -> Outcome {
    crate::prompt::parts::set_pinned_bounds(0, 0);
    let placed = draw_parts(parts, session, assist, true);
    let mut frame = layers.clear_all();
    frame.push_str(&crate::vi::back_to_insert(session.vi.is_some()));
    frame.push_str(&screen::redraw(at_row, &placed.text, into_at(&placed)));
    let _ = out.write_all(crate::paint::Frame::new(&frame, synchronized).as_bytes());
    if placed.cursor_row > 0 {
        let _ = out.write_all(format!("\x1b[{}A", placed.cursor_row).as_bytes());
    }
    let _ = out.write_all(b"\r");
    let _ = out.flush();
    Outcome::ToggleLanguage {
        text: session.buffer.text(),
        cursor: session.buffer.cursor(),
    }
}

/// A line from stdin, for when there is no terminal to edit on.
pub(super) fn read_plain(prompt: &str) -> Outcome {
    // The prompt is written only for a terminal that cannot be edited on — `TERM=dumb`, a serial
    // console, a `screen` session someone has told to be simple. Down an ordinary pipe it is not
    // written at all: the shell is being driven by a script, and a prompt interleaved with the
    // output would be noise in the middle of the data.
    if std::env::var("TERM").as_deref() == Ok("dumb") {
        print!("{prompt}");
        let _ = std::io::Write::flush(&mut std::io::stdout());
    }
    let mut line = String::new();
    match std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line) {
        Ok(0) | Err(_) => Outcome::Eof,
        Ok(_) => {
            while line.ends_with('\n') || line.ends_with('\r') {
                line.pop();
            }
            Outcome::Line(line)
        }
    }
}

/// The first word of a suggestion, with the whitespace that follows it.
///
/// Accepting "one word" of `--example foo` should leave the cursor after the space, ready for the
/// next word — stopping before it would make the second press insert a leading space.
pub(super) fn first_word(hint: &str) -> String {
    let trimmed = hint.trim_start();
    let lead = hint.len() - trimmed.len();
    let end = trimmed
        .find(char::is_whitespace)
        .map(|at| {
            let rest = &trimmed[at..];
            at + rest.len() - rest.trim_start().len()
        })
        .unwrap_or(trimmed.len());
    hint[..lead + end].to_string()
}
