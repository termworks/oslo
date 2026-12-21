//! The line being typed: text, cursor, and every edit that can be made to it.
//!
//! Pure. Nothing here reads a key, measures a terminal or writes a byte — an edit is a method on a
//! `Buffer` and its result is the `Buffer`. That is what makes the editor testable without a
//! terminal, which is the whole reason oslo can replace a line editor at all: the parts that are
//! hard to get right are the parts that can be checked in a unit test.
//!
//! # Graphemes, stored as characters
//!
//! The cursor is an index into a `Vec<char>`. A shell line is short, so the copying a `Vec<char>`
//! costs is irrelevant. Cursor indices remain character offsets for the surrounding APIs, but are
//! always clamped to extended-grapheme boundaries. Display *width* is a separate question,
//! answered in [`super::layout`], because one grapheme is not necessarily one cell.
//!
//! # Two kinds of word, on purpose
//!
//! readline has both and scripts' muscle memory depends on the difference:
//!
//! * `M-b` / `M-f` / `M-DEL` move and kill over **alphanumeric** runs, so `foo-bar` is two words.
//! * `C-w` kills back over a **whitespace**-delimited run, so `foo-bar` is one word — which is
//!   what makes it the key for taking back a path you just typed.
//!
//! Collapsing them into one would break one of the two habits, and both are decades old.

use super::display;

/// What kind of character this is, for word motions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    /// A letter or digit — readline's notion of a word character.
    Word,
    /// Punctuation: `-`, `/`, `.`, and everything else.
    Other,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Other
    }
}

/// The line under the cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Buffer {
    chars: Vec<char>,
    /// Index into `chars`, from 0 to `chars.len()` inclusive — the end is a valid cursor.
    cursor: usize,
    /// The last killed text, for `C-y`. One entry rather than readline's ring: the ring's
    /// `M-y` rotate is reached by a vanishing fraction of users, and an unused ring is state
    /// that can still be wrong.
    kill: Vec<char>,
    /// States to go back to, for vi's `u`.
    ///
    /// Snapshots rather than a log of edits, because a line is short and the alternative is an
    /// inverse for every operation — which is a second implementation of editing, and the place
    /// undo bugs come from. Depth is bounded so a long session cannot grow it without limit.
    undo: Vec<(Vec<char>, usize)>,
}

/// How many states `u` can walk back through.
///
/// Vi's own undo is one level; this is more generous because there is no reason not to be, and
/// stops short of unbounded because the stack is per-line state that a paste-heavy line could
/// otherwise grow without anyone noticing.
const UNDO_DEPTH: usize = 128;

impl Buffer {
    pub fn new() -> Buffer {
        Buffer::default()
    }

    /// A buffer holding `text` with the cursor at the end, as reopening a line does.
    pub fn from_text(text: &str) -> Buffer {
        let chars: Vec<char> = text.chars().collect();
        Buffer {
            cursor: chars.len(),
            chars,
            kill: Vec::new(),
            undo: Vec::new(),
        }
    }

    /// Remember the current state, so [`Self::undo`] can come back to it.
    ///
    /// Called *before* a change, by whatever knows where a change begins — which for vi is the
    /// command, not the keystroke: `cwhello<Esc>` is one undo step, not six.
    pub fn snapshot(&mut self) {
        if self
            .undo
            .last()
            .is_some_and(|(text, _)| *text == self.chars)
        {
            // Nothing moved since the last snapshot, so a second one would only make `u` need
            // pressing twice to do anything.
            return;
        }
        self.undo.push((self.chars.clone(), self.cursor));
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
    }

    /// Go back to the last snapshot. Answers whether there was one.
    pub fn undo(&mut self) -> bool {
        let Some((text, cursor)) = self.undo.pop() else {
            return false;
        };
        self.chars = text;
        self.cursor = display::clamp_char_boundary(&self.text(), cursor.min(self.chars.len()));
        true
    }

    /// The character at the cursor, if any — vi asks this constantly.
    pub fn at_cursor(&self) -> Option<char> {
        self.chars.get(self.cursor).copied()
    }

    /// Read a character by index.
    pub fn char_at(&self, at: usize) -> Option<char> {
        self.chars.get(at).copied()
    }

    /// Put the cursor at `at`, clamped to the line.
    pub fn set_cursor(&mut self, at: usize) {
        self.cursor = display::clamp_char_boundary(&self.text(), at.min(self.chars.len()));
    }

    /// Remove `from..to` into the kill buffer, leaving the cursor at `from`.
    ///
    /// Public because vi's operators decide their own range from a motion, where readline's kills
    /// each have one fixed shape.
    pub fn cut(&mut self, from: usize, to: usize) -> bool {
        self.kill_range(from, to)
    }

    /// Copy `from..to` into the kill buffer without removing it — vi's `y`.
    pub fn copy(&mut self, from: usize, to: usize) -> bool {
        let text = self.text();
        let from = display::clamp_char_boundary(&text, from.min(self.chars.len()));
        let to = if to >= self.chars.len() {
            self.chars.len()
        } else {
            display::next_boundary(&text, to.saturating_sub(1))
        };
        if from >= to {
            return false;
        }
        self.kill = self.chars[from..to.min(self.chars.len())].to_vec();
        true
    }

    /// Overwrite the character at the cursor — vi's `r` and replace mode.
    pub fn replace_at_cursor(&mut self, c: char) -> bool {
        if self.cursor >= self.chars.len() {
            return false;
        }
        let end = self.next_grapheme(self.cursor);
        self.chars.splice(self.cursor..end, [c]);
        true
    }

    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn len(&self) -> usize {
        self.chars.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// Replace everything, putting the cursor at `cursor` (clamped).
    ///
    /// Used when a history entry, a finder choice or a key handler supplies a whole new line.
    pub fn set(&mut self, text: &str, cursor: usize) {
        self.chars = text.chars().collect();
        self.cursor = display::clamp_char_boundary(text, cursor.min(self.chars.len()));
    }

    pub fn insert(&mut self, c: char) {
        let intended = self.cursor + 1;
        self.chars.insert(self.cursor, c);
        self.cursor = display::next_boundary(&self.text(), intended.saturating_sub(1));
    }

    /// Insert a run at once — a paste, or an accepted completion.
    ///
    /// One call rather than a loop of [`Self::insert`] because a paste of a thousand characters
    /// should be one shift of the tail, not a thousand.
    pub fn insert_str(&mut self, text: &str) {
        let incoming: Vec<char> = text.chars().collect();
        if incoming.is_empty() {
            return;
        }
        let at = self.cursor;
        self.chars.splice(at..at, incoming.iter().copied());
        let intended = at + incoming.len();
        self.cursor = display::next_boundary(&self.text(), intended.saturating_sub(1));
    }

    /// Delete the character before the cursor. Answers whether there was one.
    pub fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let from = self.previous_grapheme(self.cursor);
        self.chars.drain(from..self.cursor);
        self.cursor = from;
        true
    }

    /// Delete the character under the cursor.
    pub fn delete(&mut self) -> bool {
        if self.cursor >= self.chars.len() {
            return false;
        }
        let end = self.next_grapheme(self.cursor);
        self.chars.drain(self.cursor..end);
        true
    }

    pub fn move_left(&mut self) {
        self.cursor = self.previous_grapheme(self.cursor);
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.chars.len() {
            self.cursor = self.next_grapheme(self.cursor);
        }
    }

    pub fn previous_grapheme(&self, at: usize) -> usize {
        display::previous_boundary(&self.text(), at.min(self.chars.len()))
    }

    pub fn next_grapheme(&self, at: usize) -> usize {
        display::next_boundary(&self.text(), at.min(self.chars.len()))
    }

    pub fn move_graphemes_from(&self, at: usize, count: isize) -> usize {
        display::move_boundaries(&self.text(), at.min(self.chars.len()), count)
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.chars.len();
    }

    /// Move to the previous logical line in a multiline buffer, preserving column offset.
    pub fn move_up(&mut self) -> bool {
        let Some(cur_start) = self.chars[..self.cursor]
            .iter()
            .rposition(|&c| c == '\n')
            .map(|i| i + 1)
        else {
            return false;
        };
        let col = self.cursor - cur_start;
        let prev_end = cur_start - 1;
        let prev_start = self.chars[..prev_end]
            .iter()
            .rposition(|&c| c == '\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let prev_len = prev_end - prev_start;
        self.cursor = display::clamp_char_boundary(&self.text(), prev_start + col.min(prev_len));
        true
    }

    /// Move to the next logical line in a multiline buffer, preserving column offset.
    pub fn move_down(&mut self) -> bool {
        let Some(rel_end) = self.chars[self.cursor..].iter().position(|&c| c == '\n') else {
            return false;
        };
        let cur_start = self.chars[..self.cursor]
            .iter()
            .rposition(|&c| c == '\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let col = self.cursor - cur_start;
        let next_start = self.cursor + rel_end + 1;
        let next_len = self.chars[next_start..]
            .iter()
            .position(|&c| c == '\n')
            .unwrap_or(self.chars.len() - next_start);
        self.cursor = display::clamp_char_boundary(&self.text(), next_start + col.min(next_len));
        true
    }

    /// Where `M-b` lands: back over any run of non-word characters, then over the word itself.
    fn word_start(&self) -> usize {
        let mut at = self.cursor;
        while at > 0 && class(self.chars[at - 1]) != Class::Word {
            at -= 1;
        }
        while at > 0 && class(self.chars[at - 1]) == Class::Word {
            at -= 1;
        }
        display::clamp_char_boundary(&self.text(), at)
    }

    /// Where `M-f` lands: forward over non-word characters, then over the word.
    fn word_end(&self) -> usize {
        let mut at = self.cursor;
        let len = self.chars.len();
        while at < len && class(self.chars[at]) != Class::Word {
            at += 1;
        }
        while at < len && class(self.chars[at]) == Class::Word {
            at += 1;
        }
        if at == self.chars.len() {
            at
        } else {
            display::next_boundary(&self.text(), at.saturating_sub(1))
        }
    }

    /// Where `C-w` reaches: back over whitespace, then over everything that is not whitespace.
    ///
    /// The difference from [`Self::word_start`] is the whole point — `C-w` after typing
    /// `/usr/local/bin` takes all of it, and `M-DEL` takes only `bin`.
    fn space_word_start(&self) -> usize {
        let mut at = self.cursor;
        while at > 0 && class(self.chars[at - 1]) == Class::Space {
            at -= 1;
        }
        while at > 0 && class(self.chars[at - 1]) != Class::Space {
            at -= 1;
        }
        display::clamp_char_boundary(&self.text(), at)
    }

    pub fn move_word_left(&mut self) {
        self.cursor = self.word_start();
    }

    pub fn move_word_right(&mut self) {
        self.cursor = self.word_end();
    }

    /// Remove `from..to`, remembering it as the kill.
    fn kill_range(&mut self, from: usize, to: usize) -> bool {
        let text = self.text();
        let from = display::clamp_char_boundary(&text, from.min(self.chars.len()));
        let to = if to >= self.chars.len() {
            self.chars.len()
        } else {
            display::next_boundary(&text, to.saturating_sub(1))
        };
        if from >= to {
            return false;
        }
        self.kill = self.chars[from..to].to_vec();
        self.chars.drain(from..to);
        self.cursor = from;
        true
    }

    /// `C-k` — from the cursor to the end of the line.
    pub fn kill_to_end(&mut self) -> bool {
        let end = self.chars.len();
        self.kill_range(self.cursor, end)
    }

    /// `C-u` — from the start of the line to the cursor.
    ///
    /// readline's `unix-line-discard`, which is *to the cursor*, not the whole line. bash users
    /// press it mid-line to drop a bad prefix and expect the tail to survive.
    pub fn kill_to_start(&mut self) -> bool {
        self.kill_range(0, self.cursor)
    }

    /// `M-DEL` — the alphanumeric word before the cursor.
    pub fn kill_word_left(&mut self) -> bool {
        let from = self.word_start();
        self.kill_range(from, self.cursor)
    }

    /// `M-d` — the alphanumeric word after the cursor.
    pub fn kill_word_right(&mut self) -> bool {
        let to = self.word_end();
        self.kill_range(self.cursor, to)
    }

    /// `C-w` — the whitespace-delimited word before the cursor.
    pub fn kill_space_word_left(&mut self) -> bool {
        let from = self.space_word_start();
        self.kill_range(from, self.cursor)
    }

    /// `C-y` — put the last killed text back at the cursor.
    pub fn yank(&mut self) -> bool {
        if self.kill.is_empty() {
            return false;
        }
        let text: String = self.kill.iter().collect();
        self.insert_str(&text);
        true
    }

    /// `C-t` — swap the two characters around the cursor and step past them.
    ///
    /// At the end of the line it swaps the last two, which is what readline does and what the
    /// typo it exists for actually needs.
    pub fn transpose(&mut self) -> bool {
        let text = self.text();
        let boundaries: Vec<usize> =
            unicode_segmentation::UnicodeSegmentation::graphemes(text.as_str(), true)
                .scan(0usize, |at, grapheme| {
                    let start = *at;
                    *at += grapheme.chars().count();
                    Some(start)
                })
                .chain(std::iter::once(self.chars.len()))
                .collect();
        if boundaries.len() < 3 {
            return false;
        }
        let cursor_index = boundaries
            .binary_search(&self.cursor)
            .unwrap_or_else(|index| index.saturating_sub(1));
        let right_index = if cursor_index >= boundaries.len() - 1 {
            boundaries.len() - 2
        } else {
            cursor_index
        };
        if right_index == 0 {
            return false;
        }
        let left_start = boundaries[right_index - 1];
        let middle = boundaries[right_index];
        let right_end = boundaries[right_index + 1];
        let left = self.chars[left_start..middle].to_vec();
        let right = self.chars[middle..right_end].to_vec();
        self.chars
            .splice(left_start..right_end, right.into_iter().chain(left));
        self.cursor = right_end;
        true
    }

    /// Empty the line, keeping the kill.
    pub fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
    }

    /// Change the case of the word from the cursor, and step over it — `M-u`, `M-l`, `M-c`.
    pub fn case_word(&mut self, how: Case) -> bool {
        let to = self.word_end();
        if to <= self.cursor {
            return false;
        }
        let mut first = true;
        for i in self.cursor..to {
            let c = self.chars[i];
            self.chars[i] = match how {
                Case::Upper => c.to_uppercase().next().unwrap_or(c),
                Case::Lower => c.to_lowercase().next().unwrap_or(c),
                // Only the first *word* character is capitalised; leading punctuation is skipped
                // over rather than counting as the letter that gets the capital.
                Case::Title if first && class(c) == Class::Word => {
                    first = false;
                    c.to_uppercase().next().unwrap_or(c)
                }
                Case::Title => {
                    if class(c) == Class::Word {
                        first = false;
                    }
                    c.to_lowercase().next().unwrap_or(c)
                }
            };
        }
        self.cursor = to;
        true
    }
}

/// Which way [`Buffer::case_word`] converts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    Upper,
    Lower,
    Title,
}

#[cfg(test)]
#[path = "buffer/tests.rs"]
mod tests;
