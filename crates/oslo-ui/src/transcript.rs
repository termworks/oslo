//! What a finished line leaves on the screen, and how a terminal is told where it is.
//!
//! The drawing itself is [`crate::edit::screen::transcript`]. This holds the two things around it:
//! who renders the block, and the escape sequence that says "the block starts here".
//!
//! # Why a renderer slot rather than a call
//!
//! The block may be drawn by another program — `oslo.transcript.command` — and running programs is
//! `oslo-runtime`'s business, not the line editor's. So the editor asks a function that startup
//! installed, exactly as [`oslo_base::background`] is given its servicer. With nothing installed,
//! the rule from the settings is used, which is the whole of the simple case.
//!
//! # The marks, and why they are oslo's own number
//!
//! A transcript already sits inside `OSC 133`'s marked region — between `B`, the start of input,
//! and `C`, the start of output — so a terminal can already fold a whole command with `A`…`D`.
//! What it cannot do is tell the *frame* apart from the prompt, which is what folding everything
//! **except** the rule-and-brackets header needs.
//!
//! `OSC 133` is not the place to say that: its vocabulary is shared with every other shell, and a
//! key oslo invented there would be a key those shells' terminals have to guess at. hexe made the
//! same call for its palette protocol and for the same reason — its own number, adjacent to 133,
//! with 133 explicitly reserved. This is the sibling of that decision.
//!
//! ```text
//! ESC ] 44402 ; frame ; begin ; aid=<session> ST
//! ------------------------------[ cargo test --lib ]---
//! ESC ] 44402 ; frame ; end ; aid=<session> ST
//! ```
//!
//! **Verb first, like hexe's.** `frame` is the only one today; a later `fold` or `title` is another
//! verb rather than another number, and a terminal that does not know a verb ignores the sequence
//! whole, which is what every terminal already does with an OSC it has never heard of.

use std::sync::OnceLock;

/// What a renderer is told about the row it is drawing.
///
/// Everything oslo knows and the tool cannot: how wide the row may be, and whether this is the
/// first row of the command or one hanging under it. Not the clock — a tool that draws can read
/// that for itself.
pub struct Row<'a> {
    pub text: &'a str,
    pub cols: usize,
    /// The first row draws the rule; the rest are indented under it and draw only their brackets.
    pub first: bool,
}

/// Draws one row of the block. Installed once, by startup.
type Renderer = Box<dyn Fn(&Row<'_>) -> Option<String> + Send + Sync>;

static RENDERER: OnceLock<Renderer> = OnceLock::new();

/// Install the renderer. The first call wins; a later one is ignored rather than panicking, which
/// is [`oslo_base::background::install`]'s rule and for the same reason.
pub fn install(renderer: impl Fn(&Row<'_>) -> Option<String> + Send + Sync + 'static) {
    let _ = RENDERER.set(Box::new(renderer));
}

/// What another program says **one row** of the block should read, if one is installed and answered.
///
/// **The whole row, one at a time.** A renderer draws everything the row shows — the rule, the
/// brackets, the command, and the colour of all three. That is the point of having one: a tool
/// whose job is how things look should not be handed only the text and told what colour the line
/// around it will be.
///
/// What it does not decide is *geometry*. oslo hands it the width and says whether this row leads
/// with a rule, because oslo is what knows the terminal and what has to make a pasted command's
/// rows line up. A row that comes back wider than [`Row::cols`] is the renderer's mistake to see.
///
/// One row at a time, because a renderer is line-oriented — pixy refuses a control byte in a
/// rendered string outright — so "here is a pasted command, newlines and all" is not a contract
/// such a tool can meet. Trailing line endings are cut for the same reason: a program that prints a
/// line ends it, and the caller is about to end it again.
///
/// `None` sends the caller back to the prefix and the row as it was typed, which is also what a
/// renderer that failed or overran means: a transcript is not worth losing a command's frame over.
pub fn rendered(row: &Row<'_>) -> Option<String> {
    let text = RENDERER.get()?(row)?;
    let text = text.trim_end_matches(['\r', '\n']);
    (!text.is_empty()).then(|| text.to_string())
}

/// The time to stamp a frame with.
///
/// **The clock, not a duration.** A transcript is drawn between Enter and the command starting, so
/// nothing about how the command *went* exists yet — not its status, not how long it took. What
/// does exist is the moment it was run, which is what makes a scrollback readable an hour later.
///
/// `%H:%M:%S` because seconds are the difference between "a while ago" and "just now" when reading
/// back a session.
pub fn stamp() -> String {
    oslo_base::clock::local("%H:%M:%S")
}

/// The OSC number the marks are written with.
///
/// `$OSLO_TRANSCRIPT_OSC` first, then the setting, then `44402`.
pub fn osc() -> u32 {
    if let Ok(text) = std::env::var("OSLO_TRANSCRIPT_OSC")
        && let Ok(number) = text.trim().parse::<u32>()
        && usable(number)
    {
        return number;
    }
    let configured = crate::settings::current().transcript.osc;
    match usable(configured) {
        true => configured,
        false => DEFAULT_OSC,
    }
}

/// Aligned with term's `444xx` shell/metadata OSC block (`44400` status, `44401` events).
pub const DEFAULT_OSC: u32 = 44402;

/// Whether a number may be used for transcript frame marks.
fn usable(code: u32) -> bool {
    !matches!(
        code,
        0..=2
            | 4
            | 5
            | 7
            | 9
            | 99
            | 104
            | 105
            | 133
            | 777
            | 1337
            | 44000
            | 44001
            | 44100..=44104
            | 44200..=44205
            | 44300
            | 44400
            | 44401
            | 44500..=44503
            | 44600
    )
}

/// The sequence that opens or closes a transcript block. Empty when marks are off.
pub fn mark(begin: bool) -> String {
    if !crate::marks::enabled() {
        return String::new();
    }
    let code = osc();
    if crate::term::capability::no_osc44xxx() && (44000..=44999).contains(&code) {
        return String::new();
    }
    let edge = match begin {
        true => "begin",
        false => "end",
    };
    format!(
        "\x1b]{code};frame;{edge};aid={}\x1b\\",
        crate::marks::session_aid()
    )
}

#[cfg(test)]
#[path = "transcript/tests.rs"]
mod tests;

/// Whether the cursor is at the top of a blank screen, so the next prompt skips its leading row.
///
/// **A blank row at the top of a cleared screen is a wasted one.** Clearing puts the cursor at row
/// one; a prompt that then writes a blank before itself starts the first line on the second row,
/// which is exactly the space the clear was asked for.
///
/// # One question, and everyone who changes the answer says so
///
/// It used to be set in one place — after a command, from the command's name — and read everywhere,
/// which made it wrong in both directions. It stayed `true` across a blank Enter and a `Ctrl-C`,
/// because neither runs a command, so the prompts after a `clear` lost their blank row until
/// something real was typed. And it stayed `false` through `Ctrl-L`, which is the one case oslo
/// does not have to guess about at all: the editor cleared the screen itself.
///
/// So it is a fact about the screen with two writers rather than a fact about the last command:
/// [`blanked`] when something put the cursor back at the top, [`wrote`] when something did not.
///
/// # The command name is still a guess, and that is a limit worth stating
///
/// For a command, the alternative is asking the terminal where the cursor is — `ESC[?6n` — before
/// every prompt. That is a round trip per prompt on a link that may be slow, in cooked mode, for
/// one blank line. So [`ran`] matches what was *run*: `clear` and `reset`, alone or through `tput`.
/// A screen cleared some other way — a full-screen program that does it on the way out — gets the
/// blank row, which is one cosmetic row rather than a broken prompt.
static BLANK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The screen is blank and the cursor is at the top of it.
pub fn blanked() {
    BLANK.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Something was left on the screen, so the next prompt wants its gap back.
pub fn wrote() {
    BLANK.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// Note what the command was, so the next prompt knows whether the screen is blank.
pub fn ran(command: &str) {
    match clears_the_screen(command) {
        true => blanked(),
        false => wrote(),
    }
}

pub fn clears_the_screen(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    matches!(
        words.as_slice(),
        ["clear"] | ["reset"] | ["tput", "clear"] | ["tput", "reset"]
    )
}

/// Blank rows the prompt block opens with.
///
/// **Part of the block, not printed before it.** A prompt is replaced by being redrawn over from
/// its own first row; anything written outside it survives that. A blank printed ahead of the
/// prompt therefore stranded the old prompt above the new one every time a key bound with `erase`
/// ran a line — the block was taken back and the row above it was not.
///
/// One when a transcript is configured, because the row above the rule is this. None on a screen
/// the last command blanked: the cursor is already at the top, and a row spent there is the space
/// the clear was asked for.
pub fn lead() -> usize {
    if crate::settings::current().transcript.rule.is_empty() {
        return 0;
    }
    let in_hexe =
        std::env::var_os("HEXE_PANE_UUID").is_some() || std::env::var_os("HEXE_INSTANCE").is_some();
    if blank_now() {
        return usize::from(in_hexe);
    }
    if in_hexe { 2 } else { 1 }
}

/// Whether the screen is blank, *without* consuming the answer.
///
/// Read once per drawn frame rather than once per prompt, so taking it here would answer `true` for
/// the first frame and `false` for the next keystroke — and the prompt would grow a row under the
/// cursor as soon as you typed.
fn blank_now() -> bool {
    BLANK.load(std::sync::atomic::Ordering::Relaxed)
}
