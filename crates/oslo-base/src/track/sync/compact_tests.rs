use super::*;
use crate::track::{HistoryFilter, Track, status_file, sync_files, verify_file};

fn make_event(id: u8, line: &str, recorded_at: u64, deleted: bool) -> HistoryEvent {
    HistoryEvent {
        id: EventId([id; 32]),
        revision: if deleted { 2 } else { 1 },
        deleted,
        tie_breaker: [id; 16],
        line: if deleted {
            String::new()
        } else {
            line.to_string()
        },
        mode: "sh".to_string(),
        recorded_at,
        host: "core".to_string(),
        session: "sess-1".to_string(),
        seq: u32::from(id),
        rewritten: false,
        completion: if deleted {
            None
        } else {
            Some(HistoryCompletion {
                cwd: "/work".to_string(),
                root: None,
                status: Some(0),
                duration_ms: 10,
                segments: Vec::new(),
            })
        },
    }
}

#[test]
fn compact_reclaims_space_after_clearing_many_events() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("hist.db");
    let track = Track::open(&path).expect("open");

    let mut events = Vec::new();
    for i in 0u32..1000 {
        let mut id = [0u8; 32];
        id[..4].copy_from_slice(&i.to_be_bytes());
        events.push(HistoryEvent {
            id: EventId(id),
            revision: 1,
            deleted: false,
            tie_breaker: [1; 16],
            line: format!(
                "cargo test --package crate-{i} -- --nocapture --extra-padding-{}",
                "x".repeat(64)
            ),
            mode: "sh".to_string(),
            recorded_at: 1_700_000_000 + u64::from(i),
            host: "core".to_string(),
            session: "s1".to_string(),
            seq: i,
            rewritten: false,
            completion: Some(HistoryCompletion {
                cwd: "/home/user/project".to_string(),
                root: Some("/home/user/project".to_string()),
                status: Some(0),
                duration_ms: 25,
                segments: Vec::new(),
            }),
        });
    }
    track.import_events(&events, false).expect("import");
    let cleared = track.clear_events().expect("clear");
    assert_eq!(cleared, 1000);
    drop(track);

    let before = status_file(&path).expect("status before");
    assert_eq!(before.visible, 0);
    assert_eq!(before.tombstones, 1000);

    let preview = compact_file(&path, Some(u64::MAX), true).expect("dry-run");
    assert_eq!(preview.tombstones_dropped, 1000);
    assert_eq!(preview.tombstones_kept, 0);
    assert_eq!(status_file(&path).unwrap().tombstones, 1000);

    let report = compact_file(&path, Some(u64::MAX), false).expect("compact");
    assert_eq!(report.visible, 0);
    assert_eq!(report.tombstones_dropped, 1000);
    assert_eq!(report.tombstones_kept, 0);
    assert_eq!(report.free_pages_after, 0);
    assert!(
        report.size_after < report.size_before,
        "expected size shrink: before={} after={}",
        report.size_before,
        report.size_after
    );

    let after = verify_file(&path).expect("verify compacted");
    assert_eq!(after.events, 0);
    assert_eq!(after.visible, 0);
    assert_eq!(after.tombstones, 0);
    assert_eq!(after.projections, 0);
}

#[test]
fn compact_respects_tombstone_retention_and_preserves_sync_deletions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let left_path = dir.path().join("left.db");
    let right_path = dir.path().join("right.db");

    let live = make_event(1, "echo keep-me", 1_700_000_000, false);
    let old_tomb = make_event(2, "old-secret", 1_600_000_000, true);
    let fresh_tomb = make_event(3, "fresh-secret", 1_700_000_500, true);
    let fresh_live_on_peer = make_event(3, "fresh-secret", 1_700_000_100, false);

    {
        let left = Track::open(&left_path).expect("left");
        left.import_events(&[live.clone(), old_tomb.clone(), fresh_tomb.clone()], false)
            .expect("seed left");
        let right = Track::open(&right_path).expect("right");
        right
            .import_events(&[live.clone(), fresh_live_on_peer], false)
            .expect("seed right");
    }

    let cutoff = 1_650_000_000;
    let report = compact_file(&left_path, Some(cutoff), false).expect("compact left");
    assert_eq!(report.visible, 1);
    assert_eq!(report.tombstones_dropped, 1);
    assert_eq!(report.tombstones_kept, 1);

    let status = verify_file(&left_path).expect("verify left");
    assert_eq!(status.events, 2);
    assert_eq!(status.visible, 1);
    assert_eq!(status.tombstones, 1);

    sync_files(&left_path, &right_path, false).expect("sync after compact");
    let right = Track::open_existing(&right_path, true).expect("reopen right");
    let visible = right.events(&HistoryFilter::default());
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].line, "echo keep-me");
}

#[test]
fn large_import_trim_sweep_and_compact_keep_db_valid_and_tight() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("hist.db");
    let track = Track::open(&path).expect("open");

    let mut events = Vec::with_capacity(2_500);
    for i in 0u32..2_500 {
        let mut id = [0u8; 32];
        id[..4].copy_from_slice(&i.to_be_bytes());
        events.push(HistoryEvent {
            id: EventId(id),
            revision: 1,
            deleted: false,
            tie_breaker: [1; 16],
            line: format!("cargo check --package pkg-{} --test t-{i}", i % 300),
            mode: "sh".to_string(),
            recorded_at: 1_700_000_000 + u64::from(i),
            host: "core".to_string(),
            session: "s1".to_string(),
            seq: i,
            rewritten: false,
            completion: Some(HistoryCompletion {
                cwd: format!("/work/repo-{}", i % 50),
                root: Some(format!("/work/repo-{}", i % 50)),
                status: Some(0),
                duration_ms: 15,
                segments: Vec::new(),
            }),
        });
    }
    let imp = track.import_events(&events, false).expect("import");
    assert_eq!(imp.added, 2_500);
    assert_eq!(imp.applied, 2_500);
    assert!(track.trim(500));
    assert_eq!(track.recent(1_000).len(), 500);
    track.sweep();
    drop(track);

    let report = compact_file(&path, Some(u64::MAX), false).expect("compact");
    assert_eq!(report.free_pages_after, 0);
    let status = verify_file(&path).expect("verify");
    assert_eq!(status.visible, 2_500);
    assert_eq!(status.pending_projections, 0);
}
