//! Local node storage adapters for `oslo sync`: history, macros, all secret stores, marks, and blind relay.

use oslo_base::dirs::{self, MarkRecord};
use oslo_base::mesh::{PeerRole, relay};
use oslo_base::track::stamp::Stamp;
use oslo_base::track::{EventId, HistoryEvent, Track};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Concrete storage locations for one oslo node (real home or isolated test node).
#[derive(Debug, Clone)]
pub struct NodeStore {
    pub role: PeerRole,
    pub profile: String,
    pub data_dir: PathBuf,
    pub profile_key: Option<[u8; 32]>,
    pub scripts_ledger: Option<PathBuf>,
}

impl NodeStore {
    pub fn from_env(role: PeerRole, profile: String) -> Result<Self, String> {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .ok_or("no $XDG_DATA_HOME and no $HOME")?;
        let data_dir = base.join("oslo");
        let profile_key = if role == PeerRole::Relay {
            None
        } else {
            oslo::track::profile::key::read(&profile)?.map(|k| *k)
        };
        let scripts_ledger = if role == PeerRole::Relay {
            None
        } else {
            oslo::macros::scripts::ledger::path()
        };
        Ok(Self {
            role,
            profile,
            data_dir,
            profile_key,
            scripts_ledger,
        })
    }

    pub fn key_fingerprint(&self) -> String {
        self.profile_key
            .as_ref()
            .map(oslo::track::profile::key::fingerprint)
            .unwrap_or_default()
    }

    pub fn history_db(&self) -> PathBuf {
        self.data_dir
            .join("history")
            .join(&self.profile)
            .join("hist.db")
    }

    pub fn macros_db(&self) -> PathBuf {
        self.data_dir.join("macros").join("macros.db")
    }

    pub fn marks_file(&self) -> PathBuf {
        self.data_dir.join("marks")
    }
}

pub fn default_scopes() -> Vec<String> {
    let mut out = vec!["history".to_string(), "macros".to_string()];
    #[cfg(feature = "secrets")]
    out.push("secrets".to_string());
    out.push("marks".to_string());
    out
}

pub fn valid_scope(s: &str) -> bool {
    match s {
        "history" | "macros" | "marks" => true,
        #[cfg(feature = "secrets")]
        "secrets" => true,
        _ => false,
    }
}

pub fn scope_needs_relay_seal(scope: &str) -> bool {
    scope != "secrets"
}

pub fn load_scope(
    node: &NodeStore,
    scope: &str,
    persist_ledger: bool,
) -> Result<BTreeMap<String, (Stamp, Vec<u8>)>, String> {
    if node.role == PeerRole::Relay {
        return relay::snapshot(&node.data_dir, &node.profile, scope);
    }
    match scope {
        "history" => {
            let db = node.history_db();
            if !db.exists() {
                return Ok(BTreeMap::new());
            }
            let track = Track::open_existing(&db, true)?;
            let stamps = track.sync_stamps();
            let ids: Vec<String> = stamps.iter().map(|(id, _)| id.clone()).collect();
            let recs = track.read_sync_records(&ids);
            let mut out = BTreeMap::new();
            for (id, stamp, raw) in recs {
                out.insert(id, (stamp, raw));
            }
            Ok(out)
        }
        "macros" => oslo::macros::sync::sync_snapshot_opt(
            &node.macros_db(),
            node.scripts_ledger.as_deref(),
            persist_ledger,
        ),
        #[cfg(feature = "secrets")]
        "secrets" => oslo::secrets::sync::sync_snapshot_all(&node.data_dir),
        "marks" => {
            let mp = node.marks_file();
            let lp = dirs::marks_ledger_path(&mp);
            let snap = dirs::sync_marks_snapshot(&mp, &lp);
            let mut out = BTreeMap::new();
            for (name, rec) in snap {
                out.insert(name, (rec.stamp, rec.path.into_bytes()));
            }
            Ok(out)
        }
        other => Err(format!("unknown sync scope {other:?}")),
    }
}

pub fn apply_scope(
    node: &NodeStore,
    scope: &str,
    incoming: &[(String, Stamp, Vec<u8>)],
    dry_run: bool,
) -> Result<(usize, usize, usize), String> {
    if incoming.is_empty() {
        return Ok((0, 0, 0));
    }
    if node.role == PeerRole::Relay {
        return relay::apply(&node.data_dir, &node.profile, scope, incoming, dry_run);
    }
    match scope {
        "history" => {
            let db = node.history_db();
            if let Some(parent) = db.parent()
                && !dry_run
            {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            let track = if db.exists() {
                Track::open_existing(&db, false)?
            } else if dry_run {
                return Ok((incoming.len(), 0, 0));
            } else {
                Track::open(&db)
                    .ok_or_else(|| format!("{}: cannot create hist.db", db.display()))?
            };
            let mut events: Vec<HistoryEvent> = Vec::with_capacity(incoming.len());
            for (hex_id, _stamp, raw) in incoming {
                let id: EventId = hex_id
                    .parse()
                    .map_err(|e| format!("invalid event id {hex_id:?}: {e}"))?;
                let event = oslo::track::sync::decode_history_event(id, raw)
                    .ok_or_else(|| format!("corrupt history event {hex_id}"))?;
                events.push(event);
            }
            let rep = track.import_events(&events, dry_run)?;
            Ok((rep.added, rep.updated, rep.deleted))
        }
        "macros" => {
            let db = node.macros_db();
            if let Some(parent) = db.parent()
                && !dry_run
            {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            let pairs: Vec<(String, Vec<u8>)> = incoming
                .iter()
                .map(|(id, _, raw)| (id.clone(), raw.clone()))
                .collect();
            oslo::macros::sync::apply_records(&db, node.scripts_ledger.as_deref(), &pairs, dry_run)
        }
        #[cfg(feature = "secrets")]
        "secrets" => {
            let pairs: Vec<(String, Vec<u8>)> = incoming
                .iter()
                .map(|(id, _, raw)| (id.clone(), raw.clone()))
                .collect();
            oslo::secrets::sync::apply_records_all(&node.data_dir, &pairs, dry_run)
        }
        "marks" => {
            let mp = node.marks_file();
            let lp = dirs::marks_ledger_path(&mp);
            let mut recs = Vec::with_capacity(incoming.len());
            for (name, stamp, raw) in incoming {
                let path = String::from_utf8(raw.clone())
                    .map_err(|_| format!("mark {name:?} path is not utf-8"))?;
                recs.push(MarkRecord {
                    name: name.clone(),
                    path,
                    stamp: *stamp,
                });
            }
            dirs::apply_marks_sync(&mp, &lp, &recs, dry_run)
        }
        other => Err(format!("unknown sync scope {other:?}")),
    }
}
