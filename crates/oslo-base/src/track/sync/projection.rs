use super::*;
use crate::track::{log, outcome, redact};
use std::collections::{HashMap, HashSet};

pub(in crate::track) fn append_local(
    writer: &Writer<'_, '_>,
    local_id: u64,
    entry: &Entry,
    recorded_at: u64,
) -> Option<()> {
    let event = HistoryEvent::local(entry, recorded_at)?;
    put_event(writer, &event)?;
    writer.put(Tree::HistoryEvent, local_key(local_id), event.id.0.to_vec())?;
    put_projection(writer, event.id, &Projection::for_local(local_id, &event))
}

pub(in crate::track) fn rewrite_local(
    writer: &Writer<'_, '_>,
    local_id: u64,
    line: &str,
) -> Option<()> {
    let id = id_for_local(writer, local_id)?;
    let mut event = event_of(writer, id)?;
    if event.line == line {
        return Some(());
    }
    event.line = line.to_string();
    event.rewritten = true;
    event.advance()?;
    put_event(writer, &event)?;
    let mut projection = projection_of(writer, id)?;
    if let Some(previous) = projection.contribution.take() {
        let dir_id = previous.dir_id;
        remove_contribution(writer, &previous)?;
        projection.contribution = contribution_for(&event, dir_id);
        if let Some(contribution) = &projection.contribution {
            add_contribution(writer, contribution)?;
        }
    }
    projection.revision = event.revision;
    projection.deleted = false;
    projection.tie_breaker = event.tie_breaker;
    put_projection(writer, id, &projection)
}

pub(in crate::track) fn complete_local(
    writer: &Writer<'_, '_>,
    local_id: u64,
    rows: &[Outcome],
) -> Option<()> {
    let id = id_for_local(writer, local_id)?;
    let mut event = event_of(writer, id)?;
    let Some(line) = rows.iter().find(|row| row.segment == 0) else {
        return Some(());
    };
    let dir = read_dir(writer, line.dir_id);
    event.completion = Some(HistoryCompletion {
        cwd: dir.as_ref().map(|dir| dir.path.clone()).unwrap_or_default(),
        root: dir.and_then(|dir| dir.root),
        status: line.status,
        duration_ms: line.duration_ms,
        segments: rows
            .iter()
            .filter(|row| row.segment != 0)
            .map(|row| HistorySegment {
                segment: row.segment,
                join: row.join.clone(),
                text: row.text.clone(),
                status: row.status,
                duration_ms: row.duration_ms,
            })
            .collect(),
    });
    event.advance()?;
    put_event(writer, &event)?;
    let mut projection = projection_of(writer, id)?;
    if let Some(previous) = projection.contribution.take() {
        remove_contribution(writer, &previous)?;
        let next = contribution_for(&event, line.dir_id)?;
        add_contribution(writer, &next)?;
        projection.contribution = Some(next);
    } else {
        projection.contribution = contribution_for(&event, line.dir_id)
            .filter(|run| writer.has(Tree::Run, &key::run(run.dir_id, &run.mode, &run.argv)));
    }
    projection.revision = event.revision;
    projection.deleted = false;
    projection.tie_breaker = event.tie_breaker;
    put_projection(writer, id, &projection)
}

pub(in crate::track) fn tombstone_local(writer: &Writer<'_, '_>, local_id: u64) -> Option<()> {
    let id = id_for_local(writer, local_id)?;
    let mut event = event_of(writer, id)?;
    if !event.deleted {
        event.deleted = true;
        event.recorded_at = super::super::db::now().max(0) as u64;
        event.line = String::new();
        event.completion = None;
        event.advance()?;
        put_event(writer, &event)?;
    }
    let mut projection = projection_of(writer, id)?;
    if let Some(previous) = projection.contribution.take() {
        remove_contribution(writer, &previous)?;
    }
    projection.revision = event.revision;
    projection.deleted = true;
    projection.tie_breaker = event.tie_breaker;
    projection.hidden = true;
    put_projection(writer, id, &projection)
}

pub(in crate::track) fn hide_local(writer: &Writer<'_, '_>, local_id: u64) -> Option<()> {
    let id = id_for_local(writer, local_id)?;
    let mut projection = projection_of(writer, id)?;
    projection.hidden = true;
    put_projection(writer, id, &projection)
}

fn contribution_for(event: &HistoryEvent, dir_id: u64) -> Option<Contribution> {
    let completion = event.completion.as_ref()?;
    let (argv, head) = redact::prepare(&event.line);
    (!argv.is_empty()).then_some(Contribution {
        dir_id,
        mode: event.mode.clone(),
        argv,
        head,
        at: event.recorded_at as i64,
        status: completion.status.map(i64::from),
        duration_ms: capped(completion.duration_ms),
        session: event.session.clone(),
        host: event.host.clone(),
    })
}

fn row_for(contribution: &Contribution) -> RunRow {
    RunRow {
        head: contribution.head.clone(),
        runs: 1,
        fails: i64::from(contribution.status.is_some_and(|status| status != 0)),
        last_at: contribution.at,
        last_status: contribution.status,
        total_ms: contribution.duration_ms,
        max_ms: contribution.duration_ms,
        session: contribution.session.clone(),
        host: contribution.host.clone(),
    }
}

fn add_contribution(writer: &Writer<'_, '_>, contribution: &Contribution) -> Option<()> {
    let primary = key::run(contribution.dir_id, &contribution.mode, &contribution.argv);
    match writer
        .get(Tree::Run, &primary)
        .and_then(|value| RunRow::decode(&value))
    {
        Some(mut row) => {
            let next = row_for(contribution);
            if next.last_at >= row.last_at {
                row.absorb(&next);
            } else {
                row.runs += 1;
                row.fails += next.fails;
                row.total_ms += next.total_ms;
                row.max_ms = row.max_ms.max(next.max_ms);
            }
            writer.put(Tree::Run, primary, row.encode())
        }
        None => {
            writer.put(Tree::Run, primary, row_for(contribution).encode())?;
            writer.put(
                Tree::RunByArgv,
                key::by_argv(&contribution.mode, &contribution.argv, contribution.dir_id),
                Vec::new(),
            )
        }
    }
}

fn remove_contribution(writer: &Writer<'_, '_>, contribution: &Contribution) -> Option<()> {
    let primary = key::run(contribution.dir_id, &contribution.mode, &contribution.argv);
    let Some(mut row) = writer
        .get(Tree::Run, &primary)
        .and_then(|value| RunRow::decode(&value))
    else {
        return Some(());
    };
    row.runs = row.runs.saturating_sub(1);
    row.fails = row.fails.saturating_sub(i64::from(
        contribution.status.is_some_and(|status| status != 0),
    ));
    row.total_ms = row.total_ms.saturating_sub(contribution.duration_ms);
    if row.runs <= 0 {
        writer.delete(Tree::Run, &primary);
        writer.delete(
            Tree::RunByArgv,
            &key::by_argv(&contribution.mode, &contribution.argv, contribution.dir_id),
        );
        return Some(());
    }
    writer.put(Tree::Run, primary, row.encode())
}

/// Per-transaction cache eliminating repeated `Tree::Dir` scans and `Tree::History` head seeks.
pub(super) struct ApplyCache {
    imported_dirs: HashMap<(String, String), u64>,
    next_local_id: Option<u64>,
}

impl ApplyCache {
    pub(super) fn load(reader: &super::super::kv::Reader<'_, '_>) -> Self {
        let mut imported_dirs = HashMap::new();
        reader.scan(Tree::Dir, &Span::all(), |key, value| {
            if let Some(id) = Fields::of(key).int()
                && let Some(row) = DirRow::decode(value)
                && row.remote
            {
                imported_dirs.insert((row.host, row.path), id);
            }
            Walk::On
        });
        Self {
            imported_dirs,
            next_local_id: None,
        }
    }

    pub(super) fn reset_local_id(&mut self) {
        self.next_local_id = None;
    }

    fn alloc_local_id(&mut self, writer: &Writer<'_, '_>) -> u64 {
        let id = match self.next_local_id {
            Some(next) => next,
            None => log::next_id(writer),
        };
        self.next_local_id = Some(id.saturating_add(1));
        id
    }

    fn imported_dir(&mut self, writer: &Writer<'_, '_>, event: &HistoryEvent) -> Option<u64> {
        let done = event.completion.as_ref()?;
        let lookup = (event.host.clone(), done.cwd.clone());
        if let Some(&id) = self.imported_dirs.get(&lookup) {
            return Some(id);
        }
        let id = insert_imported_dir(
            writer,
            &DirRow::imported(&done.cwd, done.root.as_deref(), &event.host),
        )?;
        self.imported_dirs.insert(lookup, id);
        Some(id)
    }
}

fn imported_dir(writer: &Writer<'_, '_>, event: &HistoryEvent) -> Option<u64> {
    let done = event.completion.as_ref()?;
    if let Some(found) = writer.find(Tree::Dir, &Span::all(), |key, value| {
        let mut fields = Fields::of(key);
        let id = fields.int()?;
        let row = DirRow::decode(value)?;
        (row.remote && row.host == event.host && row.path == done.cwd).then_some(id)
    }) {
        return Some(found);
    }
    insert_imported_dir(
        writer,
        &DirRow::imported(&done.cwd, done.root.as_deref(), &event.host),
    )
}

pub(in crate::track) fn apply_event(writer: &Writer<'_, '_>, event: &HistoryEvent) -> Option<bool> {
    apply_event_inner(writer, event, None)
}

pub(super) fn apply_event_cached(
    writer: &Writer<'_, '_>,
    event: &HistoryEvent,
    cache: &mut ApplyCache,
) -> Option<bool> {
    apply_event_inner(writer, event, Some(cache))
}

fn apply_event_inner(
    writer: &Writer<'_, '_>,
    event: &HistoryEvent,
    mut cache: Option<&mut ApplyCache>,
) -> Option<bool> {
    let mut projection = projection_of(writer, event.id).unwrap_or(Projection {
        local_id: 0,
        revision: 0,
        deleted: false,
        tie_breaker: [0; 16],
        hidden: false,
        contribution: None,
    });
    if projection.stamp() == event.stamp() {
        return Some(false);
    }
    if let Some(previous) = projection.contribution.take() {
        remove_contribution(writer, &previous)?;
    }
    if event.deleted {
        if projection.local_id != 0 {
            writer.delete(Tree::History, &log::slot(projection.local_id));
            writer.delete_span(Tree::Outcome, &outcome::span_of(projection.local_id));
        }
        projection.hidden = true;
    } else {
        let is_new = projection.local_id == 0;
        if is_new {
            projection.local_id = match cache.as_deref_mut() {
                Some(cache) => cache.alloc_local_id(writer),
                None => log::next_id(writer),
            };
            writer.put(
                Tree::HistoryEvent,
                local_key(projection.local_id),
                event.id.0.to_vec(),
            )?;
        }
        if !projection.hidden {
            let entry = Entry {
                line: event.line.clone(),
                mode: event.mode.clone(),
                session: 0,
                seq: event.seq,
                rewritten: event.rewritten,
            };
            writer.put(
                Tree::History,
                log::slot(projection.local_id),
                log::encode(&entry, event.recorded_at),
            )?;
            if !is_new {
                writer.delete_span(Tree::Outcome, &outcome::span_of(projection.local_id));
            }
        }
        if let Some(done) = &event.completion {
            let dir_id = match cache {
                Some(cache) => cache.imported_dir(writer, event)?,
                None => imported_dir(writer, event)?,
            };
            if !projection.hidden {
                let line = Outcome::line(dir_id, done.status, done.duration_ms);
                writer.put(
                    Tree::Outcome,
                    outcome::slot(projection.local_id, 0),
                    outcome::encode(&line),
                )?;
                for segment in &done.segments {
                    let row = Outcome {
                        segment: segment.segment,
                        join: segment.join.clone(),
                        text: segment.text.clone(),
                        status: segment.status,
                        duration_ms: segment.duration_ms,
                        dir_id: 0,
                    };
                    writer.put(
                        Tree::Outcome,
                        outcome::slot(projection.local_id, row.segment),
                        outcome::encode(&row),
                    )?;
                }
            }
            projection.contribution = contribution_for(event, dir_id);
            if let Some(contribution) = &projection.contribution {
                add_contribution(writer, contribution)?;
            }
        }
    }
    projection.revision = event.revision;
    projection.deleted = event.deleted;
    projection.tie_breaker = event.tie_breaker;
    put_projection(writer, event.id, &projection)?;
    Some(true)
}

/// Tombstone many events in large batches, then prune `History`, `Outcome`, and `Run` in one tx.
pub(super) fn delete_events_bulk(store: &Store, ids: &[EventId]) -> Result<usize, String> {
    let mut deleted = 0usize;
    let mut doomed_locals = HashSet::new();
    let mut contributions = Vec::new();
    let now_ts = super::super::db::now().max(0) as u64;

    for chunk in ids.chunks(BATCH) {
        deleted += store.write_checked(|writer| {
            let mut changed = 0usize;
            for id in chunk {
                let Some(mut event) = event_of(writer, *id) else {
                    continue;
                };
                if event.deleted {
                    continue;
                }
                event.deleted = true;
                event.recorded_at = now_ts;
                event.line = String::new();
                event.completion = None;
                event
                    .advance()
                    .ok_or_else(|| "cannot create an event revision".to_string())?;
                put_event(writer, &event)
                    .ok_or_else(|| "cannot write a history tombstone".to_string())?;
                let mut projection = projection_of(writer, *id).unwrap_or(Projection {
                    local_id: 0,
                    revision: 0,
                    deleted: false,
                    tie_breaker: [0; 16],
                    hidden: false,
                    contribution: None,
                });
                if projection.local_id != 0 {
                    doomed_locals.insert(projection.local_id);
                }
                if let Some(previous) = projection.contribution.take() {
                    contributions.push(previous);
                }
                projection.revision = event.revision;
                projection.deleted = true;
                projection.tie_breaker = event.tie_breaker;
                projection.hidden = true;
                put_projection(writer, *id, &projection)
                    .ok_or_else(|| "cannot write a history projection".to_string())?;
                changed += 1;
            }
            Ok(changed)
        })?;
    }

    if doomed_locals.is_empty() && contributions.is_empty() {
        return Ok(deleted);
    }

    store.write_checked(|writer| {
        if !doomed_locals.is_empty() {
            writer
                .retain_tree(Tree::History, |k, _| {
                    log::id_of_key(k).is_none_or(|id| !doomed_locals.contains(&id))
                })
                .ok_or_else(|| "cannot prune deleted history rows".to_string())?;
            writer
                .retain_tree(Tree::Outcome, |k, _| {
                    Fields::of(k)
                        .int()
                        .map(|slot| u64::MAX - slot)
                        .is_none_or(|id| !doomed_locals.contains(&id))
                })
                .ok_or_else(|| "cannot prune deleted outcome rows".to_string())?;
        }
        if !contributions.is_empty() {
            let mut deltas: HashMap<Vec<u8>, (i64, i64, i64, Vec<u8>)> = HashMap::new();
            for c in &contributions {
                let primary = key::run(c.dir_id, &c.mode, &c.argv);
                let fails = i64::from(c.status.is_some_and(|s| s != 0));
                deltas
                    .entry(primary)
                    .and_modify(|e| {
                        e.0 += 1;
                        e.1 += fails;
                        e.2 += c.duration_ms;
                    })
                    .or_insert_with(|| {
                        (
                            1,
                            fails,
                            c.duration_ms,
                            key::by_argv(&c.mode, &c.argv, c.dir_id),
                        )
                    });
            }
            let mut dead_runs = HashSet::new();
            let mut dead_twins = HashSet::new();
            for (primary, (runs_dec, fails_dec, ms_dec, twin)) in deltas {
                let Some(mut row) = writer
                    .get(Tree::Run, &primary)
                    .and_then(|value| RunRow::decode(&value))
                else {
                    continue;
                };
                row.runs = row.runs.saturating_sub(runs_dec);
                row.fails = row.fails.saturating_sub(fails_dec);
                row.total_ms = row.total_ms.saturating_sub(ms_dec);
                if row.runs <= 0 {
                    dead_runs.insert(primary);
                    dead_twins.insert(twin);
                } else {
                    writer
                        .put(Tree::Run, primary, row.encode())
                        .ok_or_else(|| "cannot update run aggregate".to_string())?;
                }
            }
            if !dead_runs.is_empty() {
                writer
                    .retain_tree(Tree::RunByArgv, |k, _| !dead_twins.contains(k))
                    .ok_or_else(|| "cannot prune run index".to_string())?;
                writer
                    .retain_tree(Tree::Run, |k, _| !dead_runs.contains(k))
                    .ok_or_else(|| "cannot prune runs".to_string())?;
            }
        }
        Ok(())
    })?;
    Ok(deleted)
}
