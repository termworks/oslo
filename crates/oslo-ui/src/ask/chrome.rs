//! What a widget is wrapped in: the legend, a border, the whole screen, and where on it.
//!
//! Every widget in this module draws a *frame* — rows joined by `\r\n` — and hands it to
//! `super::Inline`. This sits between: it takes that frame and decides what surrounds it.
//!
//! Four questions, and they compose:
//!
//! * **legend** — the `↑↓ move • enter choose` row. On by default, because a prompt whose keys you
//!   have to guess is one you leave by closing the window. Off for a widget embedded in something
//!   that explains itself.
//! * **border** — a box, either hugging the content or drawn to the full width of the terminal.
//!   Content-width is right for a prompt in a transcript; full-width is right for a heading, and is
//!   the only one that looks deliberate on a screen with nothing else on it.
//! * **fullscreen** — the alternate screen, which a terminal keeps separate from the scrollback.
//!   Entering and leaving are one escape each, and leaving restores the transcript exactly, which
//!   is the whole reason to use it rather than clearing.
//! * **alignment** — only meaningful once there is a screen to be somewhere on. Top-left is where
//!   everything already was; centring is what makes a small widget on a big screen look placed
//!   rather than stranded.
//!
//! # Why this is not five copies
//!
//! `footer` already exists because each widget appending its own keys drifted — `confirm` had the
//! question, the buttons and the keys on one line while its siblings had three. This is the same
//! argument one level out: a border that hugs in one widget and hugs-plus-one in another is not a
//! style, it is a bug nobody can name.

use super::style::Border;
use crate::dropdown::width;
use crate::theme::{self, Style};

/// How wide a border is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fit {
    /// As wide as the widest row inside it.
    #[default]
    Content,
    /// The full width of the terminal.
    Full,
}

impl Fit {
    pub fn parse(name: &str) -> Option<Fit> {
        Some(match name.trim() {
            "content" | "fit" | "hug" => Fit::Content,
            "full" | "terminal" | "wide" => Fit::Full,
            _ => return None,
        })
    }
}

/// Where the frame sits. Only meaningful in [`Chrome::fullscreen`] for the vertical axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Place {
    #[default]
    Start,
    Center,
    End,
}

impl Place {
    /// `left`/`top` and `right`/`bottom` are the same two ends under different names, so one parser
    /// answers for both axes and a caller cannot write `align_y = "left"` and be quietly obeyed.
    pub fn parse(name: &str) -> Option<Place> {
        Some(match name.trim() {
            "start" | "left" | "top" => Place::Start,
            "center" | "centre" | "middle" => Place::Center,
            "end" | "right" | "bottom" => Place::End,
            _ => return None,
        })
    }

    /// How many cells of padding go before the content, given the room to spare.
    fn offset(self, slack: usize) -> usize {
        match self {
            Place::Start => 0,
            Place::Center => slack / 2,
            Place::End => slack,
        }
    }
}

/// Everything that surrounds a widget's own rows.
#[derive(Debug, Clone)]
pub struct Chrome {
    /// Whether to draw the key legend. See the module note.
    pub legend: bool,
    pub border: Border,
    pub border_style: Style,
    pub fit: Fit,
    /// Blank rows between the content and the legend's rule.
    ///
    /// One by default. Run together, the thing you are answering and the note *about* the widget
    /// read as one block and the eye has to work out which part is which.
    pub legend_gap: usize,
    /// Blank columns inside the border, each side.
    pub padding_x: usize,
    /// Blank rows inside the border, top and bottom.
    pub padding_y: usize,
    /// Draw on the alternate screen, which the terminal keeps out of the scrollback.
    pub fullscreen: bool,
    pub align_x: Place,
    pub align_y: Place,
    /// Optional 0-based left column to anchor the widget flush with a prompt region.
    pub anchor_x: Option<usize>,
    /// Connect the widget edge flush to the prompt row without wiping surrounding columns.
    pub attach: bool,
    /// Optional solid background fill applied across padding, borders, and row fill.
    pub bg: Option<crate::theme::Color>,
}

impl Default for Chrome {
    fn default() -> Chrome {
        Chrome {
            // On, because that is what every widget did before there was a choice, and the row it
            // costs is cheaper than a prompt nobody can leave.
            legend: true,
            border: Border::None,
            border_style: Style::default(),
            fit: Fit::Content,
            legend_gap: 1,
            // A box whose text touches its own walls looks like a mistake, and one cell is what
            // every other box-drawing tool settles on. Vertical padding is off: a widget is
            // already several rows tall and two more is a lot of screen for a prompt.
            padding_x: 1,
            padding_y: 0,
            fullscreen: false,
            align_x: Place::Start,
            align_y: Place::Start,
            anchor_x: None,
            attach: false,
            bg: None,
        }
    }
}

impl Chrome {
    /// Whether anything here changes how the frame is drawn.
    ///
    /// The common case is "no", and it is worth answering cheaply: a widget with default chrome
    /// must cost exactly what it cost before this module existed.
    pub fn is_plain(&self) -> bool {
        !self.fullscreen
            && self.border == Border::None
            && self.align_x == Place::Start
            && self.anchor_x.is_none()
            && !self.attach
            && self.bg.is_none()
    }

    /// Cells of padding inside the border, each side. Also applied when a solid `bg` is set.
    fn pad_x(&self) -> usize {
        match self.border {
            Border::None if self.bg.is_none() => 0,
            _ => self.padding_x,
        }
    }

    fn pad_y(&self) -> usize {
        match self.border {
            Border::None if self.bg.is_none() => 0,
            _ => self.padding_y,
        }
    }

    /// How many rows the legend block adds: the gap, the rule and the keys.
    ///
    /// Zero with the legend off, so turning it off gives a list those rows back rather than leaving
    /// a hole where they were. Widgets size their window against this.
    pub fn legend_rows(&self) -> usize {
        match self.legend {
            false => 0,
            true => self.legend_gap + 2,
        }
    }

    /// Every row the chrome adds around a frame, for a caller sizing its window.
    pub fn extra_rows(&self) -> usize {
        let border = match self.border {
            Border::None => 0,
            _ => 2,
        };
        self.legend_rows() + border + self.pad_y() * 2
    }

    /// Cells a row has across, once the border and the padding have taken theirs.
    ///
    /// A widget that wants full-width rows — a stripe or a selection reaching both edges — has to
    /// know this before it paints, and only the chrome knows what it is about to take. Guessing
    /// `terminal_cols() - 2` is what left striped rows running under the right-hand border.
    ///
    /// One cell is held back for the same reason `inside_width` holds one: a row exactly
    /// as wide as the terminal leaves the cursor in the auto-wrap pending state, and the `\r\n`
    /// after it then costs two rows instead of one.
    pub fn room(&self) -> usize {
        let border = match self.border {
            Border::None => 0,
            _ => 2,
        };
        width::terminal_cols()
            .saturating_sub(border + self.pad_x() * 2 + 1)
            .max(1)
    }

    /// Wrap `frame` in whatever this asks for, and put `keys` under it.
    ///
    /// **The legend is built here rather than by the widget**, and that is what makes its rule the
    /// right width: the rule has to span the finished box, which is not known until the legend's
    /// own width has been counted. A widget appending its own footer could only measure the content
    /// above it, so inside a border the rule came out a fifth of the width and read as damage.
    /// Wrap `frame` and report `(wrapped, anchor_col, box_width)` when anchored/attached.
    pub fn wrap_placed(
        &self,
        frame: &str,
        keys: &[(&str, &str)],
    ) -> (String, Option<(usize, usize)>) {
        let lead = frame.starts_with("\r\n");
        let mut rows = rows_of(frame);
        if lead && rows.first().is_some_and(|first| first.is_empty()) {
            rows.remove(0);
        }

        let legend = self.legend && !keys.is_empty();
        if legend {
            rows.extend(std::iter::repeat_n(String::new(), self.legend_gap));
            rows.push(String::new());
            rows.push(legend_text(keys));
        }

        let inside = self.inside_width(&rows);
        let mut rule_at = None;
        if legend {
            let at = rows.len() - 2;
            rows[at] = self.rule(inside);
            rule_at = Some(at + self.pad_y());
        }

        let rows = self.padded(rows, inside);
        let rows = match self.border {
            Border::None => rows,
            border => self.boxed(&rows, border, inside + self.pad_x() * 2, rule_at),
        };
        let widest = rows.iter().map(|r| printed(r)).max().unwrap_or(0);
        if let Some(x) = self.anchor_x
            && self.attach
            && crate::prompt::parts::pinned_bounds().0 > 2
        {
            let col = x.min(width::terminal_cols().saturating_sub(widest));
            let body = rows.join("\r\n");
            let text = match lead {
                true => format!("\r\n{body}"),
                false => body,
            };
            return (text, Some((col, widest)));
        }
        let rows = self.indent(rows);

        let body = rows
            .iter()
            .map(|row| format!("\r\x1b[K{row}"))
            .collect::<Vec<_>>()
            .join("\r\n");
        let text = match lead {
            true => format!("\r\n{body}"),
            false => body,
        };
        (text, None)
    }

    pub fn wrap(&self, frame: &str, keys: &[(&str, &str)]) -> String {
        self.wrap_placed(frame, keys).0
    }

    /// The width the content is laid out to, before padding and border.
    fn inside_width(&self, rows: &[String]) -> usize {
        let widest = rows.iter().map(|r| printed(r)).max().unwrap_or(0);
        match self.fit {
            Fit::Content => widest,
            // The terminal, less the two border columns, the padding each side, **and one cell
            // more**.
            //
            // That last cell is not timidity. A row whose printed width is exactly the terminal's
            // leaves the cursor in the auto-wrap pending state, and the `\r\n` that follows then
            // costs two rows rather than one — so `Panel` reserves N rows, the terminal consumes
            // 2N, and the bottom of the box is scrolled away. The symptom is a missing
            // bottom-right corner, and then a missing bottom edge entirely.
            Fit::Full => width::terminal_cols()
                .saturating_sub(3 + self.pad_x() * 2)
                .max(widest),
        }
    }

    /// The tear-off rule above the legend, exactly as wide as the space it sits in.
    ///
    /// `- ` rather than `─`, so it reads as a tear-off rather than as a second border. Cut to the
    /// width and any trailing space dropped: turning that space into a dash gave `- - - --` on an
    /// even width, which reads as a typo.
    fn rule(&self, inside: usize) -> String {
        let pattern: String = "- "
            .repeat(inside.div_ceil(2))
            .chars()
            .take(inside)
            .collect();
        let muted = theme::current().ui.muted;
        muted.paint(pattern.trim_end(), theme::depth())
    }

    /// Every row to the same width, plus the blank rows above and below.
    ///
    /// Done here rather than inside `boxed` so that an *unbordered* frame is squared off too — a
    /// block that is not rectangular shears the moment `align_x` moves it.
    fn padded(&self, rows: Vec<String>, inside: usize) -> Vec<String> {
        let depth = theme::depth();
        let paint_bg = |s: &str| match self.bg {
            Some(c) if !s.is_empty() => Style {
                bg: Some(c),
                ..Style::default()
            }
            .paint(s, depth),
            _ => s.to_string(),
        };
        let side = paint_bg(&" ".repeat(self.pad_x()));
        let blank = paint_bg(&" ".repeat(inside + self.pad_x() * 2));
        let mut out = Vec::with_capacity(rows.len() + self.pad_y() * 2);
        out.extend(std::iter::repeat_n(blank.clone(), self.pad_y()));
        for row in rows {
            let fill = inside.saturating_sub(printed(&row));
            let tail = paint_bg(&" ".repeat(fill));
            out.push(format!("{side}{row}{tail}{side}"));
        }
        out.extend(std::iter::repeat_n(blank, self.pad_y()));
        out
    }

    /// The rows a bordered frame has. `width` is the inside, padding included.
    ///
    /// `rule_at` is the row that separates the content from the legend. Inside a box it is drawn
    /// as a line between the two side walls, because a dashed rule that stops short of them reads
    /// as a rendering fault rather than as a separator.
    fn boxed(
        &self,
        rows: &[String],
        border: Border,
        width: usize,
        rule_at: Option<usize>,
    ) -> Vec<String> {
        let Some(glyphs) = border.glyphs() else {
            return rows.to_vec();
        };
        let [
            top_left,
            top_right,
            bottom_left,
            bottom_right,
            horizontal,
            vertical,
            left_tee,
            right_tee,
        ] = glyphs;
        let depth = theme::depth();
        let mut bstyle = self.border_style;
        if bstyle.bg.is_none() {
            bstyle.bg = self.bg;
        }
        let paint = |s: &str| bstyle.paint(s, depth);

        let rule = horizontal.repeat(width);
        let attach_bottom = self.attach && crate::prompt::parts::pinned_bounds().0 > 2;
        let mut out = Vec::with_capacity(rows.len() + 2);
        out.push(paint(&format!("{top_left}{rule}{top_right}")));
        for (at, row) in rows.iter().enumerate() {
            match rule_at == Some(at) {
                true => out.push(paint(&format!("{left_tee}{rule}{right_tee}"))),
                false => out.push(format!("{}{row}{}", paint(vertical), paint(vertical))),
            }
        }
        if !attach_bottom {
            out.push(paint(&format!("{bottom_left}{rule}{bottom_right}")));
        }
        out
    }

    /// Move the whole frame right, if it was asked to sit somewhere other than the left edge.
    fn indent(&self, rows: Vec<String>) -> Vec<String> {
        let widest = rows.iter().map(|r| printed(r)).max().unwrap_or(0);
        let offset = if let Some(x) = self.anchor_x {
            let slack = width::terminal_cols().saturating_sub(widest + 1);
            x.min(slack)
        } else if self.align_x != Place::Start {
            let slack = width::terminal_cols().saturating_sub(widest);
            self.align_x.offset(slack)
        } else {
            return rows;
        };
        let lead = " ".repeat(offset);
        rows.into_iter().map(|row| format!("{lead}{row}")).collect()
    }

    /// The blank rows that go above the frame to place it vertically.
    ///
    /// Only on the alternate screen: inline, the widget is already at the cursor and pushing it
    /// down would just scroll the transcript.
    pub fn top_margin(&self, frame_rows: usize) -> usize {
        if !self.fullscreen || self.align_y == Place::Start {
            return 0;
        }
        let slack = width::terminal_rows().saturating_sub(frame_rows);
        self.align_y.offset(slack)
    }
}

/// The rows of a frame, with the redraw escapes stripped and tabs expanded.
fn rows_of(frame: &str) -> Vec<String> {
    frame
        .split("\r\n")
        .map(|row| {
            let row = row.trim_start_matches('\r');
            untabbed(row.strip_prefix("\x1b[K").unwrap_or(row))
        })
        .collect()
}

/// Tabs replaced by the spaces they would have printed as.
///
/// A tab is one character but eight columns, so a row containing one measures narrower than it
/// draws and then runs past the right wall of its own box. Nothing downstream can correct for
/// that — the terminal, not the frame, decides where a tab lands — so the tab is spent here,
/// while the row is still the only thing on it.
fn untabbed(row: &str) -> String {
    if !row.contains('\t') {
        return row.to_string();
    }
    const STOP: usize = 8;
    let mut out = String::with_capacity(row.len());
    let mut col = 0usize;
    let mut chars = row.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\t' => {
                let spaces = STOP - col % STOP;
                out.push_str(&" ".repeat(spaces));
                col += spaces;
            }
            '\x1b' => {
                out.push(c);
                // An escape occupies no column; copy it through to its final byte.
                if chars.peek() == Some(&'[') {
                    out.push(chars.next().unwrap_or('['));
                    for c in chars.by_ref() {
                        out.push(c);
                        if !c.is_ascii_digit() && c != ';' {
                            break;
                        }
                    }
                } else if let Some(c) = chars.next() {
                    out.push(c);
                }
            }
            _ => {
                out.push(c);
                col += printed(&c.to_string());
            }
        }
    }
    out
}

/// A row's width in cells, ignoring colour.
fn printed(row: &str) -> usize {
    crate::prompt::printed_width(row)
}

/// Enter the alternate screen: a second buffer the terminal keeps out of the scrollback.
///
/// `?1049h` saves the cursor and switches; `?1049l` switches back and restores it, which is what
/// makes leaving put the transcript back exactly rather than approximately. `?25l` hides the
/// cursor, because a widget draws its own.
pub fn enter_fullscreen() {
    super::show("\x1b[?1049h\x1b[?25l\x1b[H");
}

/// Leave it, putting back everything that was on screen before.
pub fn leave_fullscreen() {
    super::show("\x1b[?25h\x1b[?1049l");
}

#[cfg(test)]
mod tests;

/// `key what` pairs joined by ` • `, dim.
///
/// Lives here rather than in `super` because the rule above it has to be sized against it, and the
/// two were in different files for exactly as long as the rule was the wrong width.
pub(crate) fn legend_text(keys: &[(&str, &str)]) -> String {
    let ui = theme::current().ui;
    let depth = theme::depth();
    let parts: Vec<String> = keys
        .iter()
        .map(|(key, what)| {
            format!(
                "{} {}",
                ui.accent.paint(key, depth),
                ui.muted.paint(what, depth)
            )
        })
        .collect();
    parts.join(&ui.muted.paint(" • ", depth))
}
