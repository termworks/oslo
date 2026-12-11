//! `tw-sync/2` mutual Ed25519 challenge-response handshake and `--pair` onboarding for `oslo`.

use super::lock::{LockedPeer, PeerState, SyncLock};
use super::roster::{
    decode_pubkey, decode_roster_list, node_id_from_pub, random_nonce, verify_auth_challenge,
};
use super::wire::{PROTO_VERSION, read_frame, write_frame};
use oslo_base::mesh::{PeerRole, PeerSpec};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA_VERSION: u64 = 2;

pub struct InitiatorAuth {
    pub remote_name: String,
    pub remote_role: PeerRole,
    pub remote_scopes: Vec<String>,
}

pub struct ResponderAuth {
    pub caller_id: String,
    pub remote_role: PeerRole,
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Client side of `oslo sync trust <host> [--relay]`.
pub fn run_pair_initiator<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    lock: &mut SyncLock,
    target: &PeerSpec,
    auto_trust: bool,
) -> Result<LockedPeer, String> {
    lock.ensure_self_attestation();
    let nonce_a = random_nonce()?;
    write_frame(
        writer,
        &json!({
            "t": "hello",
            "proto": PROTO_VERSION,
            "tool": "oslo",
            "schema": SCHEMA_VERSION,
            "mode": "pair",
            "node_id": lock.self_id.node_id,
            "name": lock.self_id.name,
            "pubkey": lock.self_id.pubkey,
            "role": lock.self_id.role.as_str(),
            "want_remote_role": target.role.as_str(),
            "nonce": nonce_a,
        }),
    )?;

    let ack = read_frame(reader)
        .map_err(|_| "remote peer did not answer oslo pair handshake".to_string())?;
    if ack.get("t").and_then(Value::as_str) == Some("error") {
        return Err(ack
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("remote error")
            .to_string());
    }
    if ack.get("t").and_then(Value::as_str) != Some("hello_ack")
        || ack.get("proto").and_then(Value::as_str) != Some(PROTO_VERSION)
        || ack.get("tool").and_then(Value::as_str) != Some("oslo")
    {
        return Err("remote peer does not speak tw-sync/2 for oslo".to_string());
    }

    let remote_id = ack.get("node_id").and_then(Value::as_str).unwrap_or("");
    let remote_name = ack.get("name").and_then(Value::as_str).unwrap_or("");
    let remote_pub = ack.get("pubkey").and_then(Value::as_str).unwrap_or("");
    let remote_nonce = ack.get("nonce").and_then(Value::as_str).unwrap_or("");
    let remote_sig = ack.get("sig").and_then(Value::as_str).unwrap_or("");
    let remote_role = if target.role == PeerRole::Relay
        || ack.get("role").and_then(Value::as_str) == Some("relay")
    {
        PeerRole::Relay
    } else {
        PeerRole::Peer
    };

    verify_auth_challenge(
        remote_pub,
        &nonce_a,
        remote_nonce,
        &lock.self_id.node_id,
        remote_id,
        remote_sig,
    )?;

    let peer_name = if !target.name.is_empty() && target.name != target.host {
        target.name.as_str()
    } else if !remote_name.is_empty() {
        remote_name
    } else {
        target.host.as_str()
    };

    let pinned = lock.pin_trusted_peer(
        remote_id,
        peer_name,
        &target.host,
        target.port.unwrap_or(0),
        target.user.as_deref().unwrap_or(""),
        target.key.as_deref().unwrap_or(""),
        target.bin.as_deref().unwrap_or(""),
        remote_pub,
        remote_role,
    )?;

    let sig_a = lock
        .key()
        .sign_auth_challenge(remote_nonce, &nonce_a, remote_id);
    let roster_json: Vec<Value> = lock.roster.iter().map(|e| e.to_json()).collect();
    write_frame(
        writer,
        &json!({ "t": "auth_finish", "sig": sig_a, "roster": roster_json }),
    )?;

    let done = read_frame(reader)?;
    if done.get("t").and_then(Value::as_str) == Some("error") {
        return Err(done
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("pair error")
            .to_string());
    }
    let incoming = decode_roster_list(done.get("roster"));
    lock.merge_roster(&incoming, auto_trust);
    lock.save()?;
    Ok(pinned)
}

/// Mutual `tw-sync/2` handshake + `roster_sync` for the initiator side.
#[allow(clippy::too_many_arguments)]
pub fn initiator_handshake<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    lock: &mut SyncLock,
    expected: Option<&PeerSpec>,
    profile: &str,
    local_fp: &str,
    wanted_scopes: &[String],
    auto_trust: bool,
    dry_run: bool,
    allow_profile_match: bool,
) -> Result<InitiatorAuth, String> {
    lock.ensure_self_attestation();
    let nonce_a = random_nonce()?;

    write_frame(
        writer,
        &json!({
            "t": "hello",
            "proto": PROTO_VERSION,
            "tool": "oslo",
            "schema": SCHEMA_VERSION,
            "mode": "sync",
            "node_id": lock.self_id.node_id,
            "name": lock.self_id.name,
            "pubkey": lock.self_id.pubkey,
            "role": lock.self_id.role.as_str(),
            "nonce": nonce_a,
            "profile": profile,
            "key_fp": local_fp,
            "scopes": wanted_scopes,
            "profile_match": allow_profile_match,
        }),
    )
    .map_err(|_| "did not answer as an oslo that can sync".to_string())?;

    let ack =
        read_frame(reader).map_err(|_| "did not answer as an oslo that can sync".to_string())?;
    if ack.get("t").and_then(Value::as_str) == Some("error") {
        return Err(ack
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("remote error")
            .to_string());
    }
    if ack.get("t").and_then(Value::as_str) != Some("hello_ack")
        || ack.get("proto").and_then(Value::as_str) != Some(PROTO_VERSION)
        || ack.get("tool").and_then(Value::as_str) != Some("oslo")
    {
        return Err("did not answer as an oslo that can sync".to_string());
    }

    let remote_id = ack
        .get("node_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let remote_name = ack
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("remote")
        .to_string();
    let remote_pub = ack.get("pubkey").and_then(Value::as_str).unwrap_or("");
    let remote_nonce = ack.get("nonce").and_then(Value::as_str).unwrap_or("");
    let remote_sig = ack.get("sig").and_then(Value::as_str).unwrap_or("");
    let remote_role = ack
        .get("role")
        .and_then(Value::as_str)
        .and_then(PeerRole::parse)
        .unwrap_or(PeerRole::Peer);
    let remote_fp = ack.get("key_fp").and_then(Value::as_str).unwrap_or("");

    verify_auth_challenge(
        remote_pub,
        &nonce_a,
        remote_nonce,
        &lock.self_id.node_id,
        &remote_id,
        remote_sig,
    )?;

    if lock.self_id.role == PeerRole::Peer
        && remote_role == PeerRole::Peer
        && (remote_fp.is_empty() || local_fp != remote_fp)
    {
        return Err(format!(
            "profile {profile:?} key fingerprint mismatch (not the same profile): local {local_fp} vs {remote_name} {remote_fp:?}"
        ));
    }

    if let Some(exp) = expected {
        if let Some(exp_id) = &exp.node_id
            && exp_id != &remote_id
        {
            return Err(format!(
                "pubkey mismatch for {} (expected node {exp_id}, got {remote_id}) — run `oslo sync untrust {} && oslo sync trust {}` to re-pin",
                exp.name, exp.name, exp.host
            ));
        }
        if let Some(exp_pub) = &exp.pubkey
            && exp_pub != remote_pub
        {
            return Err(format!(
                "pubkey mismatch for {} — run `oslo sync untrust {} && oslo sync trust {}` to re-pin",
                exp.name, exp.name, exp.host
            ));
        }
    }

    let profile_ok = allow_profile_match
        && lock.self_id.role == PeerRole::Peer
        && remote_role == PeerRole::Peer
        && !local_fp.is_empty()
        && local_fp == remote_fp;

    match lock.peers.get(&remote_id) {
        Some(pinned) if pinned.state == PeerState::Revoked => {
            return Err(format!(
                "remote peer {} ({remote_id}) is revoked",
                pinned.name
            ));
        }
        Some(pinned) if pinned.state == PeerState::Trusted => {
            if pinned.pubkey != remote_pub {
                return Err(format!(
                    "pubkey mismatch for {} — run `oslo sync untrust {} && oslo sync trust {}` to re-pin",
                    pinned.name, pinned.name, pinned.host
                ));
            }
        }
        _ if !profile_ok => {
            return Err(format!(
                "remote peer {remote_name} ({remote_id}) is not trusted — run `oslo sync trust` first"
            ));
        }
        _ => {}
    }

    let sig_a = lock
        .key()
        .sign_auth_challenge(remote_nonce, &nonce_a, &remote_id);
    write_frame(writer, &json!({ "t": "auth_finish", "sig": sig_a }))?;

    let roster_json: Vec<Value> = lock.roster.iter().map(|e| e.to_json()).collect();
    write_frame(
        writer,
        &json!({ "t": "roster_sync", "dry_run": dry_run, "entries": roster_json }),
    )?;
    let r_ack = read_frame(reader)?;
    if r_ack.get("t").and_then(Value::as_str) == Some("error") {
        return Err(r_ack
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("roster_sync error")
            .to_string());
    }
    if !dry_run {
        let incoming = decode_roster_list(r_ack.get("entries"));
        lock.merge_roster(&incoming, auto_trust);
        if let Some(lp) = lock.peers.get_mut(&remote_id) {
            lp.last_sync = unix_now();
        }
        let _ = lock.save();
    }

    let remote_scopes = ack
        .get("scopes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    Ok(InitiatorAuth {
        remote_name,
        remote_role,
        remote_scopes,
    })
}

/// Mutual `tw-sync/2` handshake (and optional `--pair` mode) for the responder side.
/// Returns `Ok(None)` when a `--pair` request completed cleanly, or `Ok(Some(auth))` for sync.
#[allow(clippy::too_many_arguments)]
pub fn responder_handshake<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    lock: &mut SyncLock,
    profile: &str,
    local_fp: &str,
    allowed_scopes: &[String],
    auto_trust: bool,
    allow_pair: bool,
    strict_trust: bool,
) -> Result<Option<ResponderAuth>, String> {
    lock.ensure_self_attestation();
    let hello = read_frame(reader)?;
    if hello.get("t").and_then(Value::as_str) != Some("hello")
        || hello.get("proto").and_then(Value::as_str) != Some(PROTO_VERSION)
        || hello.get("tool").and_then(Value::as_str) != Some("oslo")
    {
        let _ = write_frame(
            writer,
            &json!({ "t": "error", "msg": "expected tw-sync/2 hello for oslo" }),
        );
        return Err("invalid hello".to_string());
    }

    let mode = hello.get("mode").and_then(Value::as_str).unwrap_or("sync");
    let caller_id = hello
        .get("node_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let caller_name = hello
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("remote")
        .to_string();
    let caller_pub = hello.get("pubkey").and_then(Value::as_str).unwrap_or("");
    let caller_nonce = hello.get("nonce").and_then(Value::as_str).unwrap_or("");
    let caller_role = hello
        .get("role")
        .and_then(Value::as_str)
        .and_then(PeerRole::parse)
        .unwrap_or(PeerRole::Peer);

    let pub_bytes = decode_pubkey(caller_pub).map_err(|e| {
        let _ = write_frame(writer, &json!({ "t": "error", "msg": e }));
        e
    })?;
    if node_id_from_pub(&pub_bytes) != caller_id {
        let msg = "invalid caller node_id or pubkey";
        let _ = write_frame(writer, &json!({ "t": "error", "msg": msg }));
        return Err(msg.to_string());
    }

    if mode == "pair" {
        if !allow_pair {
            let msg = "pairing not enabled on responder";
            let _ = write_frame(writer, &json!({ "t": "error", "msg": msg }));
            return Err(msg.to_string());
        }
        if hello.get("want_remote_role").and_then(Value::as_str) == Some("relay") {
            lock.self_id.role = PeerRole::Relay;
            lock.ensure_self_attestation();
        }
        let nonce_b = random_nonce()?;
        let sig_b = lock
            .key()
            .sign_auth_challenge(caller_nonce, &nonce_b, &caller_id);
        write_frame(
            writer,
            &json!({
                "t": "hello_ack",
                "proto": PROTO_VERSION,
                "tool": "oslo",
                "schema": SCHEMA_VERSION,
                "node_id": lock.self_id.node_id,
                "name": lock.self_id.name,
                "pubkey": lock.self_id.pubkey,
                "role": lock.self_id.role.as_str(),
                "nonce": nonce_b,
                "sig": sig_b,
            }),
        )?;
        let fin = read_frame(reader)?;
        if fin.get("t").and_then(Value::as_str) != Some("auth_finish") {
            let _ = write_frame(
                writer,
                &json!({ "t": "error", "msg": "expected auth_finish" }),
            );
            return Err("expected auth_finish".to_string());
        }
        let sig_a = fin.get("sig").and_then(Value::as_str).unwrap_or("");
        verify_auth_challenge(
            caller_pub,
            &nonce_b,
            caller_nonce,
            &lock.self_id.node_id,
            &caller_id,
            sig_a,
        )
        .map_err(|e| {
            let _ = write_frame(writer, &json!({ "t": "error", "msg": e }));
            e
        })?;
        lock.pin_trusted_peer(
            &caller_id,
            &caller_name,
            "",
            0,
            "",
            "",
            "",
            caller_pub,
            caller_role,
        )
        .map_err(|e| {
            let _ = write_frame(writer, &json!({ "t": "error", "msg": e }));
            e
        })?;
        let incoming = decode_roster_list(fin.get("roster"));
        lock.merge_roster(&incoming, auto_trust);
        lock.save()?;
        let roster_json: Vec<Value> = lock.roster.iter().map(|e| e.to_json()).collect();
        write_frame(writer, &json!({ "t": "pair_done", "roster": roster_json }))?;
        return Ok(None);
    }

    let remote_fp = hello.get("key_fp").and_then(Value::as_str).unwrap_or("");
    if lock.self_id.role == PeerRole::Peer
        && caller_role == PeerRole::Peer
        && (local_fp.is_empty() || remote_fp.is_empty() || local_fp != remote_fp)
    {
        let msg = format!(
            "profile {profile:?} key fingerprint mismatch (not the same profile): local {local_fp:?} vs remote {remote_fp:?}"
        );
        let _ = write_frame(writer, &json!({ "t": "error", "msg": msg }));
        return Err(msg);
    }

    let caller_profile_match = hello
        .get("profile_match")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && !strict_trust
        && lock.self_id.role == PeerRole::Peer
        && caller_role == PeerRole::Peer
        && !local_fp.is_empty()
        && local_fp == remote_fp;

    match lock.peers.get(&caller_id) {
        Some(pinned) if pinned.state == PeerState::Revoked => {
            let msg = format!("peer {} ({caller_id}) is revoked", pinned.name);
            let _ = write_frame(writer, &json!({ "t": "error", "msg": msg }));
            return Err(msg);
        }
        Some(pinned) if pinned.state == PeerState::Trusted => {
            if pinned.pubkey != caller_pub {
                let msg = format!("pubkey mismatch for peer {} ({caller_id})", pinned.name);
                let _ = write_frame(writer, &json!({ "t": "error", "msg": msg }));
                return Err(msg);
            }
        }
        Some(pinned) if !caller_profile_match => {
            let msg = format!(
                "peer {} ({caller_id}) is {} — approve with `oslo sync trust {}`",
                pinned.name,
                pinned.state.as_str(),
                pinned.name
            );
            let _ = write_frame(writer, &json!({ "t": "error", "msg": msg }));
            return Err(msg);
        }
        None if !caller_profile_match => {
            let msg = format!(
                "peer {caller_name} ({caller_id}) is not trusted — run `oslo sync trust` first"
            );
            let _ = write_frame(writer, &json!({ "t": "error", "msg": msg }));
            return Err(msg);
        }
        _ => {}
    }

    let nonce_b = random_nonce()?;
    let sig_b = lock
        .key()
        .sign_auth_challenge(caller_nonce, &nonce_b, &caller_id);
    write_frame(
        writer,
        &json!({
            "t": "hello_ack",
            "proto": PROTO_VERSION,
            "tool": "oslo",
            "schema": SCHEMA_VERSION,
            "node_id": lock.self_id.node_id,
            "name": lock.self_id.name,
            "pubkey": lock.self_id.pubkey,
            "role": lock.self_id.role.as_str(),
            "nonce": nonce_b,
            "sig": sig_b,
            "profile": profile,
            "key_fp": local_fp,
            "scopes": allowed_scopes,
        }),
    )?;

    let fin = read_frame(reader)?;
    if fin.get("t").and_then(Value::as_str) != Some("auth_finish") {
        let _ = write_frame(
            writer,
            &json!({ "t": "error", "msg": "expected auth_finish" }),
        );
        return Err("expected auth_finish".to_string());
    }
    let sig_a = fin.get("sig").and_then(Value::as_str).unwrap_or("");
    verify_auth_challenge(
        caller_pub,
        &nonce_b,
        caller_nonce,
        &lock.self_id.node_id,
        &caller_id,
        sig_a,
    )
    .map_err(|e| {
        let _ = write_frame(writer, &json!({ "t": "error", "msg": e }));
        e
    })?;

    Ok(Some(ResponderAuth {
        caller_id,
        remote_role: caller_role,
    }))
}
