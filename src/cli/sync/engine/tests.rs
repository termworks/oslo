use super::*;
use crate::cli::sync::handshake::run_pair_initiator;
use crate::cli::sync::lock::{PeerState, SyncLock};
use crate::cli::sync::store::default_scopes;
use oslo_base::dirs::{self, MarkRecord};
use oslo_base::track::{EventId, HistoryEvent, Track};
use sha2::{Digest, Sha256};
use std::io::{BufReader, BufWriter};
use std::os::unix::net::UnixStream;

struct TestNode {
    node: NodeStore,
    lock: SyncLock,
    auto_trust: bool,
}

fn make_node(
    dir: &std::path::Path,
    dir_name: &str,
    host_name: &str,
    key: Option<[u8; 32]>,
    auto_trust: bool,
) -> TestNode {
    let data_dir = dir.join("data").join(dir_name);
    let state_dir = dir.join("state").join(dir_name);
    std::fs::create_dir_all(&data_dir).unwrap();
    let mut lock = SyncLock::load(Some(&state_dir)).expect("load lock");
    lock.self_id.name = host_name.to_string();
    let node = NodeStore {
        role: lock.self_id.role,
        profile: "default".to_string(),
        data_dir,
        profile_key: key,
        scripts_ledger: None,
    };
    TestNode {
        node,
        lock,
        auto_trust,
    }
}

fn pair_nodes(a: &mut TestNode, b: &mut TestNode, host_b: &str, role_b: PeerRole) {
    let (s1, s2) = UnixStream::pair().expect("unix stream pair");
    let scopes = default_scopes();
    let b_node = b.node.clone();
    let b_auto = b.auto_trust;
    let b_state_dir = b.lock.lock_path().parent().unwrap().to_path_buf();
    let b_name = b.lock.self_id.name.clone();
    let handle = std::thread::spawn(move || {
        let mut lk = SyncLock::load(Some(&b_state_dir)).unwrap();
        lk.self_id.name = b_name;
        let mut r = BufReader::new(s2.try_clone().unwrap());
        let mut w = BufWriter::new(s2);
        run_responder(
            &mut r, &mut w, &b_node, &mut lk, &scopes, b_auto, true, true,
        )
        .expect("pair responder ok");
        lk
    });
    let mut spec = PeerSpec::from_target(host_b);
    spec.name = b.lock.self_id.name.clone();
    spec.role = role_b;
    let mut r = BufReader::new(s1.try_clone().unwrap());
    let mut w = BufWriter::new(s1);
    run_pair_initiator(&mut r, &mut w, &mut a.lock, &spec, a.auto_trust)
        .expect("pair initiator ok");
    b.lock = handle.join().expect("pair responder joined");
    b.node.role = b.lock.self_id.role;
}

fn sync_pair(a: &mut TestNode, b: &mut TestNode, scopes: &[String]) -> SessionOutcome {
    let (s1, s2) = UnixStream::pair().expect("unix stream pair");
    let b_node = b.node.clone();
    let b_auto = b.auto_trust;
    let b_state_dir = b.lock.lock_path().parent().unwrap().to_path_buf();
    let b_name = b.lock.self_id.name.clone();
    let scopes_b = scopes.to_vec();
    let handle = std::thread::spawn(move || {
        let mut lk = SyncLock::load(Some(&b_state_dir)).unwrap();
        lk.self_id.name = b_name;
        let mut r = BufReader::new(s2.try_clone().unwrap());
        let mut w = BufWriter::new(s2);
        run_responder(
            &mut r, &mut w, &b_node, &mut lk, &scopes_b, b_auto, false, true,
        )
        .expect("responder ok");
        lk
    });
    let expected = a
        .lock
        .peers
        .get(&b.lock.self_id.node_id)
        .map(|p| p.to_peer_spec());
    let mut r = BufReader::new(s1.try_clone().unwrap());
    let mut w = BufWriter::new(s1);
    let outcome = run_initiator(
        &mut r,
        &mut w,
        &a.node,
        &mut a.lock,
        expected.as_ref(),
        scopes,
        Direction::Both,
        false,
        a.auto_trust,
        false,
    )
    .expect("initiator ok");
    b.lock = handle.join().expect("responder joined");
    outcome
}

fn add_history_event(node: &NodeStore, line: &str, host: &str, at: u64) {
    let db = node.history_db();
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let track = Track::open(&db).expect("open hist.db");
    let digest = Sha256::digest(format!("{host}:{at}:{line}").as_bytes());
    let mut id = [0u8; 32];
    id.copy_from_slice(&digest);
    let mut tie = [0u8; 16];
    tie.copy_from_slice(&digest[..16]);
    let event = HistoryEvent {
        id: EventId(id),
        revision: 1,
        deleted: false,
        tie_breaker: tie,
        line: line.to_string(),
        mode: "sh".to_string(),
        recorded_at: at,
        host: host.to_string(),
        session: format!("{host}-1"),
        seq: 1,
        rewritten: false,
        completion: None,
    };
    track.import_events(&[event], false).expect("import event");
}

#[test]
fn untrusted_mitm_and_revocation_are_enforced() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let key = [0x11u8; 32];
    let mut alice = make_node(tmp.path(), "alice", "alice", Some(key), false);
    let mut bob = make_node(tmp.path(), "bob", "bob", Some(key), false);
    let mut rogue = make_node(tmp.path(), "rogue", "bob", Some(key), false);
    let scopes = default_scopes();

    // Untrusted peer is rejected in strict mesh mode.
    {
        let (s1, s2) = UnixStream::pair().unwrap();
        let bn = bob.node.clone();
        let bdir = bob.lock.lock_path().parent().unwrap().to_path_buf();
        let sc = scopes.clone();
        let h = std::thread::spawn(move || {
            let mut lk = SyncLock::load(Some(&bdir)).unwrap();
            let mut r = BufReader::new(s2.try_clone().unwrap());
            let mut w = BufWriter::new(s2);
            let _ = run_responder(&mut r, &mut w, &bn, &mut lk, &sc, false, false, true);
        });
        let mut r = BufReader::new(s1.try_clone().unwrap());
        let mut w = BufWriter::new(s1);
        let err = run_initiator(
            &mut r,
            &mut w,
            &alice.node,
            &mut alice.lock,
            None,
            &scopes,
            Direction::Both,
            false,
            false,
            false,
        )
        .unwrap_err();
        drop((r, w));
        let _ = h.join();
        assert!(err.contains("not trusted"), "got: {err}");
    }

    // Pair alice <-> bob, then simulate rogue impersonating bob with a different Ed25519 key.
    pair_nodes(&mut alice, &mut bob, "bob.netbird", PeerRole::Peer);
    let mut tampered = alice.lock.roster[0].clone();
    tampered.subject_name = "evil".to_string();
    assert!(tampered.verify().is_err());

    rogue
        .lock
        .pin_trusted_peer(
            &alice.lock.self_id.node_id,
            "alice",
            "",
            0,
            "",
            "",
            "",
            &alice.lock.self_id.pubkey,
            PeerRole::Peer,
        )
        .unwrap();
    rogue.lock.save().unwrap();
    {
        let (s1, s2) = UnixStream::pair().unwrap();
        let rn = rogue.node.clone();
        let rdir = rogue.lock.lock_path().parent().unwrap().to_path_buf();
        let sc = scopes.clone();
        let h = std::thread::spawn(move || {
            let mut lk = SyncLock::load(Some(&rdir)).unwrap();
            let mut r = BufReader::new(s2.try_clone().unwrap());
            let mut w = BufWriter::new(s2);
            let _ = run_responder(&mut r, &mut w, &rn, &mut lk, &sc, false, false, true);
        });
        let pinned_bob = alice.lock.peers[&bob.lock.self_id.node_id].to_peer_spec();
        let mut r = BufReader::new(s1.try_clone().unwrap());
        let mut w = BufWriter::new(s1);
        let err = run_initiator(
            &mut r,
            &mut w,
            &alice.node,
            &mut alice.lock,
            Some(&pinned_bob),
            &scopes,
            Direction::Both,
            false,
            false,
            false,
        )
        .unwrap_err();
        drop((r, w));
        let _ = h.join();
        assert!(err.contains("pubkey mismatch"), "got: {err}");
    }

    alice.lock.untrust_peer("bob").unwrap();
    assert_eq!(
        alice.lock.peers[&bob.lock.self_id.node_id].state,
        PeerState::Revoked
    );
}

#[test]
fn five_node_mesh_converges_through_keyless_blind_relay() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let shared_key = [0x42u8; 32];
    let mut a = make_node(tmp.path(), "tron", "tron", Some(shared_key), false);
    let mut b = make_node(tmp.path(), "core", "core", Some(shared_key), false);
    let mut c = make_node(tmp.path(), "lama", "lama", Some(shared_key), true);
    let mut d = make_node(tmp.path(), "nova", "nova", Some(shared_key), true);
    let mut e = make_node(tmp.path(), "zeta", "zeta", Some(shared_key), false);
    let mut hive = make_node(tmp.path(), "hive", "hive", None, false);

    // One-shot pairing with hive --relay (zero init.lua peer config!).
    for n in [&mut a, &mut b, &mut c, &mut d, &mut e] {
        pair_nodes(n, &mut hive, "hive.netbird", PeerRole::Relay);
    }
    assert_eq!(hive.lock.self_id.role, PeerRole::Relay);

    add_history_event(&a.node, "cargo test --workspace", "tron", 100);
    add_history_event(&b.node, "nim c src/desk.nim", "core", 101);
    add_history_event(&c.node, "go test ./...", "lama", 102);
    add_history_event(&d.node, "git status", "nova", 103);
    add_history_event(&e.node, "oslo sync", "zeta", 104);

    let stamp1 = Stamp::first().unwrap();
    dirs::apply_marks_sync(
        &a.node.marks_file(),
        &dirs::marks_ledger_path(&a.node.marks_file()),
        &[MarkRecord {
            name: "tools".to_string(),
            path: "/home/bresilla/data/code/tools".to_string(),
            stamp: stamp1,
        }],
        false,
    )
    .unwrap();

    #[cfg(feature = "secrets")]
    {
        let kept = oslo::secrets::sync::Kept {
            stamp: Stamp::first().unwrap(),
            sealed: b"OSLO3-fake-ciphertext-work".to_vec(),
        };
        oslo::secrets::sync::apply_records_all(
            &b.node.data_dir,
            &[("work/api-key".to_string(), oslo::secrets::sync::wrap(&kept))],
            false,
        )
        .unwrap();
    }

    let scopes = default_scopes();

    // Round 1: sync with hive propagates signed roster!
    sync_pair(&mut a, &mut hive, &scopes);
    sync_pair(&mut b, &mut hive, &scopes);
    sync_pair(&mut c, &mut hive, &scopes);
    sync_pair(&mut d, &mut hive, &scopes);
    sync_pair(&mut e, &mut hive, &scopes);
    sync_pair(&mut a, &mut hive, &scopes);
    sync_pair(&mut c, &mut hive, &scopes);
    sync_pair(&mut b, &mut hive, &scopes);

    // tron (auto_trust=false) sees core as pending; lama & nova (auto_trust=true) auto-trusted each other!
    assert_eq!(
        a.lock.peers.get(&b.lock.self_id.node_id).map(|p| p.state),
        Some(PeerState::Pending)
    );
    assert_eq!(
        c.lock.peers.get(&d.lock.self_id.node_id).map(|p| p.state),
        Some(PeerState::Trusted)
    );
    assert_eq!(
        d.lock.peers.get(&c.lock.self_id.node_id).map(|p| p.state),
        Some(PeerState::Trusted)
    );

    // Promote zeta <-> core locally and run direct peer-to-peer edges!
    e.lock.promote_pending("core").unwrap();
    e.lock.save().unwrap();
    b.lock.promote_pending("zeta").unwrap();
    b.lock.save().unwrap();
    sync_pair(&mut c, &mut d, &scopes);
    sync_pair(&mut e, &mut b, &scopes);

    #[cfg(feature = "crypt")]
    {
        let relay_hist = relay::snapshot(&hive.node.data_dir, "default", "history").unwrap();
        assert!(!relay_hist.is_empty());
        for (_, bytes) in relay_hist.values() {
            assert!(
                !bytes.windows(10).any(|w| w == b"cargo test"),
                "blind relay must not store plaintext command lines"
            );
        }
    }

    // Round 2: bring everyone to full convergence.
    for n in [&mut b, &mut e, &mut d, &mut c, &mut a] {
        sync_pair(n, &mut hive, &scopes);
    }

    for tn in [&a, &b, &c, &d, &e] {
        let track = Track::open_existing(&tn.node.history_db(), true).unwrap();
        let evs = track.events(&oslo::track::HistoryFilter::default());
        assert_eq!(
            evs.len(),
            5,
            "node {} should have 5 events",
            tn.lock.self_id.name
        );
        let mut pairs: Vec<(String, String)> =
            evs.into_iter().map(|ev| (ev.host, ev.line)).collect();
        pairs.sort();
        assert_eq!(
            pairs,
            vec![
                ("core".to_string(), "nim c src/desk.nim".to_string()),
                ("lama".to_string(), "go test ./...".to_string()),
                ("nova".to_string(), "git status".to_string()),
                ("tron".to_string(), "cargo test --workspace".to_string()),
                ("zeta".to_string(), "oslo sync".to_string()),
            ]
        );

        let marks = dirs::sync_marks_snapshot(
            &tn.node.marks_file(),
            &dirs::marks_ledger_path(&tn.node.marks_file()),
        );
        assert_eq!(
            marks.get("tools").map(|m| m.path.as_str()),
            Some("/home/bresilla/data/code/tools")
        );

        #[cfg(feature = "secrets")]
        {
            let secs = oslo::secrets::sync::sync_snapshot_all(&tn.node.data_dir).unwrap();
            assert!(secs.contains_key("work/api-key"));
        }
    }

    // Round 3: idempotence.
    let again = sync_pair(&mut a, &mut hive, &scopes);
    assert_eq!(again.pulled_total(), 0);
    assert_eq!(again.pushed_total(), 0);
}
