//! What keeps the file from being the largest thing in `~/.local/share/oslo`.
//!
//! The store is an aggregate, so repeats — the entire point of the ranking — cost nothing after the
//! first row. What still grows without a bound is the tail of lines run exactly once: a `git commit
//! -m "…"`, a `kill 12345`, a one-off path. Those are not suggestions and never will be, so a row
//! that has been run once and not touched in ninety days goes. Directories that have stopped
//! existing go too, but only after thirty days of not existing: an unmounted USB stick is not a
//! deleted directory, and a store that forgot a project every time a disk was late to mount would
//! be worse than one that forgot nothing.
//!
//! # This file bounds the `run` rows, and nothing bounds the event log
//!
//! Under turso the sweep was tidiness with a WAL problem attached. It is not tidiness here.
//! Tagdata allocates in one 8 MiB step — measured, 400 rows fit in the
//! 128 KiB a fresh store is born with, and somewhere between 500 and 1,000 rows the file jumps to
//! 8.5 MiB and stays there for good. There is no `VACUUM` and no way to shrink it. So
//! the per-directory cap and the ninety-day rule are the difference between a store that costs 128 KiB
//! and one that costs 8.5 MiB for the rest of the machine's life, and the checkpoint that used to
//! be the headline of this module is gone entirely: there is no write-ahead log, no `-wal`, no
//! `-shm`. One file.
//!
//! **That bound covers `Tree::Run` and what hangs off it, and it is no longer the whole story.**
//! The sync event log — `SyncEvent`, `EventProjection`, `HistoryEvent` — is append-only and this
//! sweep does not touch it: one row per command, for ever. Measured against this binary, importing
//! 40,000 events makes the file 42 MB, `history clear` leaves every byte of it behind, and
//! `history prune` reports `removed-runs 0`. A store with nothing visible in it still costs 42 MB.
//!
//! Retiring those rows is not something this sweep can decide on its own. Deletion is a *tombstone*
//! that has to outlive every peer holding the pre-tombstone revision, and `track::sync`
//! reconciles whole event sets with no watermark and no record of who has synced — so there is no
//! horizon to measure a cutoff against. Dropping a tombstone too early does not lose data, it
//! *resurrects* it: the deleted line comes back from the next device that syncs. Choosing that
//! cutoff is a product decision, and it needs a compaction step beside it, because deleting rows
//! from this store does not shrink the file either.
//!
//! # Transactions stay short
//!
//! The sweep uses short transactions so another process can start a transaction between chunks.
//!
//! The longest single lock the sweep takes is one pass over every `run` row — the age rule and the
//! cap each need one — which is a few milliseconds against the 25,000 rows the store is designed to
//! reach, once a day. That is the honest cost and it is the one thing here that is not chunked:
//! resuming a scan from its last key would be a bound on a stall nobody is in a position to notice.
//!
//! The `stat()` of every remembered directory is the sharper case, and it happens **outside every
//! transaction**. A `stat` on an unresponsive NFS mount or a sleeping disk can take seconds, and
//! doing it while holding the lock would freeze every prompt on the machine. The SQL version did
//! it inside a live query and got away with it because SQLite's readers do not block writers;
//! this one cannot, and the fix is to stat a list rather than a cursor.
//!
//! # Contract item 4: the cascade is `Track::forget_directory`, and there is nothing else
//!
//! `ON DELETE CASCADE` is gone with the foreign keys. Dropping a directory means, in this order:
//! the `run_argv` twin of every `run` row in the range beginning with its id, then those rows, then
//! its three index entries and the row itself. If a future caller ever wants
//! `oslo.track.forget(path)`, it is that function and nothing more.
//!
//! It is deliberately **not** one transaction — see the note on the function, which is the one
//! place in this module where the storage chunk budget picks the shape.

use super::db::{LAST_PRUNE, Track, now, put_dir, read_dir, set_meta};
use super::kv::{Reader, Span, Tree, Walk};
use super::row::{DirRow, RunRow, field, key, span};
use std::collections::HashSet;
use std::path::Path;

/// How old a `runs = 1` row is allowed to get.
const RUN_MAX_AGE: i64 = 90 * 24 * 60 * 60;

/// How long a directory is allowed to be missing before it is forgotten, rather than merely noted
/// as absent. Long enough that an unplugged disk, a stopped container or an unmounted share is a
/// pause rather than a deletion.
const GONE_MAX_AGE: i64 = 30 * 24 * 60 * 60;

/// How often the sweep is worth running at all.
const SWEEP_EVERY: i64 = 24 * 60 * 60;

/// The most lines one directory may keep.
///
/// The bound that needs no schedule: it protects against one pathological directory — a
/// generated-script farm, a shell loop that types a new line every time — rather than against time.
/// See the module note for why it is now the difference between two file sizes rather than a
/// nicety.
const RUNS_PER_DIR: usize = 500;

/// How many directories one transaction marks as missing before letting go of the file.
///
/// Only the marks, which are `put`s: every *delete* in this module goes through the seam's own
/// budget instead. Small enough that the longest anybody waits is a fraction of a millisecond, large
/// enough that an unplugged disk full of remembered directories is a handful of commits rather
/// than one `fsync` per directory.
const CHUNK: usize = 256;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrunePreview {
    pub run_rows: usize,
    pub missing_directories: usize,
    pub expired_directories: usize,
}

impl Track {
    pub fn sweep_preview(&self) -> PrunePreview {
        let at = now();
        let runs = self
            .store
            .read(|reader| Some(doomed_runs(reader, at - RUN_MAX_AGE)))
            .unwrap_or_default();
        let directories: Vec<DirRow> = self
            .store
            .read(|reader| {
                Some(reader.collect(Tree::Dir, &Span::all(), |_, value| {
                    let row = DirRow::decode(value)?;
                    (!row.remote).then_some(row)
                }))
            })
            .unwrap_or_default();
        let missing_directories = directories
            .iter()
            .filter(|row| !Path::new(&row.path).is_dir())
            .count();
        let expired_directories = directories
            .iter()
            .filter(|row| {
                row.missing_since
                    .is_some_and(|since| since < at - GONE_MAX_AGE)
            })
            .count();
        PrunePreview {
            run_rows: runs.len(),
            missing_directories,
            expired_directories,
        }
    }

    pub fn sweep(&self) -> u64 {
        if !self.writable {
            return 0;
        }
        let at = now();
        let doomed = self
            .store
            .read(|reader| Some(doomed_runs(reader, at - RUN_MAX_AGE)))
            .unwrap_or_default();
        let removed = self.drop_runs(&doomed);

        self.forget_vanished(at);
        self.store.write(|writer| set_meta(writer, LAST_PRUNE, at));
        removed
    }

    /// Whether the sweep is due, which is once a day.
    ///
    /// A store that has never been swept is due immediately: the stamp is written by the sweep
    /// itself, so a file created before this code existed is caught on the first shell that opens
    /// it rather than a day later.
    pub fn sweep_is_due(&self) -> bool {
        if !self.writable {
            return false;
        }
        let last = self
            .store
            .read(|reader| super::db::meta(reader, LAST_PRUNE))
            .unwrap_or(0);
        now().saturating_sub(last) >= SWEEP_EVERY
    }

    fn drop_runs(&self, doomed: &[Vec<u8>]) -> u64 {
        if doomed.is_empty() {
            return 0;
        }
        if doomed.len() > 64 {
            let doomed_set: HashSet<&[u8]> = doomed.iter().map(Vec::as_slice).collect();
            let twins: HashSet<Vec<u8>> = doomed
                .iter()
                .filter_map(|run| key::twin_of_run(run))
                .collect();
            return self
                .store
                .write(|writer| {
                    writer.retain_tree(Tree::RunByArgv, |k, _| !twins.contains(k))?;
                    let gone = writer.retain_tree(Tree::Run, |k, _| !doomed_set.contains(k))?;
                    (gone > 0).then_some(gone as u64)
                })
                .unwrap_or(0);
        }
        let twins: Vec<Vec<u8>> = doomed
            .iter()
            .filter_map(|run| key::twin_of_run(run))
            .collect();
        self.store.delete_keys_in_chunks(Tree::RunByArgv, &twins);
        self.store.delete_keys_in_chunks(Tree::Run, doomed) as u64
    }

    fn forget_vanished(&self, at: i64) {
        let known: Vec<(u64, String, Option<i64>)> = self
            .store
            .read(|reader| {
                Some(reader.collect(Tree::Dir, &Span::all(), |key, value| {
                    let row = DirRow::decode(value)?;
                    if row.remote {
                        return None;
                    }
                    Some((field::leading_id(key)?, row.path, row.missing_since))
                }))
            })
            .unwrap_or_default();

        let mut newly_missing = Vec::new();
        let mut doomed = Vec::new();
        for (id, path, missing_since) in known {
            if missing_since.is_some_and(|since| since < at - GONE_MAX_AGE) {
                doomed.push(id);
            } else if missing_since.is_none() && !Path::new(&path).is_dir() {
                newly_missing.push(id);
            }
        }
        for chunk in newly_missing.chunks(CHUNK) {
            self.store.write(|writer| {
                for id in chunk {
                    note_missing(writer, *id, at);
                }
                Some(())
            });
        }
        if doomed.len() == 1 {
            self.forget_directory(doomed[0]);
        } else if doomed.len() > 1 {
            self.forget_directories(&doomed);
        }
    }

    fn forget_directories(&self, ids: &[u64]) {
        let doomed_ids: HashSet<u64> = ids.iter().copied().collect();
        let _ = self.store.write(|writer| {
            let mut twins = HashSet::new();
            writer.scan(Tree::Run, &Span::all(), |key, _| {
                if field::leading_id(key).is_some_and(|id| doomed_ids.contains(&id))
                    && let Some(twin) = key::twin_of_run(key)
                {
                    twins.insert(twin);
                }
                Walk::On
            });
            if !twins.is_empty() {
                writer.retain_tree(Tree::RunByArgv, |k, _| !twins.contains(k))?;
                writer.retain_tree(Tree::Run, |k, _| {
                    field::leading_id(k).is_none_or(|id| !doomed_ids.contains(&id))
                })?;
            }
            for &id in ids {
                if let Some(row) = read_dir(writer, id) {
                    writer.delete(Tree::DirByPath, &key::by_path(&row.path));
                    writer.delete(Tree::DirByBase, &key::by_base(&row.base, id));
                    if let Some(root) = &row.root {
                        writer.delete(Tree::DirByRoot, &key::by_root(root, id));
                    }
                }
                writer.delete(Tree::Dir, &key::dir(id));
            }
            Some(())
        });
    }

    /// Contract item 4: a directory, everything that was ever run in it, and every index entry
    /// naming either.
    ///
    /// A directory at the cap is five hundred run rows and five hundred index entries, so the
    /// deletion is split into bounded transactions by
    /// [`super::kv::Store::delete_span_in_chunks`].
    ///
    /// What replaces the atomicity is an order in which every intermediate state is one the store
    /// can be left in. The index entries go before the rows they name; the runs go before the
    /// directory that owns them; the directory row goes last. So a crash anywhere leaves a
    /// directory that is still marked missing, still older than the limit, and still forgotten by
    /// the next sweep, which picks up where this one stopped. The one thing that must never happen
    /// — a `run` row surviving the directory it is attributed to — is the one thing this order
    /// makes impossible.
    fn forget_directory(&self, id: u64) -> u64 {
        let runs: Vec<Vec<u8>> = self
            .store
            .read(|reader| {
                Some(reader.collect(Tree::Run, &span::runs_of(id), |key, _| Some(key.to_vec())))
            })
            .unwrap_or_default();
        let twins: Vec<Vec<u8>> = runs
            .iter()
            .filter_map(|run| key::twin_of_run(run))
            .collect();
        self.store.delete_keys_in_chunks(Tree::RunByArgv, &twins);
        let gone = self
            .store
            .delete_span_in_chunks(Tree::Run, &span::runs_of(id)) as u64;

        // Four point deletes, which is nothing against the budget, so the directory and the three
        // indexes that name it go together.
        self.store.write(|writer| {
            if let Some(row) = read_dir(writer, id) {
                writer.delete(Tree::DirByPath, &key::by_path(&row.path));
                writer.delete(Tree::DirByBase, &key::by_base(&row.base, id));
                if let Some(root) = &row.root {
                    writer.delete(Tree::DirByRoot, &key::by_root(root, id));
                }
            }
            writer.delete(Tree::Dir, &key::dir(id));
            Some(())
        });
        gone
    }
}

/// Hand a due sweep to a thread and let the prompt come up.
///
/// The `&'static` is what makes this safe to detach: the store is the process-global installed by
/// the interactive loop and lives as long as the process does, so there is no join to wait on and
/// nothing to outlive. A shell that exits mid-sweep loses a sweep, which the next one redoes — and
/// because the sweep is a sequence of short transactions rather than one, a shell that dies in the
/// middle of it leaves the store consistent at whatever chunk it had reached.
pub fn sweep_soon(track: &'static Track) {
    if !track.sweep_is_due() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("oslo-prune".to_string())
        .spawn(move || {
            track.sweep();
        });
}

/// Collect both stale one-off runs and per-directory cap excess in one pass over `Tree::Run`.
fn doomed_runs(reader: &Reader<'_, '_>, cutoff: i64) -> Vec<Vec<u8>> {
    let mut doomed = Vec::new();
    let mut current: Option<u64> = None;
    let mut group: Vec<(i64, i64, Vec<u8>)> = Vec::new();

    let flush = |group: &mut Vec<(i64, i64, Vec<u8>)>, doomed: &mut Vec<Vec<u8>>| {
        if let Some(excess) = group.len().checked_sub(RUNS_PER_DIR)
            && excess > 0
        {
            group.sort_unstable_by_key(|a| (a.0, a.1));
            doomed.extend(group.drain(..excess).map(|(_, _, key)| key));
        }
        group.clear();
    };

    reader.scan(Tree::Run, &Span::all(), |key, value| {
        let dir = field::leading_id(key);
        if dir != current {
            flush(&mut group, &mut doomed);
            current = dir;
        }
        if let Some((runs, _, last_at, _)) = RunRow::decode_counts(value) {
            if runs == 1 && last_at < cutoff {
                doomed.push(key.to_vec());
            } else {
                group.push((runs, last_at, key.to_vec()));
            }
        }
        Walk::On
    });
    flush(&mut group, &mut doomed);
    doomed
}

/// Note a directory as absent, without forgetting it. Idempotent: a mark already there stands, so
/// the thirty days are counted from when it first went rather than from the last sweep.
fn note_missing(writer: &super::kv::Writer<'_, '_>, id: u64, at: i64) {
    let Some(was) = read_dir(writer, id) else {
        return;
    };
    if was.missing_since.is_some() {
        return;
    }
    let mut row = was.clone();
    row.missing_since = Some(at);
    put_dir(writer, id, Some(&was), &row);
}

#[cfg(test)]
mod tests;
