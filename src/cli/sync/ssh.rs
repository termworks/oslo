//! Running `oslo sync --stdio [--pair]` on a remote peer over SSH.

use std::process::{Command, Stdio};

fn build_ssh(
    peer: &oslo_base::mesh::PeerSpec,
    timeout_ms: u64,
    trusted: &[String],
) -> Result<(Command, String), String> {
    let port = peer.port.unwrap_or(22);
    oslo_base::mesh::cidr::verify_host_trusted(&peer.host, port, trusted)?;

    let custom_ssh = std::env::var("OSLO_SSH")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let how = custom_ssh.clone().unwrap_or_else(|| "ssh".to_string());
    let mut words = how.split_whitespace();
    let program = words.next().unwrap_or("ssh").to_string();

    let mut command = Command::new(&program);
    command.args(words);
    if custom_ssh.is_none() {
        let secs = (timeout_ms.div_ceil(1000)).max(1);
        command
            .arg("-o")
            .arg("BatchMode=yes")
            .arg("-o")
            .arg(format!("ConnectTimeout={secs}"));
        if let Some(port) = peer.port {
            command.arg("-p").arg(port.to_string());
        }
        if let Some(key) = &peer.key {
            let expanded = if let Some(rest) = key.strip_prefix("~/") {
                std::env::var("HOME")
                    .map(|h| format!("{h}/{rest}"))
                    .unwrap_or_else(|_| key.clone())
            } else {
                key.clone()
            };
            command.arg("-i").arg(expanded);
        }
    }

    let remote_bin = peer
        .bin
        .clone()
        .or_else(|| std::env::var("OSLO_SSH_REMOTE_BIN").ok())
        .unwrap_or_else(|| "oslo".to_string());

    command.arg(peer.ssh_destination()).arg(remote_bin);
    Ok((command, program))
}

/// Spawn `ssh <peer> oslo sync --stdio --pair [--relay]` for mutual Ed25519 pairing.
pub fn spawn_pair(
    peer: &oslo_base::mesh::PeerSpec,
    timeout_ms: u64,
    trusted: &[String],
) -> Result<std::process::Child, String> {
    let (mut command, program) = build_ssh(peer, timeout_ms, trusted)?;
    command.arg("sync").arg("--stdio").arg("--pair");
    if peer.role == oslo_base::mesh::PeerRole::Relay {
        command.arg("--relay");
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("cannot run {program} for {}: {e}", peer.host))
}

/// Spawn `ssh <peer> oslo sync --stdio ...` with piped stdin/stdout and inherited stderr.
pub fn spawn_stdio(
    peer: &oslo_base::mesh::PeerSpec,
    timeout_ms: u64,
    trusted: &[String],
    profile: &str,
    scopes: &[String],
) -> Result<std::process::Child, String> {
    let (mut command, program) = build_ssh(peer, timeout_ms, trusted)?;
    command
        .arg("sync")
        .arg("--stdio")
        .arg("--profile")
        .arg(profile);
    if peer.role == oslo_base::mesh::PeerRole::Relay {
        command.arg("--relay");
    }
    for scope in scopes {
        command.arg("--only").arg(scope);
    }

    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("cannot run {program} for {}: {e}", peer.name))
}
