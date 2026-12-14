//! `oslo sync` — two-way full-mesh sync over `tw-sync/2` with per-tool `sync.lock` & signed roster.

pub(crate) mod engine;
pub(crate) mod handshake;
pub(crate) mod lock;
pub(crate) mod part;
mod reconcile;
pub(crate) mod roster;
mod ssh;
pub(crate) mod store;
mod trust_cmd;
pub(crate) mod wire;

use engine::{Direction, run_initiator, run_responder};
use lock::{PeerState, SyncLock};
use oslo_base::mesh::{MeshConfig, PeerRole, PeerSpec, cidr};
use std::io::{BufReader, BufWriter};
use store::{NodeStore, default_scopes, valid_scope};
use trust_cmd::{print_status, run_trust, run_untrust};

struct CliArgs {
    peers: Vec<String>,
    positional_peer: bool,
    profile: Option<String>,
    only: Vec<String>,
    direction: Direction,
    dry_run: bool,
    status: bool,
    stdio: bool,
    pair: bool,
    relay: bool,
    help: bool,
}

fn parse_args(args: &[String]) -> Result<CliArgs, String> {
    let mut out = CliArgs {
        peers: Vec::new(),
        positional_peer: false,
        profile: None,
        only: Vec::new(),
        direction: Direction::Both,
        dry_run: false,
        status: false,
        stdio: false,
        pair: false,
        relay: false,
        help: false,
    };

    let mut i = 0;
    while i < args.len() {
        let word = args[i].as_str();
        match word {
            "-h" | "--help" => {
                out.help = true;
                return Ok(out);
            }
            "-n" | "--dry-run" => out.dry_run = true,
            "--status" => out.status = true,
            "--stdio" => out.stdio = true,
            "--pair" => out.pair = true,
            "--relay" => out.relay = true,
            "--pull" => out.direction = Direction::Pull,
            "--push" => out.direction = Direction::Push,
            "-p" | "--peer" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or("--peer requires a peer name or node_id")?;
                out.peers.push(val.clone());
            }
            flag if flag.starts_with("--peer=") => out.peers.push(flag[7..].to_string()),
            "--only" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or("--only requires scope(s): history, macros, secrets, marks")?;
                push_scopes(&mut out.only, val)?;
            }
            flag if flag.starts_with("--only=") => push_scopes(&mut out.only, &flag[7..])?,
            "--profile" => {
                i += 1;
                let val = args.get(i).ok_or("--profile requires a profile name")?;
                out.profile = Some(val.clone());
            }
            flag if flag.starts_with("--profile=") => out.profile = Some(flag[10..].to_string()),
            flag if flag.starts_with('-') => return Err(format!("{flag:?}: unknown option")),
            word if out.peers.is_empty() => {
                out.peers.push(word.to_string());
                out.positional_peer = true;
            }
            word if out.profile.is_none() => out.profile = Some(word.to_string()),
            word => return Err(format!("{word:?}: unexpected positional argument")),
        }
        i += 1;
    }
    Ok(out)
}

fn push_scopes(into: &mut Vec<String>, raw: &str) -> Result<(), String> {
    for part in raw.split(',') {
        let norm = match part.trim() {
            "history" => "history",
            "macros" | "macro" => "macros",
            "secrets" | "secret" => "secrets",
            "marks" | "mark" => "marks",
            other => return Err(format!("{other:?}: no such part")),
        };
        if !valid_scope(norm) {
            return Err(format!("{norm:?}: scope not enabled in this build"));
        }
        if !into.iter().any(|s| s == norm) {
            into.push(norm.to_string());
        }
    }
    Ok(())
}

pub(crate) fn print_help() {
    println!(
        "USAGE\n  \
         oslo sync [OPTIONS]\n  \
         oslo sync trust <HOST|PENDING> [--relay] [--name ALIAS] [--user U] [--port P] [--key K]\n  \
         oslo sync trust --all\n  \
         oslo sync untrust <NAME|NODE_ID>\n  \
         oslo sync status\n  \
         oslo profile sync [USER@HOST] [PROFILE] [OPTIONS]\n\n\
         OPTIONS\n  \
         -p, --peer <NAME|NODE_ID>  sync with specific trusted peer(s)\n  \
         --only <SCOPES>            scopes: history,macros,secrets,marks\n  \
         --profile <NAME>           profile name (default: current profile)\n  \
         --pull                     pull remote changes only\n  \
         --push                     push local changes only\n  \
         -n, --dry-run              reconcile and show diff without writing\n  \
         --status                   show identity and lockfile peers\n  \
         --stdio [--pair] [--relay] run tw-sync/2 responder on stdin/stdout"
    );
}

fn run_knot_pipe_env() -> i32 {
    use std::os::fd::FromRawFd;

    let side = std::env::var("KNOT_SIDE").unwrap_or_default();
    let fd_str = std::env::var("KNOT_PIPE_FD").ok();
    let scopes_env = std::env::var("KNOT_SCOPES").unwrap_or_default();
    let dir_env = std::env::var("KNOT_DIRECTION").unwrap_or_default();
    let dry_run = std::env::var("KNOT_DRY_RUN").as_deref() == Ok("1");
    let self_role = std::env::var("KNOT_SELF_ROLE").unwrap_or_default();
    let peer_name = std::env::var("KNOT_PEER_NAME").unwrap_or_default();

    // Clear KNOT_* markers so any child processes never inherit pipe mode.
    unsafe {
        std::env::remove_var("KNOT_PROTO");
        std::env::remove_var("KNOT_PIPE_FD");
        std::env::remove_var("KNOT_SIDE");
    }

    let (cfg, _lua_guard) = oslo_runtime::lua::api::sync::load_config();
    let profile = oslo::track::profile::current();
    let mut only_vec = Vec::new();
    if !scopes_env.trim().is_empty() && push_scopes(&mut only_vec, scopes_env.trim()).is_err() {
        return fail("invalid KNOT_SCOPES");
    }
    let scopes = resolve_scopes(&only_vec, &cfg);

    let mut lk = match SyncLock::load(None) {
        Ok(l) => l,
        Err(e) => return fail(&e),
    };
    if self_role == "relay" {
        lk.self_id.role = PeerRole::Relay;
    }
    let node = match NodeStore::from_env(lk.self_id.role, profile) {
        Ok(n) => n,
        Err(e) => return fail(&e),
    };

    let direction = match dir_env.trim() {
        "pull" => Direction::Pull,
        "push" => Direction::Push,
        _ => Direction::Both,
    };

    if let Some(fd_raw) = fd_str.and_then(|s| s.trim().parse::<i32>().ok()) {
        if fd_raw < 3 {
            return fail("invalid KNOT_PIPE_FD");
        }
        let rd_file = unsafe { std::fs::File::from_raw_fd(fd_raw) };
        let wr_file = match rd_file.try_clone() {
            Ok(f) => f,
            Err(e) => return fail(&format!("clone KNOT_PIPE_FD failed: {e}")),
        };
        let mut reader = BufReader::new(rd_file);
        let mut writer = BufWriter::new(wr_file);
        return run_knot_pipe_io(
            &side,
            &mut reader,
            &mut writer,
            &node,
            &mut lk,
            &scopes,
            direction,
            dry_run,
            &peer_name,
        );
    }

    let mut reader = BufReader::new(std::io::stdin());
    let mut writer = BufWriter::new(std::io::stdout());
    run_knot_pipe_io(
        &side,
        &mut reader,
        &mut writer,
        &node,
        &mut lk,
        &scopes,
        direction,
        dry_run,
        &peer_name,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_knot_pipe_io<R: std::io::BufRead, W: std::io::Write>(
    side: &str,
    reader: &mut R,
    writer: &mut W,
    node: &NodeStore,
    lk: &mut SyncLock,
    scopes: &[String],
    direction: Direction,
    dry_run: bool,
    peer_name: &str,
) -> i32 {
    if side == "client" {
        match run_initiator(
            reader, writer, node, lk, None, scopes, direction, dry_run, true, false,
        ) {
            Ok(outcome) => {
                let label = if peer_name.is_empty() {
                    outcome.remote_peer.as_str()
                } else {
                    peer_name
                };
                println!(
                    "oslo sync {}: pulled {}, pushed {}",
                    label,
                    outcome.pulled_total(),
                    outcome.pushed_total()
                );
                0
            }
            Err(e) => fail(&e),
        }
    } else {
        match run_responder(reader, writer, node, lk, scopes, true, false, false) {
            Ok(()) => 0,
            Err(e) => fail(&e),
        }
    }
}

/// Entry point for `oslo sync` and `oslo profile sync`.
pub(crate) fn run(args: &[String]) -> i32 {
    // Ignore SIGPIPE so a remote that closes stdin/stdout early yields a clean error instead of dying silently.
    unsafe {
        let _ = nix::sys::signal::signal(
            nix::sys::signal::Signal::SIGPIPE,
            nix::sys::signal::SigHandler::SigIgn,
        );
    }
    if std::env::var("KNOT_PROTO").as_deref() == Ok("knot-pipe/1") {
        return run_knot_pipe_env();
    }
    if let Some(sub) = args.first().map(String::as_str) {
        match sub {
            "trust" => return run_trust(&args[1..]),
            "untrust" => return run_untrust(&args[1..]),
            "status" => return run_status(&args[1..]),
            _ => {}
        }
    }

    let parsed = match parse_args(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("oslo sync: {e}");
            return 2;
        }
    };
    if parsed.help {
        print_help();
        return 0;
    }

    let (cfg, _lua_guard) = oslo_runtime::lua::api::sync::load_config();
    let profile = parsed.profile.unwrap_or_else(oslo::track::profile::current);
    let scopes = resolve_scopes(&parsed.only, &cfg);

    if parsed.stdio {
        return run_stdio(&cfg, &profile, &scopes, parsed.pair, parsed.relay);
    }
    if parsed.status {
        return print_status(&cfg, &profile, &scopes);
    }

    let mut lk = match SyncLock::load(None) {
        Ok(l) => l,
        Err(e) => return fail(&e),
    };

    let targets = match resolve_targets(&parsed.peers, parsed.positional_peer, &lk) {
        Ok(t) => t,
        Err(e) => return fail(&e),
    };
    if targets.is_empty() {
        return fail("no trusted peers in sync.lock — run `oslo sync trust <host>` first");
    }

    let node = match NodeStore::from_env(lk.self_id.role, profile) {
        Ok(n) => n,
        Err(e) => return fail(&e),
    };

    let mut succeeded = 0usize;
    let mut failed = 0usize;

    for (peer, allow_profile_match) in &targets {
        match sync_one_peer(
            &node,
            &mut lk,
            peer,
            &cfg,
            &scopes,
            parsed.direction,
            parsed.dry_run,
            *allow_profile_match,
        ) {
            Ok(outcome) => {
                succeeded += 1;
                let pulled = outcome.pulled_total();
                let pushed = outcome.pushed_total();
                let role_tag = if outcome.remote_role == PeerRole::Relay {
                    " [relay]"
                } else {
                    ""
                };
                println!("sync {} ({}{})", peer.name, outcome.remote_peer, role_tag);
                for sc in &outcome.scopes {
                    if sc.pulled_total() == 0 && sc.pushed_total() == 0 {
                        println!("{:<9} unchanged {}", sc.scope, sc.unchanged);
                    } else {
                        println!(
                            "{:<9} here +{} ~{} -{}   there +{} ~{} -{}   unchanged {}",
                            sc.scope,
                            sc.pulled_added,
                            sc.pulled_updated,
                            sc.pulled_deleted,
                            sc.pushed_added,
                            sc.pushed_updated,
                            sc.pushed_deleted,
                            sc.unchanged,
                        );
                    }
                }
                if parsed.dry_run {
                    println!("dry run — nothing was written on either side");
                }
                oslo_runtime::lua::api::sync::fire_on_sync(
                    &peer.name,
                    &peer.host,
                    true,
                    parsed.dry_run,
                    pulled,
                    pushed,
                    None,
                );
            }
            Err(e) => {
                failed += 1;
                eprintln!("oslo sync: {} ({}): {e}", peer.name, peer.host);
                oslo_runtime::lua::api::sync::fire_on_sync(
                    &peer.name,
                    &peer.host,
                    false,
                    parsed.dry_run,
                    0,
                    0,
                    Some(&e),
                );
            }
        }
    }

    if succeeded == 0 && failed > 0 { 1 } else { 0 }
}

/// Backward-compatible entry called by `oslo profile sync`.
pub(crate) fn here(args: &[String]) -> i32 {
    run(args)
}

fn run_status(args: &[String]) -> i32 {
    let parsed = match parse_args(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("oslo sync: {e}");
            return 2;
        }
    };
    let (cfg, _lua_guard) = oslo_runtime::lua::api::sync::load_config();
    let profile = parsed.profile.unwrap_or_else(oslo::track::profile::current);
    let scopes = resolve_scopes(&parsed.only, &cfg);
    print_status(&cfg, &profile, &scopes)
}

fn resolve_scopes(cli_only: &[String], cfg: &MeshConfig) -> Vec<String> {
    if !cli_only.is_empty() {
        return cli_only.to_vec();
    }
    if !cfg.only.is_empty() {
        let valid: Vec<String> = cfg
            .only
            .iter()
            .filter(|s| valid_scope(s))
            .cloned()
            .collect();
        if !valid.is_empty() {
            return valid;
        }
    }
    default_scopes()
}

fn resolve_targets(
    cli_peers: &[String],
    positional: bool,
    lk: &SyncLock,
) -> Result<Vec<(PeerSpec, bool)>, String> {
    if !cli_peers.is_empty() {
        let mut out = Vec::with_capacity(cli_peers.len());
        for wanted in cli_peers {
            if let Some(p) = lk.find_peer(wanted) {
                if p.state != PeerState::Trusted {
                    return Err(format!(
                        "peer {} ({}) is {} — approve with `oslo sync trust {}`",
                        p.name,
                        p.node_id,
                        p.state.as_str(),
                        p.name
                    ));
                }
                if p.host.is_empty() {
                    return Err(format!(
                        "peer {} ({}) has no SSH host — pair with `oslo sync trust <host>`",
                        p.name, p.node_id
                    ));
                }
                out.push((p.to_peer_spec(), false));
            } else if positional {
                out.push((PeerSpec::from_target(wanted), true));
            } else {
                return Err(format!(
                    "unknown peer {wanted:?} — run `oslo sync trust {wanted}` first"
                ));
            }
        }
        return Ok(out);
    }

    Ok(lk
        .trusted_peers()
        .into_iter()
        .filter(|p| !p.host.is_empty())
        .map(|p| (p.to_peer_spec(), false))
        .collect())
}

#[allow(clippy::too_many_arguments)]
fn sync_one_peer(
    node: &NodeStore,
    lk: &mut SyncLock,
    peer: &PeerSpec,
    cfg: &MeshConfig,
    scopes: &[String],
    direction: Direction,
    dry_run: bool,
    allow_profile_match: bool,
) -> Result<engine::SessionOutcome, String> {
    let mut child = ssh::spawn_stdio(peer, cfg.timeout_ms(), &cfg.trusted, &node.profile, scopes)?;
    let stdout = child.stdout.take().ok_or("missing stdout pipe from ssh")?;
    let stdin = child.stdin.take().ok_or("missing stdin pipe to ssh")?;
    let mut reader = BufReader::new(stdout);
    let mut writer = BufWriter::new(stdin);

    let result = run_initiator(
        &mut reader,
        &mut writer,
        node,
        lk,
        Some(peer),
        scopes,
        direction,
        dry_run,
        cfg.auto_trust,
        allow_profile_match,
    );
    drop(writer);
    drop(reader);
    let status = child.wait().map_err(|e| format!("ssh wait failed: {e}"))?;
    match result {
        Ok(outcome) if status.success() => Ok(outcome),
        Ok(_) => Err(format!(
            "remote `oslo sync --stdio` exited {}",
            status.code().unwrap_or(-1)
        )),
        Err(e) => Err(e),
    }
}

fn run_stdio(
    cfg: &MeshConfig,
    profile: &str,
    scopes: &[String],
    allow_pair: bool,
    force_relay: bool,
) -> i32 {
    if let Err(e) = cidr::verify_ssh_client_trusted(&cfg.trusted) {
        let mut out = BufWriter::new(std::io::stdout());
        let _ = wire::write_frame(&mut out, &serde_json::json!({ "t": "error", "msg": e }));
        return fail(&e);
    }
    let mut lk = match SyncLock::load(None) {
        Ok(l) => l,
        Err(e) => return fail(&e),
    };
    if force_relay {
        lk.self_id.role = PeerRole::Relay;
    }
    let node = match NodeStore::from_env(lk.self_id.role, profile.to_string()) {
        Ok(n) => n,
        Err(e) => return fail(&e),
    };
    let mut reader = BufReader::new(std::io::stdin());
    let mut writer = BufWriter::new(std::io::stdout());
    match run_responder(
        &mut reader,
        &mut writer,
        &node,
        &mut lk,
        scopes,
        cfg.auto_trust,
        allow_pair,
        false,
    ) {
        Ok(()) => 0,
        Err(e) => fail(&e),
    }
}

pub(crate) fn fail(message: &str) -> i32 {
    eprintln!("oslo sync: {message}");
    1
}
