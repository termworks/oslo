//! `oslo sync trust`, `oslo sync untrust`, and `oslo sync status` subcommands.

use super::handshake::run_pair_initiator;
use super::lock::{PeerState, SyncLock};
use super::{fail, print_help, ssh};
use oslo_base::mesh::{MeshConfig, PeerRole, PeerSpec};
use std::io::{BufReader, BufWriter};

pub(crate) fn run_trust(args: &[String]) -> i32 {
    let mut relay = false;
    let mut all_pending = false;
    let mut alias = String::new();
    let mut user = String::new();
    let mut key = String::new();
    let mut bin = String::new();
    let mut port: Option<u16> = None;
    let mut target = String::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                return 0;
            }
            "--relay" => relay = true,
            "--all" => all_pending = true,
            "--name" => {
                i += 1;
                alias = args.get(i).cloned().unwrap_or_default();
            }
            "--user" => {
                i += 1;
                user = args.get(i).cloned().unwrap_or_default();
            }
            "--port" => {
                i += 1;
                port = args.get(i).and_then(|s| s.parse::<u16>().ok());
            }
            "--key" => {
                i += 1;
                key = args.get(i).cloned().unwrap_or_default();
            }
            "--bin" => {
                i += 1;
                bin = args.get(i).cloned().unwrap_or_default();
            }
            flag if flag.starts_with('-') => return fail(&format!("{flag:?}: unknown option")),
            word if target.is_empty() => target = word.to_string(),
            word => return fail(&format!("{word:?}: unexpected argument")),
        }
        i += 1;
    }

    let (cfg, _lua_guard) = oslo_runtime::lua::api::sync::load_config();
    let mut lk = match SyncLock::load(None) {
        Ok(l) => l,
        Err(e) => return fail(&e),
    };

    if all_pending {
        let promoted = match lk.promote_all_pending() {
            Ok(p) => p,
            Err(e) => return fail(&e),
        };
        if let Err(e) = lk.save() {
            return fail(&e);
        }
        if promoted.is_empty() {
            println!("no pending peers to approve");
        } else {
            for p in promoted {
                println!("trusted {} ({}) [{}]", p.name, p.node_id, p.role.as_str());
            }
        }
        return 0;
    }

    if target.is_empty() {
        eprintln!("oslo sync: usage: oslo sync trust <host|pending> [--relay] | --all");
        return 2;
    }

    if let Some(existing) = lk.find_peer(&target)
        && existing.state == PeerState::Pending
        && !relay
        && user.is_empty()
        && port.is_none()
        && key.is_empty()
        && bin.is_empty()
        && !target.contains('@')
    {
        let p = match lk.promote_pending(&target) {
            Ok(p) => p,
            Err(e) => return fail(&e),
        };
        if let Err(e) = lk.save() {
            return fail(&e);
        }
        println!("trusted {} ({}) [{}]", p.name, p.node_id, p.role.as_str());
        return 0;
    }

    let mut spec = PeerSpec::from_target(&target);
    if !alias.is_empty() {
        spec.name = alias;
    }
    if !user.is_empty() {
        spec.user = Some(user);
    }
    if let Some(p) = port {
        spec.port = Some(p);
    }
    if !key.is_empty() {
        spec.key = Some(key);
    }
    if !bin.is_empty() {
        spec.bin = Some(bin);
    }
    if relay {
        spec.role = PeerRole::Relay;
    }

    let mut child = match ssh::spawn_pair(&spec, cfg.timeout_ms(), &cfg.trusted) {
        Ok(c) => c,
        Err(e) => return fail(&e),
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => return fail("missing stdout pipe from ssh"),
    };
    let stdin = match child.stdin.take() {
        Some(s) => s,
        None => return fail("missing stdin pipe to ssh"),
    };
    let mut reader = BufReader::new(stdout);
    let mut writer = BufWriter::new(stdin);
    let res = run_pair_initiator(&mut reader, &mut writer, &mut lk, &spec, cfg.auto_trust);
    drop(writer);
    drop(reader);
    let status = child.wait();
    match (res, status) {
        (Ok(pinned), Ok(st)) if st.success() => {
            println!(
                "trusted {} ({}) host={} role={}",
                pinned.name,
                pinned.node_id,
                pinned.host,
                pinned.role.as_str()
            );
            0
        }
        (Err(e), _) => fail(&e),
        (Ok(_), Ok(st)) => fail(&format!(
            "remote `oslo sync --stdio --pair` exited {}",
            st.code().unwrap_or(-1)
        )),
        (Ok(_), Err(e)) => fail(&format!("ssh wait failed: {e}")),
    }
}

pub(crate) fn run_untrust(args: &[String]) -> i32 {
    if args.len() != 1 {
        eprintln!("oslo sync: usage: oslo sync untrust <name|node_id>");
        return 2;
    }
    let mut lk = match SyncLock::load(None) {
        Ok(l) => l,
        Err(e) => return fail(&e),
    };
    let p = match lk.untrust_peer(&args[0]) {
        Ok(p) => p,
        Err(e) => return fail(&e),
    };
    if let Err(e) = lk.save() {
        return fail(&e);
    }
    println!("revoked {} ({})", p.name, p.node_id);
    0
}

pub(crate) fn print_status(cfg: &MeshConfig, profile: &str, scopes: &[String]) -> i32 {
    let lk = match SyncLock::load(None) {
        Ok(l) => l,
        Err(e) => return fail(&e),
    };
    let fp = oslo::track::profile::key::read(profile)
        .ok()
        .flatten()
        .map(|k| oslo::track::profile::key::fingerprint(&k))
        .unwrap_or_else(|| "(no key)".to_string());
    println!("identity:    {} ({})", lk.self_id.name, lk.self_id.node_id);
    println!("role:        {}", lk.self_id.role.as_str());
    println!("lockfile:    {}", lk.lock_path().display());
    println!("profile:     {profile} ({fp})");
    println!("scopes:      {}", scopes.join(", "));
    println!("auto_trust:  {}", cfg.auto_trust);
    if !cfg.trusted.is_empty() {
        println!("trusted_net: {}", cfg.trusted.join(", "));
    }
    let peers = lk.sorted_peers();
    println!("peers:       {}", peers.len());
    for p in peers {
        let mut extra = String::new();
        if p.state == PeerState::Pending && !p.vouched_by.is_empty() {
            extra.push_str(&format!(" vouched_by={}", p.vouched_by.join(",")));
        }
        if !p.revoked_by.is_empty() {
            extra.push_str(&format!(" WARNING:revoked_by={}", p.revoked_by.join(",")));
        }
        let host = if p.host.is_empty() { "-" } else { &p.host };
        println!(
            "  {:<12} {:<16} {:<8} {:<6} {}{}",
            p.name,
            p.node_id,
            p.state.as_str(),
            p.role.as_str(),
            host,
            extra
        );
    }
    0
}
