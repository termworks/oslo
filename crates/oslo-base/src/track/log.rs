//! The command log: one row per line typed, in the order it was typed.
//!
//! Lives in the **same store** as the aggregate, in its own [`Tree::History`] bucket. It used to be
//! a second file — `history.db` beside `track.kv` — because it used to be a second *engine*,
//! SQLite where the aggregate used a separate key-value database. They were later unified, so the split was
//! paying for nothing: two opens, two file handles, two floors on disk, and two commits per
//! command with no atomicity between them. A crash between the two left a line in your history
//! that never happened for ranking, or the reverse.
//!
//! # Why a log at all, beside the aggregate
//!
//! They answer different questions. The aggregate folds by `(directory, mode, argv)` and so knows
//! *how often* and *how recently* — which is what ranking needs, and what makes repeats free. The
//! log keeps the order individual executions happened in, which is what `!-2` and `history` need
//! and what folding necessarily throws away.

use super::kv::{Fields, Key, Span, Tree, Walk};
use std::sync::atomic::Ordering;

pub const MODE_SHELL: &str = "sh";
pub const MODE_LUA: &str = "lua";

/// One line, as it was typed and in the language it was typed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub line: String,
    pub mode: String,
    /// Which shell typed it. `0` for a row synced from another database.
    ///
    /// **Not the pid.** A small ordinal from [`Tree::Meta`], four bytes rather than the eighteen a
    /// `pid-starttime` string costs on every row, and the only question anything asks of it is
    /// "same shell or not".
    pub session: u32,
    /// Position within that session, from one.
    ///
    /// **Not redundant with the row's id**, which is global and ascending across every session
    /// while this counts within one.
    ///
    /// **A secret command leaves no gap here.** The counter is advanced by `Track::append_entry`,
    /// which a secret line never reaches — so it consumes neither an id nor a position, and nothing
    /// reading the log afterwards can tell that something happened in between. Anything that treats
    /// consecutive rows as consecutive commands — the predictor does — therefore splices the
    /// neighbours together and learns a transition that never occurred. Advancing the counter for a
    /// line that is not written would make the omission visible at the cost of nothing else; it is
    /// not done today, and this comment previously claimed it was.
    pub seq: u32,
    /// Whether what is stored is what was typed.
    ///
    /// Set when a rule rewrote the line before it was recorded. A declared transformation is data;
    /// a silent omission is a hole, and this is the difference between them.
    pub rewritten: bool,
}

impl Entry {
    /// A line as typed. `session` and `seq` are filled in by [`super::Track::append_entry`].
    pub fn new(line: &str, mode: &str) -> Entry {
        Entry {
            line: line.to_string(),
            mode: mode.to_string(),
            session: 0,
            seq: 0,
            rewritten: false,
        }
    }
}

/// How many appends go by between trims. See [`super::Track::trim_soon`].
const TRIM_EVERY: usize = 100;

/// Maximum doomed rows for fast in-place trim before switching to single-tx rebuild.
const SMALL_TRIM_ROWS: usize = 16;

/// Maximum doomed bytes for fast in-place trim (must stay below `DELETE_BUDGET`).
const SMALL_TRIM_BYTES: usize = 1024;

/// Batch size for bulk line imports.
const APPEND_BATCH: usize = 4_096;

/// The id the first line of a fresh history gets.
///
/// One rather than zero for no deep reason beyond the numbering the `history` builtin prints, which
/// starts at 1.
const FIRST_ID: u64 = 1;

/// Where history is kept, given the environment.
/// The key a line with this id is stored under: the id descending, so that the newest sorts first.
///
/// See the module note. `u64::MAX - id` rather than a reversed comparison because the store
/// compares bytes and has no idea what a key means.
pub(super) fn slot(id: u64) -> Vec<u8> {
    Key::with_capacity(8).int(u64::MAX - id).done()
}

/// The id a key names, or `None` for bytes this module did not write.
/// The id a key names, for the join in `super::outcome`.
pub(super) fn id_of_key(key: &[u8]) -> Option<u64> {
    id_of(key)
}

fn id_of(key: &[u8]) -> Option<u64> {
    let mut fields = Fields::of(key);
    let slot = fields.int()?;
    fields.is_empty().then(|| u64::MAX - slot)
}

/// A row: the line as typed, its language, when it was typed, and who by.
pub(super) fn encode(entry: &Entry, at: u64) -> Vec<u8> {
    Key::with_capacity(entry.line.len() + entry.mode.len() + 28)
        .text(&entry.line)
        .text(&entry.mode)
        .int(at)
        .int(u64::from(entry.session))
        .int(u64::from(entry.seq))
        .int(u64::from(entry.rewritten))
        .done()
}

/// A row read back, for another module in this crate that has bytes and wants the fields.
///
/// `Track::forget` matches on the line and the language, which live in the value rather than in
/// the key — so it needs this module's encoding rather than a second copy of it.
pub(super) fn entry_of(value: &[u8]) -> Option<Entry> {
    decode(value)
}

pub(super) fn stored_entry(key: &[u8], value: &[u8]) -> Option<(u64, Entry, u64)> {
    let id = id_of(key)?;
    let (entry, at) = decode_at(value)?;
    Some((id, entry, at))
}

/// A row read back, or `None` if it is not one — a truncated value costs one recalled line rather
/// than the whole history.
fn decode(value: &[u8]) -> Option<Entry> {
    decode_at(value).map(|(entry, _)| entry)
}

/// A row and when it was typed. Every field is required.
fn decode_at(value: &[u8]) -> Option<(Entry, u64)> {
    let mut fields = Fields::of(value);
    let line = fields.text()?.into_owned();
    let mode = fields.text()?.into_owned();
    let at = fields.int()?;
    let session = fields.int()? as u32;
    let seq = fields.int()? as u32;
    let rewritten = fields.int()? != 0;
    let entry = Entry {
        line,
        mode,
        session,
        seq,
        rewritten,
    };
    Some((entry, at))
}

/// Seconds since the epoch, or zero on a clock that is before it.
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// `Tree::Meta` key holding the last session ordinal handed out.
const SESSION_COUNTER: &str = "session";

/// This shell's ordinal, allocated once and kept.
///
/// Taken on the first line rather than at startup, so a terminal that is opened and closed without
/// running anything neither consumes an ordinal nor costs a write.
static SESSION: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

/// How many lines this shell has appended — the `seq` on the row. See [`Entry::seq`].
static TYPED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The log's half of the store.
impl super::Track {
    /// Remember one line, and answer the id it went in under.
    ///
    /// The id is what an outcome joins on, so a caller that wants to record what the line *did*
    /// keeps it. `None` when the store would not take the row — the same "a shell whose tracker
    /// will not open is a working shell" rule the rest of this module follows.
    pub fn append(&self, line: &str, mode: &str) -> Option<u64> {
        self.append_entry(&Entry::new(line, mode))
    }

    /// [`Self::append`] for a caller with more to say than the line — a rewritten row, say.
    ///
    /// `session` and `seq` are filled in here rather than by the caller: they are facts about this
    /// shell, and a caller that had to supply them could get them wrong.
    pub fn append_entry(&self, entry: &Entry) -> Option<u64> {
        let at = now();
        let mut row = entry.clone();
        row.seq = TYPED.fetch_add(1, Ordering::Relaxed) + 1;
        let cached_session = SESSION.get().copied();
        let mut allocated_session = cached_session;
        let id = self.store.write(|writer| {
            let session = match cached_session {
                Some(s) => s,
                None => allocate_session_ordinal(writer).unwrap_or(0),
            };
            allocated_session = Some(session);
            row.session = session;
            let id = next_id(writer);
            writer.put(Tree::History, slot(id), encode(&row, at))?;
            super::sync::append_local(writer, id, &row, at)?;
            Some(id)
        });
        if let Some(session) = allocated_session {
            let _ = SESSION.set(session);
        }
        #[cfg(feature = "vista")]
        if id.is_some() {
            crate::predict::record(&row, at as i64);
        }
        id
    }

    /// Append many plain lines in large transactions rather than one commit per line.
    pub fn append_batch(&self, lines: &[String], mode: &str) -> Option<usize> {
        if lines.is_empty() {
            return Some(0);
        }
        let at = now();
        let mut written = 0usize;
        for chunk in lines.chunks(APPEND_BATCH) {
            let cached_session = SESSION.get().copied();
            let mut allocated_session = cached_session;
            let count = self.store.write(|writer| {
                let session = match cached_session {
                    Some(s) => s,
                    None => allocate_session_ordinal(writer).unwrap_or(0),
                };
                allocated_session = Some(session);
                let mut id = next_id(writer);
                for line in chunk {
                    let row = Entry {
                        line: line.clone(),
                        mode: mode.to_string(),
                        session,
                        seq: TYPED.fetch_add(1, Ordering::Relaxed) + 1,
                        rewritten: false,
                    };
                    writer.put(Tree::History, slot(id), encode(&row, at))?;
                    super::sync::append_local(writer, id, &row, at)?;
                    id = id.saturating_add(1);
                }
                Some(chunk.len())
            })?;
            if let Some(session) = allocated_session {
                let _ = SESSION.set(session);
            }
            written += count;
        }
        Some(written)
    }

    /// Replace what the row at `history_id` says was typed, and mark it as rewritten.
    ///
    /// **In place, keeping the id**, because the id is what the outcome rows join on and what the
    /// editor's own copy is ordered by. Deleting and re-appending would renumber the line and
    /// orphan everything already written against it.
    ///
    /// The `rewritten` flag is the whole point: a reader can then tell "this is what was typed"
    /// from "this is what a rule kept", which is the difference between a transformation and a
    /// hole. See [`Entry::rewritten`].
    pub fn rewrite_line(&self, history_id: u64, line: &str) -> bool {
        self.store
            .write(|writer| {
                let key = slot(history_id);
                let value = writer.get(Tree::History, &key)?;
                let (_, mut row, at) = stored_entry(&key, &value)?;
                if row.line == line {
                    return Some(());
                }
                row.line = line.to_string();
                row.rewritten = true;
                writer.put(Tree::History, key, encode(&row, at))?;
                super::sync::rewrite_local(writer, history_id, line)
            })
            .is_some()
    }

    /// Take the row at `history_id` out of the log entirely, outcomes and all.
    ///
    /// What a `pre-record` rule returning `false` asks for. The outcomes go with it for the same
    /// reason the trim takes them: a row nothing can join to is a row nothing will ever read.
    pub fn drop_line(&self, history_id: u64) -> bool {
        self.store
            .write(|writer| {
                super::sync::tombstone_local(writer, history_id)?;
                writer.delete(Tree::History, &slot(history_id));
                writer.delete_span(Tree::Outcome, &super::outcome::span_of(history_id));
                Some(())
            })
            .is_some()
    }

    /// The most recent `limit` lines, oldest first — the order a line editor wants them in.
    ///
    /// A walk of `limit` rows from the start of the bucket and no further, because the bucket is
    /// keyed newest-first. The reversal at the end is of what was taken, not of the history.
    pub fn recent(&self, limit: usize) -> Vec<Entry> {
        if limit == 0 {
            return Vec::new();
        }
        self.store
            .read(|reader| {
                let mut newest = Vec::with_capacity(limit.min(1024));
                reader.scan(Tree::History, &Span::all(), |_, value| {
                    if let Some(entry) = decode(value) {
                        newest.push(entry);
                    }
                    if newest.len() >= limit {
                        Walk::Stop
                    } else {
                        Walk::On
                    }
                });
                newest.reverse();
                Some(newest)
            })
            .unwrap_or_default()
    }

    /// Drop everything. `history -c`.
    ///
    /// Answers `true` for an empty history as the `DELETE FROM history` it replaces did: there was
    /// nothing to clear is not a failure to clear it.
    pub fn clear(&self) -> bool {
        self.store
            .write(|writer| {
                let ids = writer.collect(Tree::History, &Span::all(), |key, _| id_of(key));
                for id in ids {
                    super::sync::tombstone_local(writer, id)?;
                }
                writer.clear(Tree::History);
                writer.clear(Tree::Outcome);
                Some(())
            })
            .is_some()
    }

    /// Trim to the newest `max` lines, which is what `$HISTSIZE` asks for.
    ///
    /// The rows to keep are the first `max` of the bucket, so everything past them is one span with
    /// no upper end — the whole of the trim is naming the key where that span starts. Nothing is
    /// read beyond it.
    ///
    /// Deletion uses `Store::delete_span_in_chunks` so long histories release the writer between
    /// chunks.
    pub fn trim(&self, max: usize) -> bool {
        self.trim_inner(max, true)
    }

    /// Best-effort non-blocking trim for shell exit; skips immediately if another writer holds the DB.
    pub fn trim_best_effort(&self, max: usize) -> bool {
        self.trim_inner(max, false)
    }

    fn trim_inner(&self, max: usize, blocking: bool) -> bool {
        // Fast read-only check: return immediately when already within `max`.
        let Some(probe) = self.store.read(|reader| {
            let mut kept = 0usize;
            let mut cutoff: Option<Vec<u8>> = None;
            let mut extra_rows = 0usize;
            let mut extra_bytes = 0usize;
            reader.scan(Tree::History, &Span::all(), |key, value| {
                if kept < max {
                    kept += 1;
                    return Walk::On;
                }
                if cutoff.is_none() {
                    cutoff = Some(key.to_vec());
                }
                extra_rows += 1;
                extra_bytes += 32 + key.len() + value.len();
                if extra_rows > SMALL_TRIM_ROWS || extra_bytes >= SMALL_TRIM_BYTES {
                    Walk::Stop
                } else {
                    Walk::On
                }
            });
            Some((cutoff, extra_rows, extra_bytes))
        }) else {
            return false;
        };
        let (Some(probe_cutoff), extra_rows, extra_bytes) = probe else {
            return true;
        };
        let try_small = max > 0 && extra_rows <= SMALL_TRIM_ROWS && extra_bytes < SMALL_TRIM_BYTES;

        let mut already_bounded = false;
        let work = |writer: &super::kv::Writer<'_, '_>| {
            if try_small && let Some(done) = try_small_trim(writer, &probe_cutoff) {
                return Some(done);
            }
            let mut kept_history = Vec::with_capacity(max.min(16_384));
            let mut cutoff: Option<Vec<u8>> = None;
            let mut doomed_ids = Vec::new();
            writer.scan(Tree::History, &Span::all(), |key, value| {
                if kept_history.len() < max {
                    kept_history.push((key.to_vec(), value.to_vec()));
                } else {
                    if cutoff.is_none() {
                        cutoff = Some(key.to_vec());
                    }
                    if let Some(id) = id_of(key) {
                        doomed_ids.push(id);
                    }
                }
                Walk::On
            });
            let Some(cutoff) = cutoff else {
                already_bounded = true;
                return None;
            };
            for id in doomed_ids {
                let _ = super::sync::hide_local(writer, id);
            }
            if max == 0 {
                writer.clear(Tree::Outcome);
                writer.clear(Tree::History);
            } else {
                let kept_outcomes = writer.collect(
                    Tree::Outcome,
                    &Span::between(Vec::new(), cutoff),
                    |key, value| Some((key.to_vec(), value.to_vec())),
                );
                writer.replace_tree(Tree::Outcome, kept_outcomes)?;
                writer.replace_tree(Tree::History, kept_history)?;
            }
            Some(true)
        };

        let result = if blocking {
            self.store.write(work)
        } else {
            self.store.try_write(work)
        };
        result.unwrap_or(already_bounded)
    }

    /// Advance the amortised trim counter; returns `true` when a trim is due.
    pub fn should_trim(&self) -> bool {
        if self.since_trim.fetch_add(1, Ordering::Relaxed) + 1 >= TRIM_EVERY {
            self.since_trim.store(0, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    /// Trim, but not more often than one line in `TRIM_EVERY`.
    pub fn trim_soon(&self, max: usize) {
        if self.should_trim() {
            self.trim(max);
        }
    }
}

fn allocate_session_ordinal(writer: &super::kv::Writer<'_, '_>) -> Option<u32> {
    let key = Key::with_capacity(16).text(SESSION_COUNTER).done();
    let last = writer
        .get(Tree::Meta, &key)
        .and_then(|bytes| Fields::of(&bytes).int())
        .unwrap_or(0);
    let next = last.saturating_add(1);
    writer
        .put(Tree::Meta, key, Key::with_capacity(8).int(next).done())
        .map(|()| next as u32)
}

/// Fast in-place trim when only a handful of rows sit past `cutoff`.
fn try_small_trim(writer: &super::kv::Writer<'_, '_>, cutoff: &[u8]) -> Option<bool> {
    let span = Span::from(cutoff.to_vec());
    let mut doomed_keys = Vec::new();
    let mut bytes = 0usize;
    let mut too_big = false;
    writer.scan(Tree::History, &span, |key, value| {
        bytes += 32 + key.len() + value.len();
        if doomed_keys.len() >= SMALL_TRIM_ROWS || bytes >= SMALL_TRIM_BYTES {
            too_big = true;
            return Walk::Stop;
        }
        doomed_keys.push(key.to_vec());
        Walk::On
    });
    if too_big || doomed_keys.is_empty() {
        return None;
    }
    let mut outcome_keys = Vec::new();
    let mut outcome_bytes = 0usize;
    writer.scan(Tree::Outcome, &span, |key, value| {
        outcome_bytes += 32 + key.len() + value.len();
        if outcome_bytes >= SMALL_TRIM_BYTES {
            too_big = true;
            return Walk::Stop;
        }
        outcome_keys.push(key.to_vec());
        Walk::On
    });
    if too_big {
        return None;
    }
    for key in &doomed_keys {
        if let Some(id) = id_of(key) {
            let _ = super::sync::hide_local(writer, id);
        }
    }
    for key in &outcome_keys {
        writer.delete(Tree::Outcome, key);
    }
    for key in &doomed_keys {
        writer.delete(Tree::History, key);
    }
    Some(true)
}

/// The id the next line gets: one above the newest there is.
///
/// One row read, because the newest is the first row. Taken inside the same write transaction as
/// the `put` that uses it, which is what stops two terminals appending under one id.
pub(super) fn next_id(reader: &super::kv::Reader<'_, '_>) -> u64 {
    reader
        .find(Tree::History, &Span::all(), |key, _| id_of(key))
        .map_or(FIRST_ID, |newest| newest.saturating_add(1))
}

#[cfg(test)]
mod tests;
