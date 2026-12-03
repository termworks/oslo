use super::*;

pub(super) fn stats_command(args: &[String]) -> Result<(), String> {
    let options = parse_stats(args)?;
    let events = open_current(true)?.events(&options.filter);
    let visible: Vec<&HistoryEvent> = events.iter().filter(|event| !event.deleted).collect();
    let failures = visible
        .iter()
        .filter(|event| {
            event
                .completion
                .as_ref()
                .and_then(|done| done.status)
                .is_some_and(|status| status != 0)
        })
        .count();
    let completed = visible
        .iter()
        .filter(|event| event.completion.is_some())
        .count();
    let duration_ms: i64 = visible
        .iter()
        .filter_map(|event| event.completion.as_ref())
        .map(|done| done.duration_ms)
        .fold(0_i64, i64::saturating_add);
    let successes = visible
        .iter()
        .filter(|event| event.completion.as_ref().and_then(|done| done.status) == Some(0))
        .count();
    let first_at = visible.iter().map(|event| event.recorded_at).min();
    let last_at = visible.iter().map(|event| event.recorded_at).max();
    let hosts: BTreeSet<&str> = visible.iter().map(|event| event.host.as_str()).collect();
    let directories: BTreeSet<&str> = visible
        .iter()
        .filter_map(|event| event.completion.as_ref().map(|done| done.cwd.as_str()))
        .collect();
    let commands: BTreeSet<(&str, &str)> = visible
        .iter()
        .map(|event| (event.mode.as_str(), event.line.as_str()))
        .collect();
    let value = json!({
        "events": visible.len(),
        "commands": commands.len(),
        "completed": completed,
        "successes": successes,
        "failures": failures,
        "hosts": hosts.len(),
        "directories": directories.len(),
        "duration_ms": duration_ms,
        "first_at": first_at,
        "last_at": last_at,
    });
    if options.json {
        println!("{value}");
    } else {
        for key in [
            "events",
            "commands",
            "completed",
            "successes",
            "failures",
            "hosts",
            "directories",
            "duration_ms",
            "first_at",
            "last_at",
        ] {
            println!("{key}\t{}", value[key]);
        }
    }
    Ok(())
}

fn parse_stats(args: &[String]) -> Result<QueryOptions, String> {
    let mut options = QueryOptions::default();
    let mut at = 0;
    while at < args.len() {
        match args[at].as_str() {
            "--json" => options.json = true,
            "--host" => {
                at += 1;
                options.filter.host = Some(value(args, at, "host")?.to_string());
            }
            "--since" => {
                at += 1;
                options.filter.since = Some(since(value(args, at, "duration")?)?);
            }
            argument => return Err(format!("usage: unknown stats option {argument:?}")),
        }
        at += 1;
    }
    Ok(options)
}

pub(super) fn verify_command(args: &[String]) -> Result<(), String> {
    let (path, json_output) = optional_path_and_json(args, "verify")?;
    let status = verify_file(&path)?;
    if json_output {
        println!(
            "{}",
            json!({"ok": true, "path": status.path, "schema": status.schema})
        );
    } else {
        println!("ok\t{}", status.path);
    }
    Ok(())
}

pub(super) fn sync_command(args: &[String]) -> Result<(), String> {
    let mut paths = Vec::new();
    let mut dry_run = false;
    let mut json_output = false;
    for argument in args {
        match argument.as_str() {
            "--dry-run" => dry_run = true,
            "--json" => json_output = true,
            flag if flag.starts_with('-') => {
                return Err(format!("usage: unknown sync option {flag:?}"));
            }
            path => paths.push(PathBuf::from(path)),
        }
    }
    let (left, right) = match paths.as_slice() {
        [other] => (current_path()?, other.clone()),
        [left, right] => (left.clone(), right.clone()),
        _ => {
            return Err("usage: takes one file, or two".to_string());
        }
    };
    let report = sync_files(&left, &right, dry_run)?;
    let value = json!({
        "dry_run": dry_run,
        "left": {
            "added": report.added_left,
            "updated": report.updated_left,
            "deleted": report.deleted_left,
            "applied": report.applied_left,
        },
        "right": {
            "added": report.added_right,
            "updated": report.updated_right,
            "deleted": report.deleted_right,
            "applied": report.applied_right,
        },
        "unchanged": report.unchanged,
    });
    if json_output {
        println!("{value}");
    } else {
        println!(
            "left\tadded={} updated={} deleted={} applied={}",
            report.added_left, report.updated_left, report.deleted_left, report.applied_left
        );
        println!(
            "right\tadded={} updated={} deleted={} applied={}",
            report.added_right, report.updated_right, report.deleted_right, report.applied_right
        );
        println!("unchanged\t{}", report.unchanged);
    }
    Ok(())
}

pub(super) fn delete_command(args: &[String]) -> Result<(), String> {
    let mut yes = false;
    let mut ids = Vec::new();
    for argument in args {
        match argument.as_str() {
            "--yes" => yes = true,
            flag if flag.starts_with('-') => {
                return Err(format!("usage: unknown delete option {flag:?}"));
            }
            id => ids.push(EventId::from_str(id).map_err(|error| format!("usage: {error}"))?),
        }
    }
    if ids.is_empty() {
        return Err("usage: needs at least one event ID to delete".to_string());
    }
    if !yes && !confirm(&format!("delete {} history event(s)?", ids.len()))? {
        return Ok(());
    }
    println!("deleted\t{}", open_current(false)?.delete_events(&ids)?);
    Ok(())
}

pub(super) fn clear_command(args: &[String]) -> Result<(), String> {
    if args != ["--yes"] {
        return Err("usage: takes --yes and nothing else; there is no prompt to skip".to_string());
    }
    println!("deleted\t{}", open_current(false)?.clear_events()?);
    // The predictor's snapshot is a distillation of exactly what was just deleted. A shell that
    // kept it would still be able to suggest a line the user asked it to forget, which is the
    // same leak as not clearing at all — only harder to notice.
    #[cfg(feature = "vista")]
    if let Some(path) = oslo_base::predict::default_path(
        std::env::var("XDG_DATA_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    ) && let Err(err) = oslo_base::predict::forget_saved(&path)
    {
        return Err(format!("clear model: {err}"));
    }
    Ok(())
}

pub(super) fn prune_command(args: &[String]) -> Result<(), String> {
    let dry_run = args.iter().any(|arg| arg == "--dry-run");
    let yes = args.iter().any(|arg| arg == "--yes");
    if args.iter().any(|arg| arg != "--dry-run" && arg != "--yes") {
        return Err("usage: takes only --dry-run and --yes".to_string());
    }
    if dry_run {
        let preview = open_current(true)?.sweep_preview();
        println!(
            "dry-run\trun-rows={} missing-directories={} expired-directories={}",
            preview.run_rows, preview.missing_directories, preview.expired_directories
        );
        return Ok(());
    }
    if !yes {
        return Err("usage: mutating prune requires --yes".to_string());
    }
    println!("removed-runs\t{}", open_current(false)?.sweep());
    Ok(())
}

pub(super) fn compact_command(args: &[String]) -> Result<(), String> {
    let mut path = None;
    let mut older_than: Option<u64> = None;
    let mut all_tombstones = false;
    let mut dry_run = false;
    let mut yes = false;
    let mut json_output = false;

    let mut at = 0;
    while at < args.len() {
        match args[at].as_str() {
            "--older-than" => {
                at += 1;
                older_than = Some(duration_seconds(value(args, at, "duration")?)?);
            }
            "--all-tombstones" => all_tombstones = true,
            "--dry-run" => dry_run = true,
            "--yes" => yes = true,
            "--json" => json_output = true,
            flag if flag.starts_with('-') => {
                return Err(format!("usage: unknown compact option {flag:?}"));
            }
            file if path.is_none() => path = Some(PathBuf::from(file)),
            _ => return Err("usage: compact takes one file at most".to_string()),
        }
        at += 1;
    }

    if all_tombstones && older_than.is_some() {
        return Err("usage: --all-tombstones and --older-than cannot be combined".to_string());
    }
    if !dry_run && !yes {
        return Err("usage: mutating compact requires --yes".to_string());
    }

    let target = path.unwrap_or(current_path()?);
    let cutoff = if all_tombstones {
        Some(u64::MAX)
    } else {
        let max_age = older_than.unwrap_or(DEFAULT_TOMBSTONE_MAX_AGE_SECS);
        Some(now().saturating_sub(max_age))
    };

    let report = compact_file(&target, cutoff, dry_run)?;
    let reclaimed = report.size_before.saturating_sub(report.size_after);
    if json_output {
        println!(
            "{}",
            json!({
                "dry_run": dry_run,
                "path": target.display().to_string(),
                "size_before": report.size_before,
                "size_after": report.size_after,
                "reclaimed": reclaimed,
                "visible": report.visible,
                "tombstones_dropped": report.tombstones_dropped,
                "tombstones_kept": report.tombstones_kept,
                "free_pages_before": report.free_pages_before,
                "free_pages_after": report.free_pages_after,
            })
        );
    } else if dry_run {
        println!(
            "dry-run\tsize={} visible={} tombstones-drop={} tombstones-keep={} free-pages={}",
            report.size_before,
            report.visible,
            report.tombstones_dropped,
            report.tombstones_kept,
            report.free_pages_before
        );
    } else {
        println!(
            "compacted\tsize-before={} size-after={} reclaimed={} visible={} tombstones-dropped={} tombstones-kept={}",
            report.size_before,
            report.size_after,
            reclaimed,
            report.visible,
            report.tombstones_dropped,
            report.tombstones_kept
        );
    }
    Ok(())
}
