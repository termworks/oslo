//! Blind relay storage and profile-key symmetric envelope (`OSLORELAY1`).
//!
//! A blind relay (`role = "relay"`) stores opaque records indexed by `(scope, id, stamp)` without
//! holding the profile key. Authorized peers seal non-secret scopes (`history`, `macros`, `marks`)
//! with their profile key before pushing to a relay and unseal on pull.

use crate::track::stamp::{MAX_REVISION, Stamp, Verdict, settle};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const RECORD_HEADER: &str = "OSLOREC1 ";
#[cfg(feature = "crypt")]
const SEAL_MAGIC: &[u8] = b"OSLORELAY1\x00";

/// Directory storing blind relay records: `<data>/oslo/relay/<profile>/<scope>/`.
pub fn relay_scope_dir(
    oslo_data_dir: &Path,
    profile: &str,
    scope: &str,
) -> Result<PathBuf, String> {
    if !crate::track::profile::valid(profile) {
        return Err(format!("invalid profile name {profile:?}"));
    }
    if scope.is_empty()
        || !scope
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err(format!("invalid relay scope {scope:?}"));
    }
    Ok(oslo_data_dir.join("relay").join(profile).join(scope))
}

fn key_filename(id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(id.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{hex}.rec")
}

fn encode_record(id: &str, stamp: &Stamp, payload: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "{RECORD_HEADER}{} {} {} {}\n",
        stamp.revision,
        if stamp.deleted { "dead" } else { "live" },
        super::rbsr::hex16(&stamp.tie_breaker),
        id.len()
    )
    .into_bytes();
    out.extend_from_slice(id.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(payload);
    out
}

fn decode_record(bytes: &[u8]) -> Option<(String, Stamp, Vec<u8>)> {
    let rest = bytes.strip_prefix(RECORD_HEADER.as_bytes())?;
    let nl = rest.iter().position(|b| *b == b'\n')?;
    let header = std::str::from_utf8(&rest[..nl]).ok()?;
    let parts: Vec<&str> = header.split(' ').collect();
    let [rev_s, state_s, tie_s, id_len_s] = parts[..] else {
        return None;
    };
    let revision = rev_s.parse::<u64>().ok().filter(|r| *r <= MAX_REVISION)?;
    let deleted = match state_s {
        "live" => false,
        "dead" => true,
        _ => return None,
    };
    let tie_breaker = super::rbsr::unhex16(tie_s)?;
    let id_len = id_len_s.parse::<usize>().ok()?;
    let after_hdr = &rest[nl + 1..];
    if after_hdr.len() < id_len + 1 || after_hdr[id_len] != b'\n' {
        return None;
    }
    let id = std::str::from_utf8(&after_hdr[..id_len]).ok()?.to_string();
    let payload = after_hdr[id_len + 1..].to_vec();
    Some((
        id,
        Stamp {
            revision,
            deleted,
            tie_breaker,
        },
        payload,
    ))
}

/// Snapshot all opaque records held by this blind relay for `(profile, scope)`.
pub fn snapshot(
    oslo_data_dir: &Path,
    profile: &str,
    scope: &str,
) -> Result<BTreeMap<String, (Stamp, Vec<u8>)>, String> {
    let dir = relay_scope_dir(oslo_data_dir, profile, scope)?;
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(out);
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !name.ends_with(".rec") {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        if let Some((id, stamp, payload)) = decode_record(&bytes) {
            out.insert(id, (stamp, payload));
        }
    }
    Ok(out)
}

/// Merge incoming opaque `(id, stamp, payload)` records into the blind relay store.
pub fn apply(
    oslo_data_dir: &Path,
    profile: &str,
    scope: &str,
    incoming: &[(String, Stamp, Vec<u8>)],
    dry_run: bool,
) -> Result<(usize, usize, usize), String> {
    let dir = relay_scope_dir(oslo_data_dir, profile, scope)?;
    let mut added = 0usize;
    let mut updated = 0usize;
    let mut deleted = 0usize;
    if incoming.is_empty() {
        return Ok((0, 0, 0));
    }
    if !dry_run {
        crate::private::directory(&dir)?;
    }
    let _lock = if dry_run {
        None
    } else {
        Some(crate::private::lock_file(&dir.join(".lock"), false)?)
    };
    for (id, stamp, payload) in incoming {
        if !stamp.is_real() {
            continue;
        }
        let path = dir.join(key_filename(id));
        let ours = std::fs::read(&path)
            .ok()
            .and_then(|b| decode_record(&b))
            .map(|(_, s, _)| s);
        if settle(ours.as_ref(), Some(stamp)) == Verdict::Theirs {
            match (ours.as_ref(), stamp.deleted) {
                (None, false) => added += 1,
                (Some(prev), true) if !prev.deleted => deleted += 1,
                _ => updated += 1,
            }
            if !dry_run {
                crate::private::replace(&path, &encode_record(id, stamp, payload))?;
            }
        }
    }
    Ok((added, updated, deleted))
}

/// Seal a record payload using the profile key so a blind relay cannot read plaintext history/macros/marks.
#[cfg(feature = "crypt")]
pub fn seal_for_relay(
    profile_key: &[u8; 32],
    scope: &str,
    id: &str,
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    use chacha20poly1305::{XChaCha20Poly1305, XNonce};
    use hkdf::Hkdf;
    use sha2::Sha256;

    let hk = Hkdf::<Sha256>::new(Some(b"oslo-relay-v1"), profile_key);
    let mut key = [0u8; 32];
    hk.expand(scope.as_bytes(), &mut key)
        .map_err(|_| "relay key derivation failed".to_string())?;
    let mut nonce = [0u8; 24];
    getrandom::fill(&mut nonce).map_err(|e| format!("no randomness: {e}"))?;
    let cipher = XChaCha20Poly1305::new((&key).into());
    let aad = format!("{scope}\0{id}");
    let xnonce = XNonce::from(nonce);
    let ct = cipher
        .encrypt(
            &xnonce,
            Payload {
                msg: plaintext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| "relay encryption failed".to_string())?;
    let mut out = Vec::with_capacity(SEAL_MAGIC.len() + nonce.len() + ct.len());
    out.extend_from_slice(SEAL_MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Unseal a record payload received from a blind relay.
#[cfg(feature = "crypt")]
pub fn unseal_from_relay(
    profile_key: &[u8; 32],
    scope: &str,
    id: &str,
    sealed: &[u8],
) -> Result<Vec<u8>, String> {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    use chacha20poly1305::{XChaCha20Poly1305, XNonce};
    use hkdf::Hkdf;
    use sha2::Sha256;

    let rest = sealed
        .strip_prefix(SEAL_MAGIC)
        .ok_or_else(|| format!("{scope}/{id}: missing OSLORELAY1 header"))?;
    if rest.len() < 24 + 16 {
        return Err(format!("{scope}/{id}: truncated relay ciphertext"));
    }
    let (nonce_slice, ct) = rest.split_at(24);
    let nonce_arr: [u8; 24] = nonce_slice
        .try_into()
        .map_err(|_| format!("{scope}/{id}: invalid relay nonce"))?;
    let hk = Hkdf::<Sha256>::new(Some(b"oslo-relay-v1"), profile_key);
    let mut key = [0u8; 32];
    hk.expand(scope.as_bytes(), &mut key)
        .map_err(|_| "relay key derivation failed".to_string())?;
    let cipher = XChaCha20Poly1305::new((&key).into());
    let aad = format!("{scope}\0{id}");
    let xnonce = XNonce::from(nonce_arr);
    cipher
        .decrypt(
            &xnonce,
            Payload {
                msg: ct,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| format!("{scope}/{id}: relay decryption failed (wrong profile key?)"))
}

#[cfg(not(feature = "crypt"))]
pub fn seal_for_relay(
    _profile_key: &[u8; 32],
    _scope: &str,
    _id: &str,
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    Ok(plaintext.to_vec())
}

#[cfg(not(feature = "crypt"))]
pub fn unseal_from_relay(
    _profile_key: &[u8; 32],
    _scope: &str,
    _id: &str,
    sealed: &[u8],
) -> Result<Vec<u8>, String> {
    Ok(sealed.to_vec())
}
