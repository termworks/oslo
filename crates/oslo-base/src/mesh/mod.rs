//! Shared full-mesh sync primitives: Ed25519, RBSR fingerprinting, CIDR allowlists, and blind relay storage.

pub mod cidr;
pub mod ed25519;
pub mod rbsr;
pub mod relay;

/// Role a node plays in the mesh.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PeerRole {
    #[default]
    Peer,
    Relay,
}

impl PeerRole {
    pub fn as_str(self) -> &'static str {
        match self {
            PeerRole::Peer => "peer",
            PeerRole::Relay => "relay",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "peer" => Some(PeerRole::Peer),
            "relay" => Some(PeerRole::Relay),
            _ => None,
        }
    }
}

/// An SSH target and optional pinned cryptographic identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerSpec {
    pub node_id: Option<String>,
    pub name: String,
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub key: Option<String>,
    pub role: PeerRole,
    pub bin: Option<String>,
    pub pubkey: Option<String>,
}

impl PeerSpec {
    /// Parse an ad-hoc `[user@]host[:port]` target into a `PeerSpec`.
    pub fn from_target(target: &str) -> Self {
        let (user, rest) = match target.split_once('@') {
            Some((u, h)) => (Some(u.to_string()), h),
            None => (None, target),
        };
        let (host, port) = if rest.starts_with('[') {
            if let Some((h, p)) = rest.split_once("]:") {
                (h.trim_start_matches('[').to_string(), p.parse::<u16>().ok())
            } else {
                (rest.trim_matches(&['[', ']'][..]).to_string(), None)
            }
        } else if let Some((h, p)) = rest.rsplit_once(':')
            && !h.contains(':')
            && p.parse::<u16>().is_ok()
        {
            (h.to_string(), p.parse::<u16>().ok())
        } else {
            (rest.to_string(), None)
        };
        PeerSpec {
            node_id: None,
            name: host.clone(),
            host,
            user,
            port,
            key: None,
            role: PeerRole::Peer,
            bin: None,
            pubkey: None,
        }
    }

    pub fn ssh_destination(&self) -> String {
        match &self.user {
            Some(user) if !user.is_empty() => format!("{user}@{}", self.host),
            _ => self.host.clone(),
        }
    }
}

/// Shared dotfiles sync policy loaded from `oslo.sync` in `init.lua`.
#[derive(Debug, Clone)]
pub struct MeshConfig {
    pub timeout_sec: u64,
    pub trusted: Vec<String>,
    pub only: Vec<String>,
    pub auto_trust: bool,
}

impl Default for MeshConfig {
    fn default() -> Self {
        Self {
            timeout_sec: 30,
            trusted: Vec::new(),
            only: Vec::new(),
            auto_trust: false,
        }
    }
}

impl MeshConfig {
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_sec.max(1) * 1000
    }
}
