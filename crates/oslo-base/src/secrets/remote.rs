//! Forwarded secret socket client and binary wire framing.

use crate::wire;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;
use zeroize::Zeroizing;

/// Environment variable naming the forwarded host secret socket.
pub const ENV_SOCK: &str = "OSLO_SECRET_SOCK";

pub(crate) const OP_PING: u8 = 1;
pub(crate) const OP_LIST: u8 = 2;
pub(crate) const OP_GET: u8 = 3;

pub(crate) const STATUS_OK: u8 = 0;
pub(crate) const STATUS_NOT_FOUND: u8 = 1;
pub(crate) const STATUS_ERROR: u8 = 2;

const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Result of querying a forwarded host secret agent.
#[derive(Debug)]
pub enum RemoteError {
    Unavailable,
    NotFound,
    Failed(String),
}

/// Active forwarded socket path from `$OSLO_SECRET_SOCK`, if set.
pub fn socket_path() -> Option<PathBuf> {
    let raw = std::env::var_os(ENV_SOCK)?;
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    if super::agent::is_self_socket(&path) {
        return None;
    }
    Some(path)
}

/// Check whether the forwarded host secret agent responds to a ping.
pub fn ping() -> bool {
    let Some(path) = socket_path() else {
        return false;
    };
    ping_at(&path)
}

/// Check whether an agent at `path` responds to a ping.
pub fn ping_at(path: &Path) -> bool {
    request_at(path, &[OP_PING])
        .map(|(status, _)| status == STATUS_OK)
        .unwrap_or(false)
}

/// List secret names exposed by the forwarded host agent for `store`.
pub fn list(store: &str) -> Result<Vec<String>, RemoteError> {
    let path = socket_path().ok_or(RemoteError::Unavailable)?;
    list_at(&path, store)
}

/// List secret names from an agent at `path`.
pub fn list_at(path: &Path, store: &str) -> Result<Vec<String>, RemoteError> {
    let mut req = Vec::with_capacity(3 + store.len());
    req.push(OP_LIST);
    put_str(&mut req, store).map_err(RemoteError::Failed)?;
    let (status, body) = request_at(path, &req)?;
    match status {
        STATUS_OK => decode_list(&body).map_err(RemoteError::Failed),
        STATUS_NOT_FOUND => Ok(Vec::new()),
        _ => Err(RemoteError::Failed(
            String::from_utf8_lossy(&body).into_owned(),
        )),
    }
}

/// Fetch one secret value from the forwarded host agent.
pub fn get(store: &str, name: &str) -> Result<Zeroizing<Vec<u8>>, RemoteError> {
    let path = socket_path().ok_or(RemoteError::Unavailable)?;
    get_at(&path, store, name)
}

/// Fetch one secret value from an agent at `path`.
pub fn get_at(path: &Path, store: &str, name: &str) -> Result<Zeroizing<Vec<u8>>, RemoteError> {
    let mut req = Vec::with_capacity(5 + store.len() + name.len());
    req.push(OP_GET);
    put_str(&mut req, store).map_err(RemoteError::Failed)?;
    put_str(&mut req, name).map_err(RemoteError::Failed)?;
    let (status, body) = request_at(path, &req)?;
    match status {
        STATUS_OK => Ok(body),
        STATUS_NOT_FOUND => Err(RemoteError::NotFound),
        _ => Err(RemoteError::Failed(
            String::from_utf8_lossy(&body).into_owned(),
        )),
    }
}

fn request_at(path: &Path, payload: &[u8]) -> Result<(u8, Zeroizing<Vec<u8>>), RemoteError> {
    let mut stream = UnixStream::connect(path).map_err(|_| RemoteError::Unavailable)?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    write_frame(&mut stream, payload).map_err(|e| RemoteError::Failed(e.to_string()))?;
    let mut reply = read_frame(&mut stream).map_err(|e| RemoteError::Failed(e.to_string()))?;
    if reply.is_empty() {
        return Err(RemoteError::Failed("empty reply from host agent".into()));
    }
    let status = reply[0];
    let body = Zeroizing::new(reply.split_off(1));
    Ok((status, body))
}

pub(crate) fn write_frame(stream: &mut UnixStream, body: &[u8]) -> std::io::Result<()> {
    if body.len() > wire::MAX_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "frame exceeds limit",
        ));
    }
    stream.write_all(&wire::header(body.len()))?;
    stream.write_all(body)?;
    stream.flush()
}

pub(crate) fn read_frame(stream: &mut UnixStream) -> std::io::Result<Zeroizing<Vec<u8>>> {
    let mut head = [0u8; wire::HEADER];
    stream.read_exact(&mut head)?;
    let len = wire::body_len(head).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "frame exceeds limit")
    })?;
    let mut body = Zeroizing::new(vec![0u8; len]);
    stream.read_exact(&mut body)?;
    Ok(body)
}

pub(crate) fn put_str(buf: &mut Vec<u8>, s: &str) -> Result<(), String> {
    let len = u16::try_from(s.len()).map_err(|_| "name too long for wire frame".to_string())?;
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

pub(crate) fn take_str<'a>(input: &mut &'a [u8]) -> Result<&'a str, String> {
    if input.len() < 2 {
        return Err("truncated string length".into());
    }
    let len = u16::from_be_bytes([input[0], input[1]]) as usize;
    *input = &input[2..];
    if input.len() < len {
        return Err("truncated string body".into());
    }
    let (head, rest) = input.split_at(len);
    *input = rest;
    std::str::from_utf8(head).map_err(|_| "non-UTF-8 string in frame".into())
}

pub(crate) fn encode_list(names: &[String]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    out.push(STATUS_OK);
    let count = u32::try_from(names.len()).map_err(|_| "too many names".to_string())?;
    out.extend_from_slice(&count.to_be_bytes());
    for name in names {
        put_str(&mut out, name)?;
    }
    Ok(out)
}

fn decode_list(mut body: &[u8]) -> Result<Vec<String>, String> {
    if body.len() < 4 {
        return Err("truncated list header".into());
    }
    let count = u32::from_be_bytes([body[0], body[1], body[2], body[3]]) as usize;
    body = &body[4..];
    let mut names = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        names.push(take_str(&mut body)?.to_string());
    }
    Ok(names)
}
