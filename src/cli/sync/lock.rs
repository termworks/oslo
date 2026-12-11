//! Machine-local `sync.lock` trust store and synced signed roster reconciliation.

use super::roster::{
    NodeKey, RosterEntry, decode_pubkey, load_or_create_node_key, node_id_from_pub,
};
use oslo_base::mesh::{PeerRole, PeerSpec};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LOCK_VERSION: u64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerState {
    Trusted,
    Pending,
    Revoked,
}

impl PeerState {
    pub fn as_str(self) -> &'static str {
        match self {
            PeerState::Trusted => "trusted",
            PeerState::Pending => "pending",
            PeerState::Revoked => "revoked",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "trusted" => PeerState::Trusted,
            "pending" => PeerState::Pending,
            _ => PeerState::Revoked,
        }
    }

    fn rank(self) -> u8 {
        match self {
            PeerState::Trusted => 0,
            PeerState::Pending => 1,
            PeerState::Revoked => 2,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SelfIdentity {
    pub node_id: String,
    pub name: String,
    pub pubkey: String,
    pub role: PeerRole,
}

#[derive(Debug, Clone)]
pub struct LockedPeer {
    pub node_id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub key: String,
    pub bin: String,
    pub pubkey: String,
    pub role: PeerRole,
    pub state: PeerState,
    pub trusted_at: i64,
    pub last_sync: i64,
    pub vouched_by: Vec<String>,
    pub revoked_by: Vec<String>,
}

impl LockedPeer {
    pub fn to_peer_spec(&self) -> PeerSpec {
        PeerSpec {
            node_id: Some(self.node_id.clone()),
            name: self.name.clone(),
            host: self.host.clone(),
            user: (!self.user.is_empty()).then(|| self.user.clone()),
            port: (self.port > 0).then_some(self.port),
            key: (!self.key.is_empty()).then(|| self.key.clone()),
            role: self.role,
            bin: (!self.bin.is_empty()).then(|| self.bin.clone()),
            pubkey: Some(self.pubkey.clone()),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "node_id": self.node_id,
            "name": self.name,
            "host": self.host,
            "port": self.port,
            "user": self.user,
            "key": self.key,
            "bin": self.bin,
            "pubkey": self.pubkey,
            "role": self.role.as_str(),
            "state": self.state.as_str(),
            "trusted_at": self.trusted_at,
            "last_sync": self.last_sync,
            "vouched_by": self.vouched_by,
            "revoked_by": self.revoked_by,
        })
    }

    fn from_json(v: &Value) -> Option<Self> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let strs = |k: &str| -> Vec<String> {
            v.get(k)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };
        let node_id = s("node_id");
        if node_id.is_empty() {
            return None;
        }
        Some(Self {
            node_id,
            name: s("name"),
            host: s("host"),
            port: v.get("port").and_then(Value::as_u64).unwrap_or(0) as u16,
            user: s("user"),
            key: s("key"),
            bin: s("bin"),
            pubkey: s("pubkey"),
            role: v
                .get("role")
                .and_then(Value::as_str)
                .and_then(PeerRole::parse)
                .unwrap_or(PeerRole::Peer),
            state: PeerState::parse(v.get("state").and_then(Value::as_str).unwrap_or("revoked")),
            trusted_at: v.get("trusted_at").and_then(Value::as_i64).unwrap_or(0),
            last_sync: v.get("last_sync").and_then(Value::as_i64).unwrap_or(0),
            vouched_by: strs("vouched_by"),
            revoked_by: strs("revoked_by"),
        })
    }
}

pub struct SyncLock {
    pub self_id: SelfIdentity,
    pub peers: BTreeMap<String, LockedPeer>,
    pub roster: Vec<RosterEntry>,
    state_dir: PathBuf,
    key: NodeKey,
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn default_state_dir() -> PathBuf {
    if let Ok(d) = std::env::var("OSLO_STATE_DIR")
        && !d.trim().is_empty()
    {
        return PathBuf::from(d);
    }
    if let Ok(xdg) = std::env::var("XDG_STATE_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("oslo");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join(".local")
        .join("state")
        .join("oslo")
}

pub fn local_hostname() -> String {
    if let Ok(env) = std::env::var("OSLO_NODE_NAME")
        && !env.trim().is_empty()
    {
        return env.trim().to_lowercase();
    }
    let h = oslo_base::track::session::host();
    if h.trim().is_empty() {
        "local".to_string()
    } else {
        h.trim().to_lowercase()
    }
}

impl SyncLock {
    pub fn load(state_dir: Option<&Path>) -> Result<Self, String> {
        let dir = state_dir
            .map(PathBuf::from)
            .unwrap_or_else(default_state_dir);
        let key = load_or_create_node_key(&dir)?;
        let host_name = local_hostname();
        let lock_path = dir.join("sync.lock");

        let mut role = PeerRole::Peer;
        let mut peers = BTreeMap::new();
        let mut roster = Vec::new();

        if lock_path.exists() {
            let raw = fs::read_to_string(&lock_path)
                .map_err(|e| format!("read {}: {e}", lock_path.display()))?;
            let val: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("parse {}: {e}", lock_path.display()))?;
            if let Some(r) = val
                .get("self")
                .and_then(|s| s.get("role"))
                .and_then(Value::as_str)
                .and_then(PeerRole::parse)
            {
                role = r;
            }
            if let Some(obj) = val.get("peers").and_then(Value::as_object) {
                for (id, pv) in obj {
                    if let Some(p) = LockedPeer::from_json(pv) {
                        peers.insert(id.clone(), p);
                    }
                }
            }
            if let Some(arr) = val.get("roster").and_then(Value::as_array) {
                for ev in arr {
                    if let Some(e) = RosterEntry::from_json(ev) {
                        roster.push(e);
                    }
                }
            }
        }

        Ok(Self {
            self_id: SelfIdentity {
                node_id: key.node_id.clone(),
                name: host_name,
                pubkey: key.pub_b64.clone(),
                role,
            },
            peers,
            roster,
            state_dir: dir,
            key,
        })
    }

    pub fn key(&self) -> &NodeKey {
        &self.key
    }

    pub fn lock_path(&self) -> PathBuf {
        self.state_dir.join("sync.lock")
    }

    pub fn save(&self) -> Result<(), String> {
        fs::create_dir_all(&self.state_dir).map_err(|e| format!("create state dir: {e}"))?;
        let mut peers_obj = Map::new();
        for (id, p) in &self.peers {
            peers_obj.insert(id.clone(), p.to_json());
        }
        let doc = json!({
            "version": LOCK_VERSION,
            "self": {
                "node_id": self.self_id.node_id,
                "name": self.self_id.name,
                "pubkey": self.self_id.pubkey,
                "role": self.self_id.role.as_str(),
            },
            "peers": Value::Object(peers_obj),
            "roster": self.roster.iter().map(RosterEntry::to_json).collect::<Vec<_>>(),
        });
        let body = format!(
            "{}\n",
            serde_json::to_string_pretty(&doc).map_err(|e| format!("encode lock: {e}"))?
        );
        let path = self.lock_path();
        let tmp = self
            .state_dir
            .join(format!("sync.lock.tmp.{}", std::process::id()));
        fs::write(&tmp, body).map_err(|e| format!("write sync.lock: {e}"))?;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        fs::rename(&tmp, &path).map_err(|e| format!("commit sync.lock: {e}"))
    }

    fn next_seq(&self, issuer_id: &str, subject_id: &str) -> i64 {
        let now = unix_now();
        let max_seq = self
            .roster
            .iter()
            .filter(|e| e.issuer_id == issuer_id && e.subject_id == subject_id)
            .map(|e| e.seq)
            .max()
            .unwrap_or(0);
        now.max(max_seq + 1)
    }

    fn upsert_roster(&mut self, entry: RosterEntry) -> bool {
        if let Some(existing) = self
            .roster
            .iter_mut()
            .find(|e| e.issuer_id == entry.issuer_id && e.subject_id == entry.subject_id)
        {
            if entry.seq > existing.seq {
                *existing = entry;
                return true;
            }
            return false;
        }
        self.roster.push(entry);
        true
    }

    pub fn ensure_self_attestation(&mut self) {
        let current = self.roster.iter().any(|e| {
            e.issuer_id == self.self_id.node_id
                && e.subject_id == self.self_id.node_id
                && e.subject_name == self.self_id.name
                && e.subject_role == self.self_id.role
                && e.action == "trust"
        });
        if current {
            return;
        }
        let seq = self.next_seq(&self.self_id.node_id, &self.self_id.node_id);
        let entry = self.key.sign_roster_entry(
            &self.self_id.node_id,
            &self.self_id.name,
            "",
            0,
            "",
            &self.self_id.pubkey,
            self.self_id.role,
            "trust",
            seq,
        );
        self.upsert_roster(entry);
    }

    pub fn find_peer(&self, query: &str) -> Option<&LockedPeer> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        if let Some(p) = self.peers.get(q) {
            return Some(p);
        }
        let low = q.to_lowercase();
        self.peers
            .values()
            .find(|p| p.name.to_lowercase() == low)
            .or_else(|| {
                self.peers
                    .values()
                    .find(|p| !p.host.is_empty() && p.host.to_lowercase() == low)
            })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn pin_trusted_peer(
        &mut self,
        node_id: &str,
        name: &str,
        host: &str,
        port: u16,
        user: &str,
        key: &str,
        bin: &str,
        pubkey: &str,
        role: PeerRole,
    ) -> Result<LockedPeer, String> {
        if node_id == self.self_id.node_id {
            return Err("cannot trust self".to_string());
        }
        let pub_bytes = decode_pubkey(pubkey)?;
        if node_id_from_pub(&pub_bytes) != node_id {
            return Err("peer node_id does not match pubkey".to_string());
        }
        let display_name = if name.is_empty() { host } else { name };
        for other in self.peers.values() {
            if other.node_id != node_id
                && other.state == PeerState::Trusted
                && !display_name.is_empty()
                && other.name.eq_ignore_ascii_case(display_name)
            {
                return Err(format!(
                    "peer {display_name:?} is already pinned to {}; run `oslo sync untrust {display_name}` first",
                    other.node_id
                ));
            }
        }
        let now = unix_now();
        let entry = self
            .peers
            .entry(node_id.to_string())
            .or_insert_with(|| LockedPeer {
                node_id: node_id.to_string(),
                name: display_name.to_string(),
                host: String::new(),
                port: 0,
                user: String::new(),
                key: String::new(),
                bin: String::new(),
                pubkey: pubkey.to_string(),
                role,
                state: PeerState::Trusted,
                trusted_at: now,
                last_sync: 0,
                vouched_by: Vec::new(),
                revoked_by: Vec::new(),
            });
        entry.name = display_name.to_string();
        if !host.is_empty() {
            entry.host = host.to_string();
        }
        if port > 0 {
            entry.port = port;
        }
        if !user.is_empty() {
            entry.user = user.to_string();
        }
        if !key.is_empty() {
            entry.key = key.to_string();
        }
        if !bin.is_empty() {
            entry.bin = bin.to_string();
        }
        entry.pubkey = pubkey.to_string();
        entry.role = role;
        entry.state = PeerState::Trusted;
        entry.trusted_at = now;
        let saved = entry.clone();

        let seq = self.next_seq(&self.self_id.node_id, node_id);
        let att = self.key.sign_roster_entry(
            node_id,
            &saved.name,
            &saved.host,
            saved.port,
            &saved.user,
            &saved.pubkey,
            saved.role,
            "trust",
            seq,
        );
        self.upsert_roster(att);
        self.reconcile_from_roster(false);
        Ok(self.peers.get(node_id).cloned().unwrap_or(saved))
    }

    pub fn promote_pending(&mut self, query: &str) -> Result<LockedPeer, String> {
        let p = self
            .find_peer(query)
            .cloned()
            .ok_or_else(|| format!("no pending peer matching {query:?}"))?;
        if p.state == PeerState::Trusted {
            return Ok(p);
        }
        if p.state != PeerState::Pending {
            return Err(format!(
                "peer {:?} is {}, not pending",
                p.name,
                p.state.as_str()
            ));
        }
        self.pin_trusted_peer(
            &p.node_id, &p.name, &p.host, p.port, &p.user, &p.key, &p.bin, &p.pubkey, p.role,
        )
    }

    pub fn promote_all_pending(&mut self) -> Result<Vec<LockedPeer>, String> {
        let pending_ids: Vec<String> = self
            .sorted_peers()
            .into_iter()
            .filter(|p| p.state == PeerState::Pending)
            .map(|p| p.node_id)
            .collect();
        let mut out = Vec::new();
        for id in pending_ids {
            out.push(self.promote_pending(&id)?);
        }
        Ok(out)
    }

    pub fn untrust_peer(&mut self, query: &str) -> Result<LockedPeer, String> {
        let p = self
            .find_peer(query)
            .cloned()
            .ok_or_else(|| format!("unknown peer {query:?}"))?;
        if let Some(slot) = self.peers.get_mut(&p.node_id) {
            slot.state = PeerState::Revoked;
        }
        let seq = self.next_seq(&self.self_id.node_id, &p.node_id);
        let att = self.key.sign_roster_entry(
            &p.node_id, &p.name, &p.host, p.port, &p.user, &p.pubkey, p.role, "revoke", seq,
        );
        self.upsert_roster(att);
        self.reconcile_from_roster(false);
        Ok(self.peers.get(&p.node_id).cloned().unwrap_or(p))
    }

    pub fn merge_roster(&mut self, incoming: &[RosterEntry], auto_trust: bool) -> (usize, usize) {
        let mut accepted = 0;
        let mut rejected = 0;
        for e in incoming {
            if e.verify().is_err() {
                rejected += 1;
                continue;
            }
            if self.upsert_roster(e.clone()) {
                accepted += 1;
            }
        }
        self.reconcile_from_roster(auto_trust);
        (accepted, rejected)
    }

    pub(crate) fn sign_and_upsert_trust(&mut self, p: &LockedPeer) {
        let seq = self.next_seq(&self.self_id.node_id, &p.node_id);
        let att = self.key.sign_roster_entry(
            &p.node_id, &p.name, &p.host, p.port, &p.user, &p.pubkey, p.role, "trust", seq,
        );
        self.upsert_roster(att);
    }

    pub fn sorted_peers(&self) -> Vec<LockedPeer> {
        let mut out: Vec<LockedPeer> = self.peers.values().cloned().collect();
        out.sort_by(|a, b| {
            a.state
                .rank()
                .cmp(&b.state.rank())
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.node_id.cmp(&b.node_id))
        });
        out
    }

    pub fn trusted_peers(&self) -> Vec<LockedPeer> {
        self.sorted_peers()
            .into_iter()
            .filter(|p| p.state == PeerState::Trusted)
            .collect()
    }
}
