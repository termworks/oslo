//! Roster CRDT reconciliation onto `SyncLock::peers`.

use super::lock::{LockedPeer, PeerState, SyncLock, unix_now};
use super::roster::RosterEntry;
use std::collections::{BTreeMap, BTreeSet};

impl SyncLock {
    pub(crate) fn reconcile_from_roster(&mut self, auto_trust: bool) {
        let mut direct_trusted: BTreeSet<String> = BTreeSet::new();
        direct_trusted.insert(self.self_id.node_id.clone());
        for (id, p) in &self.peers {
            if p.state == PeerState::Trusted {
                direct_trusted.insert(id.clone());
            }
        }

        struct Agg {
            latest: Option<RosterEntry>,
            vouchers: BTreeSet<String>,
            revokers: BTreeSet<String>,
        }
        let mut by_sub: BTreeMap<String, Agg> = BTreeMap::new();
        for e in &self.roster {
            if e.subject_id == self.self_id.node_id {
                continue;
            }
            let agg = by_sub.entry(e.subject_id.clone()).or_insert_with(|| Agg {
                latest: None,
                vouchers: BTreeSet::new(),
                revokers: BTreeSet::new(),
            });
            if direct_trusted.contains(&e.issuer_id) {
                if e.action == "trust" {
                    agg.vouchers.insert(e.issuer_id.clone());
                } else if e.action == "revoke" {
                    agg.revokers.insert(e.issuer_id.clone());
                }
                if agg.latest.as_ref().is_none_or(|cur| e.seq >= cur.seq) {
                    agg.latest = Some(e.clone());
                }
            } else if e.issuer_id == e.subject_id
                && agg
                    .latest
                    .as_ref()
                    .is_none_or(|cur| cur.subject_host.is_empty() && !e.subject_host.is_empty())
            {
                agg.latest = Some(e.clone());
            }
        }

        let mut to_remove = Vec::new();
        let mut to_attest: Vec<LockedPeer> = Vec::new();
        let now = unix_now();
        for (id, p) in &mut self.peers {
            if let Some(agg) = by_sub.get(id) {
                p.vouched_by = agg.vouchers.iter().cloned().collect();
                p.revoked_by = agg.revokers.iter().cloned().collect();
            } else {
                p.vouched_by.clear();
                p.revoked_by.clear();
            }
            if p.state == PeerState::Pending {
                if p.vouched_by.is_empty() {
                    to_remove.push(id.clone());
                    continue;
                }
                if let Some(lat) = by_sub.get(id).and_then(|a| a.latest.as_ref())
                    && lat.subject_pub == p.pubkey
                {
                    if p.host.is_empty() && !lat.subject_host.is_empty() {
                        p.host = lat.subject_host.clone();
                    }
                    if p.port == 0 && lat.subject_port > 0 {
                        p.port = lat.subject_port;
                    }
                    if p.user.is_empty() && !lat.subject_user.is_empty() {
                        p.user = lat.subject_user.clone();
                    }
                }
                if auto_trust && p.revoked_by.is_empty() {
                    p.state = PeerState::Trusted;
                    p.trusted_at = now;
                    to_attest.push(p.clone());
                }
            }
        }
        for id in to_remove {
            self.peers.remove(&id);
        }

        for (sub_id, agg) in &by_sub {
            if self.peers.contains_key(sub_id)
                || agg.vouchers.is_empty()
                || !agg.revokers.is_empty()
            {
                continue;
            }
            let Some(lat) = agg.latest.as_ref() else {
                continue;
            };
            let state = if auto_trust {
                PeerState::Trusted
            } else {
                PeerState::Pending
            };
            let np = LockedPeer {
                node_id: sub_id.clone(),
                name: lat.subject_name.clone(),
                host: lat.subject_host.clone(),
                port: lat.subject_port,
                user: lat.subject_user.clone(),
                key: String::new(),
                bin: String::new(),
                pubkey: lat.subject_pub.clone(),
                role: lat.subject_role,
                state,
                trusted_at: if auto_trust { now } else { 0 },
                last_sync: 0,
                vouched_by: agg.vouchers.iter().cloned().collect(),
                revoked_by: Vec::new(),
            };
            if auto_trust {
                to_attest.push(np.clone());
            }
            self.peers.insert(sub_id.clone(), np);
        }

        for p in to_attest {
            self.sign_and_upsert_trust(&p);
        }
    }
}
