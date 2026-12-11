//! `tw-sync/2` full-mesh RBSR initiator and responder for `oslo`.

use super::handshake::{initiator_handshake, responder_handshake};
use super::lock::SyncLock;
use super::roster::decode_roster_list;
use super::store::{NodeStore, apply_scope, load_scope, scope_needs_relay_seal};
use super::wire::{
    decode_range, decode_record, decode_stamp_item, encode_range, encode_record, encode_stamp_item,
    read_frame, write_frame,
};
use oslo_base::mesh::rbsr::{self, RangeReply, StampItem};
use oslo_base::mesh::{PeerRole, PeerSpec, relay};
use oslo_base::track::stamp::Stamp;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Both,
    Pull,
    Push,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeOutcome {
    pub scope: String,
    pub pulled_added: usize,
    pub pulled_updated: usize,
    pub pulled_deleted: usize,
    pub pushed_added: usize,
    pub pushed_updated: usize,
    pub pushed_deleted: usize,
    pub unchanged: usize,
}

impl ScopeOutcome {
    pub fn pulled_total(&self) -> usize {
        self.pulled_added + self.pulled_updated + self.pulled_deleted
    }

    pub fn pushed_total(&self) -> usize {
        self.pushed_added + self.pushed_updated + self.pushed_deleted
    }
}

#[derive(Debug, Clone, Default)]
pub struct SessionOutcome {
    pub remote_peer: String,
    pub remote_role: PeerRole,
    pub scopes: Vec<ScopeOutcome>,
}

impl SessionOutcome {
    pub fn pulled_total(&self) -> usize {
        self.scopes.iter().map(ScopeOutcome::pulled_total).sum()
    }

    pub fn pushed_total(&self) -> usize {
        self.scopes.iter().map(ScopeOutcome::pushed_total).sum()
    }
}

fn sorted_items(map: &BTreeMap<String, (Stamp, Vec<u8>)>) -> Vec<StampItem> {
    map.iter()
        .map(|(id, (stamp, _))| StampItem {
            id: id.clone(),
            stamp: *stamp,
        })
        .collect()
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Initiator side of a `tw-sync/2` session over a bidirectional reader/writer stream.
#[allow(clippy::too_many_arguments)]
pub fn run_initiator<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    node: &NodeStore,
    lock: &mut SyncLock,
    expected: Option<&PeerSpec>,
    wanted_scopes: &[String],
    direction: Direction,
    dry_run: bool,
    auto_trust: bool,
    allow_profile_match: bool,
) -> Result<SessionOutcome, String> {
    let local_fp = node.key_fingerprint();
    if node.role == PeerRole::Peer && local_fp.is_empty() {
        return Err(format!(
            "profile {:?} has no key here — run `oslo profile key init {}` first",
            node.profile, node.profile
        ));
    }

    let auth = initiator_handshake(
        reader,
        writer,
        lock,
        expected,
        &node.profile,
        &local_fp,
        wanted_scopes,
        auto_trust,
        dry_run,
        allow_profile_match,
    )?;

    let use_relay_crypto = node.role == PeerRole::Peer && auth.remote_role == PeerRole::Relay;
    let mut outcome = SessionOutcome {
        remote_peer: auth.remote_name,
        remote_role: auth.remote_role,
        scopes: Vec::new(),
    };

    for scope in wanted_scopes {
        if !auth.remote_scopes.iter().any(|s| s == scope) {
            continue;
        }
        let local_map = load_scope(node, scope, !dry_run)?;
        let local_items = sorted_items(&local_map);

        let mut pending = vec![rbsr::range_fp(&local_items, "", "")];
        let mut push_ids: Vec<String> = Vec::new();
        let mut want_ids: Vec<String> = Vec::new();

        while !pending.is_empty() {
            let encoded: Vec<Value> = pending.iter().map(encode_range).collect();
            write_frame(
                writer,
                &json!({ "t": "rbsr", "scope": scope, "ranges": encoded }),
            )?;
            let resp = read_frame(reader)?;
            if resp.get("t").and_then(Value::as_str) == Some("error") {
                return Err(resp
                    .get("msg")
                    .and_then(Value::as_str)
                    .unwrap_or("rbsr error")
                    .to_string());
            }
            let replies = resp
                .get("replies")
                .and_then(Value::as_array)
                .ok_or("missing rbsr replies")?;
            let mut next = Vec::new();
            for rep in replies {
                match rep.get("kind").and_then(Value::as_str) {
                    Some("match") => {}
                    Some("split") => {
                        if let Some(subs) = rep.get("ranges").and_then(Value::as_array) {
                            for sub in subs {
                                let r = decode_range(sub)?;
                                next.push(rbsr::range_fp(&local_items, &r.lo, &r.hi));
                            }
                        }
                    }
                    Some("items") => {
                        let lo = rep.get("lo").and_then(Value::as_str).unwrap_or("");
                        let hi = rep.get("hi").and_then(Value::as_str).unwrap_or("");
                        let mut remote_items = Vec::new();
                        if let Some(arr) = rep.get("items").and_then(Value::as_array) {
                            for raw_it in arr {
                                remote_items.push(decode_stamp_item(raw_it)?);
                            }
                        }
                        let (p, w) = rbsr::settle_leaf(&local_items, lo, hi, &remote_items);
                        push_ids.extend(p);
                        want_ids.extend(w);
                    }
                    _ => return Err("unexpected rbsr reply kind".to_string()),
                }
            }
            pending = next;
        }

        push_ids.sort();
        push_ids.dedup();
        want_ids.sort();
        want_ids.dedup();

        if direction == Direction::Pull {
            push_ids.clear();
        }
        if direction == Direction::Push {
            want_ids.clear();
        }

        let mut scope_out = ScopeOutcome {
            scope: scope.clone(),
            unchanged: local_items.len().saturating_sub(push_ids.len()),
            ..ScopeOutcome::default()
        };

        if dry_run {
            scope_out.pushed_updated = push_ids.len();
            scope_out.pulled_updated = want_ids.len();
            outcome.scopes.push(scope_out);
            continue;
        }

        if push_ids.is_empty() && want_ids.is_empty() {
            outcome.scopes.push(scope_out);
            continue;
        }

        let mut push_records = Vec::with_capacity(push_ids.len());
        for id in &push_ids {
            let Some((stamp, raw)) = local_map.get(id) else {
                continue;
            };
            let wire_payload = if use_relay_crypto && scope_needs_relay_seal(scope) {
                let key = node
                    .profile_key
                    .as_ref()
                    .ok_or("missing profile key for relay sealing")?;
                relay::seal_for_relay(key, scope, id, raw)?
            } else {
                raw.clone()
            };
            push_records.push(encode_record(id, stamp, &wire_payload));
        }

        write_frame(
            writer,
            &json!({
                "t": "sync_req",
                "scope": scope,
                "dry_run": false,
                "want": want_ids,
                "push": push_records,
            }),
        )?;

        let res = read_frame(reader)?;
        if res.get("t").and_then(Value::as_str) == Some("error") {
            return Err(res
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("sync_req error")
                .to_string());
        }
        scope_out.pushed_added = res
            .get("applied")
            .and_then(|a| a.get("added"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        scope_out.pushed_updated = res
            .get("applied")
            .and_then(|a| a.get("updated"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        scope_out.pushed_deleted = res
            .get("applied")
            .and_then(|a| a.get("deleted"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;

        let mut incoming_records = Vec::new();
        if let Some(arr) = res.get("records").and_then(Value::as_array) {
            for rec in arr {
                let (id, stamp, mut payload) = decode_record(rec)?;
                if use_relay_crypto && scope_needs_relay_seal(scope) {
                    let key = node
                        .profile_key
                        .as_ref()
                        .ok_or("missing profile key for relay unsealing")?;
                    payload = relay::unseal_from_relay(key, scope, &id, &payload)?;
                }
                incoming_records.push((id, stamp, payload));
            }
        }
        let (pa, pu, pd) = apply_scope(node, scope, &incoming_records, false)?;
        scope_out.pulled_added = pa;
        scope_out.pulled_updated = pu;
        scope_out.pulled_deleted = pd;
        outcome.scopes.push(scope_out);
    }

    write_frame(writer, &json!({ "t": "done" }))?;
    let _ = read_frame(reader);
    Ok(outcome)
}

/// Responder side (`oslo sync --stdio [--pair] [--relay]`) speaking `tw-sync/2`.
#[allow(clippy::too_many_arguments)]
pub fn run_responder<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    node: &NodeStore,
    lock: &mut SyncLock,
    allowed_scopes: &[String],
    auto_trust: bool,
    allow_pair: bool,
    strict_trust: bool,
) -> Result<(), String> {
    let local_fp = node.key_fingerprint();
    let Some(auth) = responder_handshake(
        reader,
        writer,
        lock,
        &node.profile,
        &local_fp,
        allowed_scopes,
        auto_trust,
        allow_pair,
        strict_trust,
    )?
    else {
        return Ok(());
    };
    let _ = auth.remote_role;

    type CachedScope = (String, BTreeMap<String, (Stamp, Vec<u8>)>, Vec<StampItem>);
    let mut cached_scope: Option<CachedScope> = None;

    loop {
        let msg = read_frame(reader)?;
        match msg.get("t").and_then(Value::as_str) {
            Some("done") => {
                write_frame(writer, &json!({ "t": "done" }))?;
                return Ok(());
            }
            Some("roster_sync") => {
                let dry_run = msg.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
                if !dry_run {
                    let incoming = decode_roster_list(msg.get("entries"));
                    lock.merge_roster(&incoming, auto_trust);
                    if let Some(lp) = lock.peers.get_mut(&auth.caller_id) {
                        lp.last_sync = unix_now();
                    }
                    let _ = lock.save();
                }
                let roster_json: Vec<Value> = lock.roster.iter().map(|e| e.to_json()).collect();
                write_frame(
                    writer,
                    &json!({ "t": "roster_sync", "entries": roster_json }),
                )?;
            }
            Some("rbsr") => {
                let scope = msg
                    .get("scope")
                    .and_then(Value::as_str)
                    .ok_or("missing scope")?;
                if !allowed_scopes.iter().any(|s| s == scope) {
                    write_frame(
                        writer,
                        &json!({ "t": "error", "msg": format!("scope {scope:?} not allowed") }),
                    )?;
                    return Err(format!("scope {scope:?} not allowed"));
                }
                let reload = cached_scope.as_ref().is_none_or(|(s, _, _)| s != scope);
                if reload {
                    let map = load_scope(node, scope, false)?;
                    let items = sorted_items(&map);
                    cached_scope = Some((scope.to_string(), map, items));
                }
                let items = &cached_scope.as_ref().unwrap().2;
                let ranges = msg
                    .get("ranges")
                    .and_then(Value::as_array)
                    .ok_or("missing ranges")?;
                let mut replies = Vec::with_capacity(ranges.len());
                for r in ranges {
                    let rf = decode_range(r)?;
                    match rbsr::answer_range(items, &rf) {
                        RangeReply::Match => replies.push(json!({ "kind": "match" })),
                        RangeReply::Split(subs) => replies.push(json!({
                            "kind": "split",
                            "ranges": subs.iter().map(encode_range).collect::<Vec<_>>(),
                        })),
                        RangeReply::Items { lo, hi, items } => replies.push(json!({
                            "kind": "items",
                            "lo": lo,
                            "hi": hi,
                            "items": items.iter().map(encode_stamp_item).collect::<Vec<_>>(),
                        })),
                    }
                }
                write_frame(
                    writer,
                    &json!({ "t": "rbsr", "scope": scope, "replies": replies }),
                )?;
            }
            Some("sync_req") => {
                let scope = msg
                    .get("scope")
                    .and_then(Value::as_str)
                    .ok_or("missing scope")?;
                let dry_run = msg.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
                let mut incoming = Vec::new();
                if let Some(arr) = msg.get("push").and_then(Value::as_array) {
                    for rec in arr {
                        incoming.push(decode_record(rec)?);
                    }
                }
                let (added, updated, deleted) = apply_scope(node, scope, &incoming, dry_run)?;
                let want: Vec<String> = msg
                    .get("want")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();

                if !dry_run && scope == "macros" {
                    let _ = load_scope(node, scope, true);
                }
                let map = match cached_scope.as_ref() {
                    Some((s, map, _)) if s == scope => map,
                    _ => {
                        let loaded = load_scope(node, scope, !dry_run)?;
                        let items = sorted_items(&loaded);
                        cached_scope = Some((scope.to_string(), loaded, items));
                        &cached_scope.as_ref().unwrap().1
                    }
                };
                let mut records = Vec::with_capacity(want.len());
                for id in &want {
                    if let Some((stamp, raw)) = map.get(id) {
                        records.push(encode_record(id, stamp, raw));
                    }
                }
                cached_scope = None;
                write_frame(
                    writer,
                    &json!({
                        "t": "sync_res",
                        "scope": scope,
                        "applied": { "added": added, "updated": updated, "deleted": deleted },
                        "records": records,
                    }),
                )?;
            }
            other => {
                let _ = write_frame(
                    writer,
                    &json!({ "t": "error", "msg": format!("unexpected message {other:?}") }),
                );
                return Err(format!("unexpected message {other:?}"));
            }
        }
    }
}

#[cfg(test)]
#[path = "engine/tests.rs"]
mod tests;
