//! Range-Based Set Reconciliation (Negentropy-style RBSR) over `(id, Stamp)` sets.

use crate::track::stamp::{Stamp, Verdict, settle};
use sha2::{Digest, Sha256};

/// Maximum items per range before bisecting instead of listing stamps directly.
pub const LEAF_LIMIT: usize = 32;

/// One range fingerprint over `[lo, hi)` (empty `lo` or `hi` means unbounded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeFp {
    pub lo: String,
    pub hi: String,
    pub count: u64,
    pub fp: [u8; 16],
}

/// One stamped item advertised during leaf reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StampItem {
    pub id: String,
    pub stamp: Stamp,
}

/// Response to one remote range: either identical, bisected sub-ranges, or leaf stamp items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeReply {
    Match,
    Split(Vec<RangeFp>),
    Items {
        lo: String,
        hi: String,
        items: Vec<StampItem>,
    },
}

/// Deterministic 16-byte item fingerprint: `SHA-256(id || 0x00 || rev_be || del || tie_16)[..16]`.
pub fn item_fp(id: &str, stamp: &Stamp) -> [u8; 16] {
    let mut h = Sha256::new();
    h.update(id.as_bytes());
    h.update([0u8]);
    h.update(stamp.revision.to_be_bytes());
    h.update([u8::from(stamp.deleted)]);
    h.update(stamp.tie_breaker);
    let digest = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

/// Compute XOR fingerprint + count over the sorted slice `items` within `[lo, hi)`.
pub fn range_fp(items: &[StampItem], lo: &str, hi: &str) -> RangeFp {
    let slice = slice_range(items, lo, hi);
    let mut fp = [0u8; 16];
    for item in slice {
        let f = item_fp(&item.id, &item.stamp);
        for (dst, src) in fp.iter_mut().zip(f.iter()) {
            *dst ^= *src;
        }
    }
    RangeFp {
        lo: lo.to_string(),
        hi: hi.to_string(),
        count: slice.len() as u64,
        fp,
    }
}

/// Sub-slice of sorted `items` where `lo <= id < hi` (empty `lo`/`hi` are unbounded).
pub fn slice_range<'a>(items: &'a [StampItem], lo: &str, hi: &str) -> &'a [StampItem] {
    let start = if lo.is_empty() {
        0
    } else {
        items.partition_point(|it| it.id.as_str() < lo)
    };
    let end = if hi.is_empty() {
        items.len()
    } else {
        items.partition_point(|it| it.id.as_str() < hi)
    };
    if start >= end {
        &[]
    } else {
        &items[start..end]
    }
}

/// Compare one incoming remote range against our sorted `items`.
pub fn answer_range(items: &[StampItem], remote: &RangeFp) -> RangeReply {
    let local = range_fp(items, &remote.lo, &remote.hi);
    if local.count == remote.count && local.fp == remote.fp {
        return RangeReply::Match;
    }
    let slice = slice_range(items, &remote.lo, &remote.hi);
    if slice.len() <= LEAF_LIMIT || remote.count <= LEAF_LIMIT as u64 {
        return RangeReply::Items {
            lo: remote.lo.clone(),
            hi: remote.hi.clone(),
            items: slice.to_vec(),
        };
    }
    let mid = slice.len() / 2;
    let pivot = slice[mid].id.clone();
    let left = range_fp(items, &remote.lo, &pivot);
    let right = range_fp(items, &pivot, &remote.hi);
    RangeReply::Split(vec![left, right])
}

/// Settle one leaf range `[lo, hi)` between local sorted `items` and remote `remote_items`.
/// Returns `(push_ids, want_ids)` where `push_ids` are ours-wins and `want_ids` are theirs-wins.
pub fn settle_leaf(
    local_items: &[StampItem],
    lo: &str,
    hi: &str,
    remote_items: &[StampItem],
) -> (Vec<String>, Vec<String>) {
    let mut local_map = std::collections::BTreeMap::new();
    for it in slice_range(local_items, lo, hi) {
        local_map.insert(it.id.as_str(), it.stamp);
    }
    let mut remote_map = std::collections::BTreeMap::new();
    for it in remote_items {
        remote_map.insert(it.id.as_str(), it.stamp);
    }
    let mut all_ids: Vec<&str> = local_map.keys().chain(remote_map.keys()).copied().collect();
    all_ids.sort_unstable();
    all_ids.dedup();

    let mut push = Vec::new();
    let mut want = Vec::new();
    for id in all_ids {
        match settle(local_map.get(id), remote_map.get(id)) {
            Verdict::Agreed => {}
            Verdict::Ours => push.push(id.to_string()),
            Verdict::Theirs => want.push(id.to_string()),
        }
    }
    (push, want)
}

pub fn hex16(bytes: &[u8; 16]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex16(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(id: &str, rev: u64, del: bool, tie: u8) -> StampItem {
        StampItem {
            id: id.to_string(),
            stamp: Stamp {
                revision: rev,
                deleted: del,
                tie_breaker: [tie; 16],
            },
        }
    }

    #[test]
    fn rbsr_finds_exact_diff_over_large_sets() {
        let mut a = Vec::new();
        let mut b = Vec::new();
        for i in 0..200u64 {
            let id = format!("rec-{i:04}");
            a.push(mk(&id, 1, false, 1));
            b.push(mk(&id, 1, false, 1));
        }
        // Mutate a few records on each side.
        a[10].stamp.revision = 2;
        b[150].stamp.revision = 3;
        a.push(mk("rec-0201", 1, false, 7));
        b.push(mk("rec-0202", 1, false, 9));
        a.sort_by(|x, y| x.id.cmp(&y.id));
        b.sort_by(|x, y| x.id.cmp(&y.id));

        let mut pending = vec![range_fp(&a, "", "")];
        let mut push = Vec::new();
        let mut want = Vec::new();
        let mut rounds = 0;
        while !pending.is_empty() {
            rounds += 1;
            let mut next = Vec::new();
            for r in pending {
                match answer_range(&b, &r) {
                    RangeReply::Match => {}
                    RangeReply::Split(sub) => {
                        for s in sub {
                            next.push(range_fp(&a, &s.lo, &s.hi));
                        }
                    }
                    RangeReply::Items { lo, hi, items } => {
                        let (p, w) = settle_leaf(&a, &lo, &hi, &items);
                        push.extend(p);
                        want.extend(w);
                    }
                }
            }
            pending = next;
        }
        push.sort();
        want.sort();
        assert_eq!(push, vec!["rec-0010", "rec-0201"]);
        assert_eq!(want, vec!["rec-0150", "rec-0202"]);
        assert!(rounds <= 5, "expected O(log N) rounds, got {rounds}");
    }
}
