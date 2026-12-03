use super::admin::checked_events;
use super::*;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

/// Default tombstone retention window before compaction drops deleted markers (30 days).
pub const DEFAULT_TOMBSTONE_MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;

/// Summary of a history database compaction or dry-run preview.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompactReport {
    pub size_before: u64,
    pub size_after: u64,
    pub visible: usize,
    pub tombstones_kept: usize,
    pub tombstones_dropped: usize,
    pub free_pages_before: u64,
    pub free_pages_after: u64,
}

/// Rewrite the history database at `path` into a fresh file, retiring tombstones at or before
/// `tombstone_cutoff` and reclaiming unused storage pages.
pub fn compact_file(
    path: &Path,
    tombstone_cutoff: Option<u64>,
    dry_run: bool,
) -> Result<CompactReport, String> {
    let _lock = if dry_run {
        None
    } else {
        Some(
            crate::track::kv::open_lock(path)
                .ok_or_else(|| format!("{}: cannot lock history database", path.display()))?,
        )
    };

    let source = Store::open_existing(path, true)?;
    source.verify()?;
    let schema = source.read_checked(|reader| Ok(meta(reader, SCHEMA).unwrap_or(0)))?;
    if schema != SCHEMA_VERSION {
        return Err(format!(
            "{}: schema {schema} is not supported; expected {SCHEMA_VERSION}",
            path.display()
        ));
    }

    let stats_before = source.stats()?;
    let size_before = source.size();
    let events = checked_events(&source)?;

    let mut visible = 0usize;
    let mut tombstones_kept = 0usize;
    let mut dropped_ids = BTreeSet::new();
    for (id, event) in &events {
        if !event.deleted {
            visible += 1;
        } else if tombstone_cutoff.is_some_and(|cutoff| event.recorded_at <= cutoff) {
            dropped_ids.insert(*id);
        } else {
            tombstones_kept += 1;
        }
    }
    let tombstones_dropped = dropped_ids.len();

    if dry_run {
        return Ok(CompactReport {
            size_before,
            size_after: size_before,
            visible,
            tombstones_kept,
            tombstones_dropped,
            free_pages_before: stats_before.free_pages,
            free_pages_after: stats_before.free_pages,
        });
    }

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce)
        .map_err(|error| format!("cannot name compact staging directory: {error}"))?;
    let staging_dir = parent.join(format!(
        ".oslo-compact-{}-{:016x}",
        std::process::id(),
        u64::from_ne_bytes(nonce)
    ));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&staging_dir)
        .map_err(|error| format!("{}: {error}", staging_dir.display()))?;
    let staged = staging_dir.join("compact.kv");

    let result = (|| {
        let dest = Store::open(&staged)
            .ok_or_else(|| format!("{}: cannot create compacted database", staged.display()))?;
        copy_surviving(&source, &dest, &dropped_ids)?;
        dest.verify()?;
        let stats_after = dest.stats()?;
        let size_after = dest.size();
        drop(dest);
        drop(source);

        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("{}: {error}", staged.display()))?;
        std::fs::rename(&staged, path).map_err(|error| format!("{}: {error}", path.display()))?;
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(CompactReport {
            size_before,
            size_after,
            visible,
            tombstones_kept,
            tombstones_dropped,
            free_pages_before: stats_before.free_pages,
            free_pages_after: stats_after.free_pages,
        })
    })();

    let _ = std::fs::remove_file(&staged);
    let _ = std::fs::remove_dir(&staging_dir);
    result
}

fn copy_surviving(
    source: &Store,
    dest: &Store,
    dropped_ids: &BTreeSet<EventId>,
) -> Result<(), String> {
    for tree in Tree::all() {
        let rows: Vec<(Vec<u8>, Vec<u8>)> = source.read_checked(|reader| {
            let mut entries = Vec::new();
            reader.scan(tree, &Span::all(), |key, value| {
                if keep_row(tree, key, value, dropped_ids) {
                    entries.push((key.to_vec(), value.to_vec()));
                }
                Walk::On
            });
            Ok(entries)
        })?;
        for chunk in rows.chunks(BATCH) {
            dest.write_checked(|writer| {
                for (key, value) in chunk {
                    writer
                        .put(tree, key.clone(), value.clone())
                        .ok_or_else(|| "cannot write compacted history row".to_string())?;
                }
                Ok(())
            })?;
        }
    }
    Ok(())
}

fn keep_row(tree: Tree, key: &[u8], value: &[u8], dropped_ids: &BTreeSet<EventId>) -> bool {
    if dropped_ids.is_empty() {
        return true;
    }
    match tree {
        Tree::SyncEvent | Tree::EventProjection => key
            .try_into()
            .ok()
            .map(EventId)
            .is_none_or(|id| !dropped_ids.contains(&id)),
        Tree::HistoryEvent => value
            .try_into()
            .ok()
            .map(EventId)
            .is_none_or(|id| !dropped_ids.contains(&id)),
        _ => true,
    }
}

#[cfg(test)]
#[path = "compact_tests.rs"]
mod tests;
