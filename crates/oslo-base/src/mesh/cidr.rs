//! IPv4 / IPv6 and CIDR allowlist checks for `sync.trusted`.

use std::net::{IpAddr, ToSocketAddrs};

/// One parsed IP or CIDR prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cidr {
    pub addr: IpAddr,
    pub prefix: u8,
}

impl Cidr {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (ip_str, prefix) = match text.split_once('/') {
            Some((ip, bits)) => {
                let addr: IpAddr = ip
                    .parse()
                    .map_err(|_| format!("invalid IP in trusted entry {text:?}"))?;
                let max = match addr {
                    IpAddr::V4(_) => 32,
                    IpAddr::V6(_) => 128,
                };
                let p: u8 = bits
                    .parse()
                    .map_err(|_| format!("invalid CIDR prefix in {text:?}"))?;
                if p > max {
                    return Err(format!("CIDR prefix /{p} exceeds /{max} in {text:?}"));
                }
                (addr, p)
            }
            None => {
                let addr: IpAddr = text
                    .parse()
                    .map_err(|_| format!("invalid IP in trusted entry {text:?}"))?;
                let max = match addr {
                    IpAddr::V4(_) => 32,
                    IpAddr::V6(_) => 128,
                };
                (addr, max)
            }
        };
        Ok(Self {
            addr: ip_str,
            prefix,
        })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(cand)) => {
                if self.prefix == 0 {
                    return true;
                }
                let mask = !0u32 << (32 - self.prefix);
                (u32::from(net) & mask) == (u32::from(cand) & mask)
            }
            (IpAddr::V6(net), IpAddr::V6(cand)) => {
                if self.prefix == 0 {
                    return true;
                }
                let mask = !0u128 << (128 - self.prefix);
                (u128::from(net) & mask) == (u128::from(cand) & mask)
            }
            _ => false,
        }
    }
}

/// Check if `ip` matches any CIDR/IP in `trusted`. An empty list allows any IP.
pub fn is_trusted_ip(ip: IpAddr, trusted: &[String]) -> Result<bool, String> {
    if trusted.is_empty() {
        return Ok(true);
    }
    for entry in trusted {
        if Cidr::parse(entry)?.contains(ip) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Resolve `host` and verify at least one resolved IP is in `trusted` (no-op when `trusted` is empty).
pub fn verify_host_trusted(host: &str, port: u16, trusted: &[String]) -> Result<(), String> {
    if trusted.is_empty() {
        return Ok(());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_trusted_ip(ip, trusted)? {
            return Ok(());
        }
        return Err(format!("peer {host} ({ip}) is not in sync.trusted"));
    }
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve peer {host}: {e}"))?;
    let mut seen = Vec::new();
    for sock in addrs {
        let ip = sock.ip();
        if is_trusted_ip(ip, trusted)? {
            return Ok(());
        }
        seen.push(ip.to_string());
    }
    Err(format!(
        "peer {host} resolved to [{}] which is not in sync.trusted",
        seen.join(", ")
    ))
}

/// On an SSH responder (`--stdio`), enforce `trusted` against `$SSH_CONNECTION` or `$SSH_CLIENT`.
pub fn verify_ssh_client_trusted(trusted: &[String]) -> Result<(), String> {
    if trusted.is_empty() {
        return Ok(());
    }
    let raw = std::env::var("SSH_CONNECTION")
        .or_else(|_| std::env::var("SSH_CLIENT"))
        .ok();
    let Some(raw) = raw else {
        return Ok(());
    };
    let Some(ip_str) = raw.split_whitespace().next() else {
        return Ok(());
    };
    let ip: IpAddr = ip_str
        .parse()
        .map_err(|_| format!("cannot parse SSH client IP {ip_str:?}"))?;
    if is_trusted_ip(ip, trusted)? {
        Ok(())
    } else {
        Err(format!("SSH client {ip} is not in sync.trusted"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cidr_matches_ipv4_and_ipv6() {
        let list = vec!["100.68.0.0/16".to_string(), "fd00::/8".to_string()];
        assert!(is_trusted_ip("100.68.10.12".parse().unwrap(), &list).unwrap());
        assert!(!is_trusted_ip("100.69.1.1".parse().unwrap(), &list).unwrap());
        assert!(is_trusted_ip("fd12::1".parse().unwrap(), &list).unwrap());
        assert!(!is_trusted_ip("fe80::1".parse().unwrap(), &list).unwrap());
    }
}
