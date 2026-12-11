//! Ed25519 machine-local identity, `tw-auth/2` challenge-response, and `tw-roster/1` attestations.

use oslo_base::base64;
use oslo_base::mesh::PeerRole;
use oslo_base::mesh::ed25519;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

pub const ROSTER_DOMAIN: &str = "tw-roster/1";
pub const AUTH_DOMAIN: &str = "tw-auth/2";

#[derive(Debug, Clone)]
pub struct NodeKey {
    pub seed: [u8; 32],
    pub pub_b64: String,
    pub node_id: String,
}

pub fn node_id_from_pub(pub_bytes: &[u8; 32]) -> String {
    let sum = Sha256::digest(pub_bytes);
    let mut out = String::with_capacity(16);
    for b in &sum[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn decode_pubkey(b64: &str) -> Result<[u8; 32], String> {
    let raw = base64::decode(b64.trim()).ok_or("invalid base64 public key")?;
    raw.try_into()
        .map_err(|_| "invalid ed25519 public key length".to_string())
}

pub fn load_or_create_node_key(state_dir: &Path) -> Result<NodeKey, String> {
    fs::create_dir_all(state_dir).map_err(|e| format!("create state dir: {e}"))?;
    let _ = fs::set_permissions(state_dir, fs::Permissions::from_mode(0o700));
    let key_path = state_dir.join("node.key");

    let seed: [u8; 32] = if key_path.exists() {
        let raw = fs::read_to_string(&key_path).map_err(|e| format!("read node.key: {e}"))?;
        let bytes = base64::decode(raw.trim()).ok_or("corrupt node.key")?;
        bytes
            .try_into()
            .map_err(|_| "corrupt node.key length".to_string())?
    } else {
        let mut s = [0u8; 32];
        ed25519::fill_random(&mut s)?;
        let encoded = format!("{}\n", base64::encode(&s));
        let tmp = state_dir.join(format!("node.key.tmp.{}", std::process::id()));
        fs::write(&tmp, &encoded).map_err(|e| format!("write node.key: {e}"))?;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        fs::rename(&tmp, &key_path).map_err(|e| format!("commit node.key: {e}"))?;
        s
    };

    let public = ed25519::public_from_seed(&seed);
    Ok(NodeKey {
        seed,
        pub_b64: base64::encode(&public),
        node_id: node_id_from_pub(&public),
    })
}

pub fn random_nonce() -> Result<String, String> {
    let mut b = [0u8; 32];
    ed25519::fill_random(&mut b)?;
    Ok(base64::encode(&b))
}

fn auth_preimage(peer_nonce: &str, local_nonce: &str, peer_id: &str, local_id: &str) -> Vec<u8> {
    format!("{AUTH_DOMAIN}\n{peer_nonce}\n{local_nonce}\n{peer_id}\n{local_id}").into_bytes()
}

impl NodeKey {
    pub fn sign_auth_challenge(
        &self,
        peer_nonce: &str,
        local_nonce: &str,
        peer_id: &str,
    ) -> String {
        let pre = auth_preimage(peer_nonce, local_nonce, peer_id, &self.node_id);
        base64::encode(&ed25519::sign(&self.seed, &pre))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sign_roster_entry(
        &self,
        subject_id: &str,
        subject_name: &str,
        subject_host: &str,
        subject_port: u16,
        subject_user: &str,
        subject_pub: &str,
        subject_role: PeerRole,
        action: &str,
        seq: i64,
    ) -> RosterEntry {
        let mut entry = RosterEntry {
            issuer_id: self.node_id.clone(),
            issuer_pub: self.pub_b64.clone(),
            subject_id: subject_id.to_string(),
            subject_name: subject_name.to_string(),
            subject_host: subject_host.to_string(),
            subject_port,
            subject_user: subject_user.to_string(),
            subject_pub: subject_pub.to_string(),
            subject_role,
            action: action.to_string(),
            seq,
            sig: String::new(),
        };
        let sig = ed25519::sign(&self.seed, &entry.signing_preimage());
        entry.sig = base64::encode(&sig);
        entry
    }
}

pub fn verify_auth_challenge(
    remote_pub_b64: &str,
    local_nonce: &str,
    remote_nonce: &str,
    local_id: &str,
    remote_id: &str,
    sig_b64: &str,
) -> Result<(), String> {
    let pub_bytes = decode_pubkey(remote_pub_b64)?;
    if node_id_from_pub(&pub_bytes) != remote_id {
        return Err("remote node_id does not match public key".to_string());
    }
    let sig_vec = base64::decode(sig_b64.trim()).ok_or("invalid auth signature encoding")?;
    let sig: [u8; 64] = sig_vec
        .try_into()
        .map_err(|_| "invalid auth signature length".to_string())?;
    let pre = auth_preimage(local_nonce, remote_nonce, local_id, remote_id);
    if !ed25519::verify(&pub_bytes, &pre, &sig) {
        return Err("auth challenge signature verification failed".to_string());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterEntry {
    pub issuer_id: String,
    pub issuer_pub: String,
    pub subject_id: String,
    pub subject_name: String,
    pub subject_host: String,
    pub subject_port: u16,
    pub subject_user: String,
    pub subject_pub: String,
    pub subject_role: PeerRole,
    pub action: String,
    pub seq: i64,
    pub sig: String,
}

impl RosterEntry {
    pub fn signing_preimage(&self) -> Vec<u8> {
        format!(
            "{ROSTER_DOMAIN}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            self.issuer_id,
            self.subject_id,
            self.subject_name,
            self.subject_host,
            self.subject_port,
            self.subject_user,
            self.subject_pub,
            self.subject_role.as_str(),
            self.action,
            self.seq
        )
        .into_bytes()
    }

    pub fn verify(&self) -> Result<(), String> {
        if self.action != "trust" && self.action != "revoke" {
            return Err(format!("invalid roster action {:?}", self.action));
        }
        let issuer_pub = decode_pubkey(&self.issuer_pub)?;
        if node_id_from_pub(&issuer_pub) != self.issuer_id {
            return Err("issuer_id does not match issuer_pub".to_string());
        }
        let subject_pub = decode_pubkey(&self.subject_pub)?;
        if node_id_from_pub(&subject_pub) != self.subject_id {
            return Err("subject_id does not match subject_pub".to_string());
        }
        let sig_vec = base64::decode(self.sig.trim()).ok_or("invalid roster signature")?;
        let sig: [u8; 64] = sig_vec
            .try_into()
            .map_err(|_| "invalid roster signature length".to_string())?;
        if !ed25519::verify(&issuer_pub, &self.signing_preimage(), &sig) {
            return Err("roster signature verification failed".to_string());
        }
        Ok(())
    }

    pub fn to_json(&self) -> Value {
        json!({
            "issuer_id": self.issuer_id,
            "issuer_pub": self.issuer_pub,
            "subject_id": self.subject_id,
            "subject_name": self.subject_name,
            "subject_host": self.subject_host,
            "subject_port": self.subject_port,
            "subject_user": self.subject_user,
            "subject_pub": self.subject_pub,
            "subject_role": self.subject_role.as_str(),
            "action": self.action,
            "seq": self.seq,
            "sig": self.sig,
        })
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let role = v
            .get("subject_role")
            .and_then(Value::as_str)
            .and_then(PeerRole::parse)
            .unwrap_or(PeerRole::Peer);
        Some(Self {
            issuer_id: s("issuer_id"),
            issuer_pub: s("issuer_pub"),
            subject_id: s("subject_id"),
            subject_name: s("subject_name"),
            subject_host: s("subject_host"),
            subject_port: v.get("subject_port").and_then(Value::as_u64).unwrap_or(0) as u16,
            subject_user: s("subject_user"),
            subject_pub: s("subject_pub"),
            subject_role: role,
            action: s("action"),
            seq: v.get("seq").and_then(Value::as_i64).unwrap_or(0),
            sig: s("sig"),
        })
    }
}

pub fn decode_roster_list(v: Option<&Value>) -> Vec<RosterEntry> {
    v.and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(RosterEntry::from_json).collect())
        .unwrap_or_default()
}
