//! Target resolution, outgoing interface lookup, and forwarding rule matching.

use oslo_base::glob::ShellPattern;
use oslo_base::secrets::agent::Policy;
use oslo_ui::settings::SshSecrets;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::process::{Command, Stdio};

/// Resolved network route for an SSH destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteInfo {
    pub iface: String,
    pub direct: bool,
}

/// Resolved SSH target details from `ssh -G` and kernel routing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub alias: String,
    pub hostname: String,
    pub port: u16,
    pub route: Option<RouteInfo>,
}

/// Resolve SSH config and outgoing network interface for `destination`.
pub fn resolve(ssh_bin: &Path, options: &[String], destination: &str, alias: &str) -> Target {
    let mut hostname = alias.to_string();
    let mut port: u16 = 22;
    let mut first_hop: Option<String> = None;

    if let Ok(output) = Command::new(ssh_bin)
        .arg("-G")
        .args(options)
        .arg(destination)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            if let Some((key, val)) = line.split_once(' ') {
                match key {
                    "hostname" if !val.is_empty() => hostname = val.trim().to_string(),
                    "port" => {
                        if let Ok(p) = val.trim().parse::<u16>() {
                            port = p;
                        }
                    }
                    "proxyjump" if !val.trim().is_empty() && val.trim() != "none" => {
                        if let Some(hop) = val.trim().split(',').next() {
                            first_hop = Some(extract_hop_host(hop));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let route_host = first_hop.as_deref().unwrap_or(&hostname);
    let route = lookup_route(route_host, port);

    Target {
        alias: alias.to_string(),
        hostname,
        port,
        route,
    }
}

/// Match `target` against `cfg`, returning the forwarding policy if allowed.
pub fn match_policy(cfg: &SshSecrets, target: &Target) -> Option<Policy> {
    if !cfg.enabled {
        return None;
    }
    if cfg.rules.is_empty() && cfg.ifaces.is_empty() && cfg.hosts.is_empty() {
        return None;
    }

    for rule in &cfg.rules {
        if let Some(want_iface) = &rule.iface {
            let Some(route) = &target.route else {
                continue;
            };
            if rule.direct && !route.direct {
                continue;
            }
            if !ShellPattern::from_unquoted(want_iface).matches(&route.iface) {
                continue;
            }
        }
        if let Some(want_host) = &rule.host
            && !host_matches(want_host, target)
        {
            continue;
        }
        return Some(Policy {
            store: rule.store.clone(),
            allow: rule.allow.clone(),
            ..Policy::default()
        });
    }

    if let Some(route) = &target.route
        && route.direct
        && cfg
            .ifaces
            .iter()
            .any(|pat| ShellPattern::from_unquoted(pat).matches(&route.iface))
    {
        return Some(Policy::default());
    }

    if cfg.hosts.iter().any(|pat| host_matches(pat, target)) {
        return Some(Policy::default());
    }

    None
}

fn host_matches(pattern: &str, target: &Target) -> bool {
    let pat = ShellPattern::from_unquoted(&pattern.to_ascii_lowercase());
    pat.matches(&target.alias.to_ascii_lowercase())
        || pat.matches(&target.hostname.to_ascii_lowercase())
}

fn extract_hop_host(hop: &str) -> String {
    let after_user = hop.rsplit_once('@').map(|(_, h)| h).unwrap_or(hop);
    if let Some(bracketed) = after_user.strip_prefix('[')
        && let Some((host, _)) = bracketed.split_once(']')
    {
        return host.to_string();
    }
    after_user
        .split_once(':')
        .map(|(h, _)| h)
        .unwrap_or(after_user)
        .to_string()
}

fn lookup_route(host: &str, port: u16) -> Option<RouteInfo> {
    let addrs = (host, port).to_socket_addrs().ok()?;
    for addr in addrs {
        if let Some(info) = route_for_ip(addr.ip(), port) {
            return Some(info);
        }
    }
    None
}

/// Ask the kernel for the outgoing source IP via a non-sending UDP connect,
/// then map it to an interface name and check subnet membership.
fn route_for_ip(target_ip: IpAddr, port: u16) -> Option<RouteInfo> {
    let bind_addr = match target_ip {
        IpAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        IpAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
    };
    let sock = UdpSocket::bind(bind_addr).ok()?;
    sock.connect(SocketAddr::new(target_ip, port)).ok()?;
    let src_ip = sock.local_addr().ok()?.ip();

    let addrs = nix::ifaddrs::getifaddrs().ok()?;
    for ifaddr in addrs {
        let Some(addr) = ifaddr.address else {
            continue;
        };
        let Some(if_ip) = sock_to_ip(&addr) else {
            continue;
        };
        if if_ip != src_ip {
            continue;
        }
        let mask_ip = ifaddr.netmask.as_ref().and_then(sock_to_ip);
        let direct = same_subnet(src_ip, target_ip, mask_ip);
        return Some(RouteInfo {
            iface: ifaddr.interface_name,
            direct,
        });
    }
    None
}

fn sock_to_ip(storage: &nix::sys::socket::SockaddrStorage) -> Option<IpAddr> {
    if let Some(v4) = storage.as_sockaddr_in() {
        return Some(IpAddr::V4(v4.ip()));
    }
    if let Some(v6) = storage.as_sockaddr_in6() {
        return Some(IpAddr::V6(v6.ip()));
    }
    None
}

fn same_subnet(src: IpAddr, dst: IpAddr, mask: Option<IpAddr>) -> bool {
    if src == dst {
        return true;
    }
    match (src, dst, mask) {
        (IpAddr::V4(s), IpAddr::V4(d), Some(IpAddr::V4(m))) => {
            let m = u32::from(m);
            m != 0 && (u32::from(s) & m) == (u32::from(d) & m)
        }
        (IpAddr::V6(s), IpAddr::V6(d), Some(IpAddr::V6(m))) => {
            let m = u128::from(m);
            m != 0 && (u128::from(s) & m) == (u128::from(d) & m)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oslo_ui::settings::SshSecretRule;

    fn netbird_target() -> Target {
        Target {
            alias: "lama.netbird".into(),
            hostname: "lama.netbird".into(),
            port: 22,
            route: Some(RouteInfo {
                iface: "netbird0".into(),
                direct: true,
            }),
        }
    }

    #[test]
    fn disabled_never_matches() {
        let cfg = SshSecrets {
            enabled: false,
            ifaces: vec!["netbird0".into()],
            ..Default::default()
        };
        assert!(match_policy(&cfg, &netbird_target()).is_none());
    }

    #[test]
    fn enabled_without_filters_fails_closed() {
        let cfg = SshSecrets {
            enabled: true,
            ..Default::default()
        };
        assert!(match_policy(&cfg, &netbird_target()).is_none());
    }

    #[test]
    fn explicit_wildcard_host_matches_all() {
        let cfg = SshSecrets {
            enabled: true,
            hosts: vec!["*".into()],
            ..Default::default()
        };
        assert_eq!(
            match_policy(&cfg, &netbird_target()),
            Some(Policy::default())
        );
    }

    #[test]
    fn interface_rule_rejects_exit_node_when_direct() {
        let cfg = SshSecrets {
            enabled: true,
            ifaces: vec!["netbird0".into()],
            ..Default::default()
        };
        let exit_target = Target {
            alias: "public.example".into(),
            hostname: "public.example".into(),
            port: 22,
            route: Some(RouteInfo {
                iface: "netbird0".into(),
                direct: false,
            }),
        };
        assert!(match_policy(&cfg, &exit_target).is_none());
        assert!(match_policy(&cfg, &netbird_target()).is_some());
    }

    #[test]
    fn combined_iface_and_host_rule_applies_scope() {
        let cfg = SshSecrets {
            enabled: true,
            rules: vec![SshSecretRule {
                iface: Some("netbird0".into()),
                host: Some("*.netbird".into()),
                direct: true,
                store: Some("work".into()),
                allow: vec!["gh-*".into()],
            }],
            ..Default::default()
        };
        let policy = match_policy(&cfg, &netbird_target()).expect("should match");
        assert_eq!(policy.store.as_deref(), Some("work"));
        assert_eq!(policy.allow, vec!["gh-*".to_string()]);
    }
}
