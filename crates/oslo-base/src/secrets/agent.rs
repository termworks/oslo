//! Host-side read-only secret agent served over a per-connection Unix socket.

use super::dynamic::{self, DynamicSecret};
use super::remote::{
    OP_GET, OP_LIST, OP_PING, STATUS_ERROR, STATUS_NOT_FOUND, STATUS_OK, encode_list, read_frame,
    take_str, write_frame,
};
use super::{PLUGIN, Store};
use crate::glob::ShellPattern;
use crate::wire;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zeroize::Zeroizing;

const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CONNS: usize = 8;

/// Tracks active agent socket paths in this process to prevent self-looping.
static ACTIVE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Optional local session agent exposing dynamic secrets to child subprocesses.
static LOCAL_SESSION: Mutex<Option<AgentGuard>> = Mutex::new(None);

/// Access scope enforced by a forwarded secret agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    /// Store forced by the rule, or `None` to honor the requested store.
    pub store: Option<String>,
    /// Secret name glob patterns allowed; empty permits every name in the store.
    pub allow: Vec<String>,
    /// Per-session dynamic secret overrides (`None` hides the name for this session).
    pub overrides: BTreeMap<String, Option<DynamicSecret>>,
}

/// Start (or reuse) the local shell session agent so child processes can read dynamic secrets.
pub fn ensure_local_session() -> Result<PathBuf, String> {
    let mut slot = LOCAL_SESSION
        .lock()
        .map_err(|_| "local secret agent lock poisoned".to_string())?;
    let pid = std::process::id();
    if let Some(guard) = slot.as_ref()
        && guard.owner_pid == pid
    {
        return Ok(guard.path().to_path_buf());
    }
    let guard = AgentGuard::start(Policy::default())?;
    let path = guard.path().to_path_buf();
    *slot = Some(guard);
    Ok(path)
}

/// Stop and unlink the local session agent if running.
pub fn stop_local_session() {
    if let Ok(mut slot) = LOCAL_SESSION.lock() {
        slot.take();
    }
}

impl Policy {
    /// Check whether `name` is permitted by this policy.
    pub fn permits(&self, name: &str) -> bool {
        if self.allow.is_empty() {
            return true;
        }
        self.allow
            .iter()
            .any(|pat| ShellPattern::from_unquoted(pat).matches(name))
    }
}

/// Running host secret agent; shuts down and unlinks its socket on drop.
pub struct AgentGuard {
    owner_pid: u32,
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl AgentGuard {
    /// Bind a fresh private socket and start serving `policy`.
    pub fn start(policy: Policy) -> Result<Self, String> {
        let path = fresh_socket_path()?;
        Self::start_at(path, policy)
    }

    /// Bind at `path` and start serving `policy`.
    pub fn start_at(path: PathBuf, policy: Policy) -> Result<Self, String> {
        if wire::too_long(&path) {
            return Err(format!("socket path too long: {}", path.display()));
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let _ = std::fs::remove_file(&path);
        let listener =
            UnixListener::bind(&path).map_err(|e| format!("bind {}: {e}", path.display()))?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));

        crate::forksafe::guarded(|| {
            if let Ok(mut list) = ACTIVE.lock() {
                list.push(path.clone());
            }
        });

        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("oslo-ssh-secret".to_string())
            .spawn(move || serve_loop(listener, policy, flag))
            .map_err(|e| format!("spawn secret agent: {e}"))?;

        Ok(Self {
            owner_pid: std::process::id(),
            path,
            stop,
            thread: Some(thread),
        })
    }

    /// Path of the bound local Unix socket.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for AgentGuard {
    fn drop(&mut self) {
        if self.owner_pid != std::process::id() {
            return;
        }
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.path);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&self.path);
        crate::forksafe::guarded(|| {
            if let Ok(mut list) = ACTIVE.lock() {
                list.retain(|p| p != &self.path);
            }
        });
    }
}

pub(crate) fn is_self_socket(path: &Path) -> bool {
    crate::forksafe::guarded(|| {
        ACTIVE
            .lock()
            .map(|list| list.iter().any(|p| p == path))
            .unwrap_or(false)
    })
}

/// Generate a unique remote `/tmp` socket path for OpenSSH `-R` forwarding.
pub fn remote_socket_path() -> Result<String, String> {
    let mut rand = [0u8; 8];
    getrandom::fill(&mut rand).map_err(|e| format!("random bytes: {e}"))?;
    let hex: String = rand.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("/tmp/oslo-ss-{hex}.sock"))
}

fn fresh_socket_path() -> Result<PathBuf, String> {
    let mut rand = [0u8; 8];
    getrandom::fill(&mut rand).map_err(|e| format!("random bytes: {e}"))?;
    let hex: String = rand.iter().map(|b| format!("{b:02x}")).collect();
    let name = format!("{}-{hex}.sock", std::process::id());
    let candidate = wire::tool_dir("oslo").join("ssh-secret").join(&name);
    if !wire::too_long(&candidate) {
        return Ok(candidate);
    }
    Ok(PathBuf::from(format!("/tmp/oslo-ss-{}", nix::unistd::getuid().as_raw())).join(name))
}

fn serve_loop(listener: UnixListener, policy: Policy, stop: Arc<AtomicBool>) {
    let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for incoming in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = incoming else { continue };
        if !same_user(&stream) {
            continue;
        }
        if active.load(Ordering::SeqCst) >= MAX_CONNS {
            continue;
        }
        active.fetch_add(1, Ordering::SeqCst);
        let count = Arc::clone(&active);
        let pol = policy.clone();
        let flag = Arc::clone(&stop);
        let _ = std::thread::Builder::new()
            .name("oslo-ssh-sec-conn".to_string())
            .spawn(move || {
                handle_conn(stream, &pol, &flag);
                count.fetch_sub(1, Ordering::SeqCst);
            });
    }
}

fn same_user(stream: &UnixStream) -> bool {
    use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
    getsockopt(stream, PeerCredentials)
        .map(|cred| cred.uid() == nix::unistd::geteuid().as_raw())
        .unwrap_or(false)
}

fn handle_conn(mut stream: UnixStream, policy: &Policy, stop: &AtomicBool) {
    let _ = stream.set_read_timeout(Some(IDLE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IDLE_TIMEOUT));
    while !stop.load(Ordering::SeqCst) {
        let Ok(req) = read_frame(&mut stream) else {
            break;
        };
        let reply = dispatch(&req, policy);
        if write_frame(&mut stream, &reply).is_err() {
            break;
        }
    }
}

fn dispatch(req: &[u8], policy: &Policy) -> Zeroizing<Vec<u8>> {
    let Some((&op, mut rest)) = req.split_first() else {
        return err_reply(STATUS_ERROR, "empty request");
    };
    match op {
        OP_PING => Zeroizing::new(vec![STATUS_OK]),
        OP_LIST => {
            let Ok(requested) = take_str(&mut rest) else {
                return err_reply(STATUS_ERROR, "bad list request");
            };
            let store = match resolve_store(requested, policy) {
                Ok(s) => s,
                Err(msg) => return err_reply(STATUS_ERROR, &msg),
            };
            let mut names: Vec<String> = store
                .names_local()
                .into_iter()
                .filter(|n| match policy.overrides.get(n) {
                    Some(None) => false,
                    Some(Some(_)) => true,
                    None => policy.permits(n),
                })
                .collect();
            for (name, val) in &policy.overrides {
                if val.is_some() && !names.contains(name) {
                    names.push(name.clone());
                }
            }
            names.sort();
            match encode_list(&names) {
                Ok(buf) => Zeroizing::new(buf),
                Err(msg) => err_reply(STATUS_ERROR, &msg),
            }
        }
        OP_GET => {
            let (Ok(requested), Ok(name)) = (take_str(&mut rest), take_str(&mut rest)) else {
                return err_reply(STATUS_ERROR, "bad get request");
            };
            let store = match resolve_store(requested, policy) {
                Ok(s) => s,
                Err(msg) => return err_reply(STATUS_ERROR, &msg),
            };
            if let Some(overridden) = policy.overrides.get(name) {
                return match overridden {
                    None => err_reply(STATUS_NOT_FOUND, "not allowed"),
                    Some(secret) => match dynamic::resolve(secret, store.timeout) {
                        Ok(value) => {
                            let mut out = Zeroizing::new(Vec::with_capacity(1 + value.len()));
                            out.push(STATUS_OK);
                            out.extend_from_slice(&value);
                            out
                        }
                        Err(msg) => err_reply(STATUS_ERROR, &msg),
                    },
                };
            }
            if !policy.permits(name) {
                return err_reply(STATUS_NOT_FOUND, "not allowed");
            }
            match store.get_local(name) {
                Ok(Some(value)) => {
                    let mut out = Zeroizing::new(Vec::with_capacity(1 + value.len()));
                    out.push(STATUS_OK);
                    out.extend_from_slice(&value);
                    out
                }
                Ok(None) => err_reply(STATUS_NOT_FOUND, "not found"),
                Err(msg) => err_reply(STATUS_ERROR, &msg),
            }
        }
        _ => err_reply(STATUS_ERROR, "unknown operation"),
    }
}

fn resolve_store(requested: &str, policy: &Policy) -> Result<Store, String> {
    if let Some(forced) = &policy.store {
        if forced.starts_with(PLUGIN) {
            return Err("plugin stores cannot be forwarded".into());
        }
        return Store::named(forced);
    }
    if requested.starts_with(PLUGIN) {
        return Err("plugin stores cannot be forwarded".into());
    }
    if requested.is_empty() {
        Store::selected(None)
    } else {
        Store::named(requested)
    }
}

fn err_reply(status: u8, message: &str) -> Zeroizing<Vec<u8>> {
    let mut out = Vec::with_capacity(1 + message.len());
    out.push(status);
    out.extend_from_slice(message.as_bytes());
    Zeroizing::new(out)
}
