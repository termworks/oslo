//! Computes the cell layout of an edited row.
//!
//! Given a prompt, the text, where the cursor is in it, a ghost hint and the terminal width:
//! how many rows the block occupies, and which row and column the cursor sits in. The caller
//! turns that into escapes with [`crate::paint`]'s discipline — reserve first, then
//! draw, never the shared save slot.
//!
//! # Cells, not characters
//!
//! A character is not a cell: `日` is two, a combining mark is none, and an emoji is two. Widths
//! come from [`crate::dropdown::display_width`], which already handles those and
//! skips SGR escapes — so a coloured prompt measures as what it prints.
//!
//! # The pending wrap
//!
//! A row filled exactly to the last column keeps a pending wrap. Row counts use
//! [`super::super::dropdown::physical_rows`] to preserve that state.

use crate::dropdown::{display_width, physical_rows};
use crate::edit::display::DisplayMap;

/// Everything the row is drawn from.
#[derive(Debug, Clone, Default)]
pub struct Row<'a> {
    /// Optional active-only divider hairline drawn above `prompt_mark`.
    pub divider: &'a str,
    /// Optional top info row left content (row 0 above the input row).
    pub top_left: &'a str,
    /// Optional top info row right content, flush against the right edge.
    pub top_right: &'a str,
    /// The prompt, escapes and all. Measured by what it prints.
    pub prompt: &'a str,
    /// The line as it should appear — already highlighted, if it is going to be.
    pub text: &'a str,
    /// The same line without colour, for measuring and for slicing at the cursor.
    pub plain: &'a str,
    /// Cursor position as a **character** index into `plain`.
    pub cursor: usize,
    /// Ghost text shown after the line, already styled. Never counted as part of the answer.
    pub hint: &'a str,
    /// Drawn hard against the right edge of the input row, when it fits.
    pub right: &'a str,
    /// Optional dimmed contextual footer drawn one row below the input.
    pub footer: &'a str,
    pub cols: usize,
    /// Blank rows above the prompt, drawn as part of this block.
    pub lead: usize,
    /// `OSC 133;A`, drawn on the block's first row. Empty when the terminal takes no marks.
    pub prompt_mark: &'a str,
    /// `OSC 133;B`, drawn where the prompt ends and the text begins.
    pub input_mark: &'a str,
}

/// Where the row's cells landed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Placed {
    /// What to write, starting from column 0 of the prompt's row.
    pub text: String,
    /// Screen rows the whole block occupies, at least 1.
    pub rows: usize,
    /// Which of those rows the cursor is on, counting from the first.
    pub cursor_row: usize,
    /// Which column, counting from 0.
    pub cursor_col: usize,
    /// Rows occupied by `divider` above `OSC 133;A`.
    pub divider_rows: usize,
    /// Rows occupied by `top_left`/`top_right` above the input row.
    pub top_rows: usize,
    /// 0-based column where `top_right` was placed, if drawn.
    pub top_right_col: Option<usize>,
    /// 0-based column where `right` was placed, if drawn.
    pub right_col: Option<usize>,
    /// Rows occupied by `footer` below the input row.
    pub footer_rows: usize,
}

/// How wide the prompt prints.
pub fn prompt_width(prompt: &str) -> usize {
    display_width(prompt)
}

fn advance_cells(start: usize, text: &str, cols: usize) -> usize {
    let plain = crate::dropdown::width::without_escapes(text);
    super::display::advance_cells(start, &plain, cols)
}

pub fn cursor_for_cell(
    prompt: &str,
    raw: &str,
    cols: usize,
    target_row: usize,
    target_col: usize,
) -> usize {
    let prompt_cells = advance_cells(0, prompt, cols.max(1));
    DisplayMap::new(raw).cursor_for_cell(prompt_cells, cols, target_row, target_col)
}

/// Screen `(row, col)` inside the prompt block for character offset `cursor` in `plain`.
pub fn cell_at(
    prompt: &str,
    plain: &str,
    cursor: usize,
    cols: usize,
    lead: usize,
) -> (usize, usize) {
    let cols = cols.max(1);
    let prompt_cells = advance_cells(0, prompt, cols);
    let before: String = plain.chars().take(cursor).collect();
    let cells = advance_cells(prompt_cells, &before, cols);
    match cells {
        0 => (lead, 0),
        n => (physical_rows(n, cols) - 1 + lead, (n - 1) % cols + 1),
    }
}

/// Lay the row out.
pub fn place(row: &Row) -> Placed {
    let cols = row.cols.max(1);
    let prompt_cells = advance_cells(0, row.prompt, cols);

    let before: String = row.plain.chars().take(row.cursor).collect();
    let cursor_cells = advance_cells(prompt_cells, &before, cols);

    let line_cells = advance_cells(prompt_cells, row.plain, cols);
    let used = advance_cells(line_cells, row.hint, cols);

    let mut out = String::new();
    for _ in 0..row.lead {
        out.push_str("\r\n");
    }
    out.push_str(row.prompt_mark);
    let mut divider_rows = 0usize;
    if !row.divider.is_empty() {
        out.push_str(&clip_ansi(row.divider, cols));
        out.push_str("\r\n");
        divider_rows = 1;
    }

    let mut top_rows = 0usize;
    let mut top_right_col = None;
    if !row.top_left.is_empty() || !row.top_right.is_empty() {
        let top_used = advance_cells(0, row.top_left, cols);
        out.push_str(row.top_left);
        if !row.top_right.is_empty() && top_used < cols {
            let right_cells = display_width(row.top_right);
            if right_cells < cols - top_used {
                let col = cols - right_cells + 1;
                out.push_str(&format!("\x1b[{col}G"));
                out.push_str(row.top_right);
                top_right_col = Some(col - 1);
            }
        }
        out.push_str("\r\n");
        top_rows = physical_rows(top_used.max(1), cols);
    }

    out.push_str(row.prompt);
    out.push_str(row.input_mark);
    if row.text.contains('\n') {
        for (idx, part) in row.text.split('\n').enumerate() {
            if idx > 0 {
                out.push_str("\r\n");
            }
            out.push_str(part);
        }
    } else {
        out.push_str(row.text);
    }
    out.push_str(row.hint);

    let mut right_col = None;
    if !row.right.is_empty() && used < cols {
        let right_cells = display_width(row.right);
        if right_cells < cols - used {
            let col = cols - right_cells + 1;
            out.push_str(&format!("\x1b[{col}G"));
            out.push_str(row.right);
            right_col = Some(col - 1);
        }
    }

    let input_rows = physical_rows(used, cols);
    let mut footer_rows = 0usize;
    if !row.footer.is_empty() {
        out.push_str("\r\n");
        out.push_str(&clip_ansi(row.footer, cols));
        footer_rows = 1;
    }

    let rows = row.lead + divider_rows + top_rows + input_rows + footer_rows;
    let (cursor_row, cursor_col) = match cursor_cells {
        0 => (row.lead + divider_rows + top_rows, 0),
        n => (
            physical_rows(n, cols) - 1 + row.lead + divider_rows + top_rows,
            (n - 1) % cols + 1,
        ),
    };

    Placed {
        text: out,
        rows,
        cursor_row,
        cursor_col,
        divider_rows,
        top_rows,
        top_right_col,
        right_col,
        footer_rows,
    }
}

/// Clip an ANSI-styled single-line string to `max_cols` visible cells, preserving SGR escapes.
fn clip_ansi(s: &str, max_cols: usize) -> String {
    let mut out = String::new();
    let mut cols = 0usize;
    let mut chars = s.chars().peekable();
    let mut had_escape = false;
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            had_escape = true;
            out.push(c);
            if matches!(chars.peek(), Some('[')) {
                out.push(chars.next().unwrap());
                for ch in chars.by_ref() {
                    out.push(ch);
                    if ('@'..='~').contains(&ch) {
                        break;
                    }
                }
            }
            continue;
        }
        if c == '\n' || c == '\r' {
            break;
        }
        let w = crate::dropdown::display_width(&c.to_string());
        if cols + w > max_cols {
            break;
        }
        cols += w;
        out.push(c);
    }
    if had_escape {
        out.push_str("\x1b[0m");
    }
    out
}

#[cfg(test)]
#[path = "layout/tests.rs"]
mod tests;
