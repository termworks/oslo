//! 4-byte big-endian length-prefixed JSON framing and record codecs for `tw-sync/1`.

use oslo_base::base64;
use oslo_base::mesh::rbsr::{self, RangeFp, StampItem};
use oslo_base::track::stamp::Stamp;
use serde_json::{Value, json};
use std::io::{Read, Write};

pub const PROTO_VERSION: &str = "tw-sync/2";
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

pub fn write_frame<W: Write>(w: &mut W, msg: &Value) -> Result<(), String> {
    let payload = serde_json::to_vec(msg).map_err(|e| format!("json encode failed: {e}"))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(format!("frame exceeds {MAX_FRAME_BYTES} bytes"));
    }
    let len = (payload.len() as u32).to_be_bytes();
    w.write_all(&len)
        .map_err(|e| format!("wire write failed: {e}"))?;
    w.write_all(&payload)
        .map_err(|e| format!("wire write failed: {e}"))?;
    w.flush().map_err(|e| format!("wire flush failed: {e}"))
}

pub fn read_frame<R: Read>(r: &mut R) -> Result<Value, String> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)
        .map_err(|e| format!("wire read failed: {e}"))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(format!("invalid wire frame length {len}"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)
        .map_err(|e| format!("wire read payload failed: {e}"))?;
    serde_json::from_slice(&buf).map_err(|e| format!("invalid json frame: {e}"))
}

pub fn encode_range(r: &RangeFp) -> Value {
    json!({
        "lo": r.lo,
        "hi": r.hi,
        "count": r.count,
        "fp": rbsr::hex16(&r.fp),
    })
}

pub fn decode_range(v: &Value) -> Result<RangeFp, String> {
    let lo = v
        .get("lo")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let hi = v
        .get("hi")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let count = v
        .get("count")
        .and_then(Value::as_u64)
        .ok_or("missing range count")?;
    let fp_s = v
        .get("fp")
        .and_then(Value::as_str)
        .ok_or("missing range fp")?;
    let fp = rbsr::unhex16(fp_s).ok_or("invalid range fp hex")?;
    Ok(RangeFp { lo, hi, count, fp })
}

pub fn encode_stamp_item(it: &StampItem) -> Value {
    json!({
        "id": it.id,
        "rev": it.stamp.revision,
        "del": it.stamp.deleted,
        "tie": rbsr::hex16(&it.stamp.tie_breaker),
    })
}

pub fn decode_stamp_item(v: &Value) -> Result<StampItem, String> {
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .ok_or("missing item id")?
        .to_string();
    let rev = v
        .get("rev")
        .and_then(Value::as_u64)
        .ok_or("missing item rev")?;
    let del = v
        .get("del")
        .and_then(Value::as_bool)
        .ok_or("missing item del")?;
    let tie_s = v
        .get("tie")
        .and_then(Value::as_str)
        .ok_or("missing item tie")?;
    let tie_breaker = rbsr::unhex16(tie_s).ok_or("invalid item tie hex")?;
    Ok(StampItem {
        id,
        stamp: Stamp {
            revision: rev,
            deleted: del,
            tie_breaker,
        },
    })
}

pub fn encode_record(id: &str, stamp: &Stamp, payload: &[u8]) -> Value {
    json!({
        "id": id,
        "rev": stamp.revision,
        "del": stamp.deleted,
        "tie": rbsr::hex16(&stamp.tie_breaker),
        "data": base64::encode(payload),
    })
}

pub fn decode_record(v: &Value) -> Result<(String, Stamp, Vec<u8>), String> {
    let item = decode_stamp_item(v)?;
    let data_s = v
        .get("data")
        .and_then(Value::as_str)
        .ok_or("missing record data")?;
    let payload = base64::decode(data_s).ok_or("invalid base64 record data")?;
    Ok((item.id, item.stamp, payload))
}
