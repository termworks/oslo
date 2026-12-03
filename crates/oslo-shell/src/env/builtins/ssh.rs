//! `ssh` — transparent secret forwarding when both sides run oslo.

mod parse;
mod route;

use crate::env::origin_now;
use crate::env::scope::Environment;
use oslo_base::error::Result;
use oslo_base::feature;
use oslo_base::secrets::agent::{AgentGuard, remote_socket_path};
use oslo_base::secrets::remote::ENV_SOCK;

/// `ssh [OPTIONS] DESTINATION [COMMAND...]`
pub fn builtin_ssh(env: &mut Environment, args: &[String]) -> Result<i32> {
    let Some(program) = super::spawn::resolve_program("ssh") else {
        eprintln!("{}ssh: command not found", origin_now());
        return Ok(super::spawn::NOT_FOUND);
    };

    if !env.interactive() || !feature::on(feature::at::SSH) {
        return super::spawn::run_external(&program, args, "ssh");
    }

    let settings = oslo_ui::settings::current();
    if !settings.ssh.secrets.enabled {
        return super::spawn::run_external(&program, args, "ssh");
    }

    let parsed = parse::parse(args);
    if parsed.passthrough {
        return super::spawn::run_external(&program, args, "ssh");
    }

    let target = route::resolve(
        &program,
        &parsed.options,
        &parsed.destination,
        &parsed.host_alias,
    );
    let Some(policy) = route::match_policy(&settings.ssh.secrets, &target) else {
        return super::spawn::run_external(&program, args, "ssh");
    };

    let Ok(agent) = AgentGuard::start(policy) else {
        return super::spawn::run_external(&program, args, "ssh");
    };
    let Ok(remote_sock) = remote_socket_path() else {
        return super::spawn::run_external(&program, args, "ssh");
    };

    let mut argv = Vec::with_capacity(args.len() + 6);
    argv.push(args[0].clone());
    argv.extend(parsed.options.iter().cloned());
    argv.push("-R".to_string());
    argv.push(format!("{remote_sock}:{}", agent.path().display()));

    if parsed.remote_cmd.is_empty()
        && !parsed.has_tty_flag
        && !parsed.has_no_tty_flag
        && nix::unistd::isatty(0).unwrap_or(false)
    {
        argv.push("-t".to_string());
    }

    argv.push(parsed.destination.clone());
    argv.push(remote_wrapper(&remote_sock, &parsed.remote_cmd));

    super::spawn::run_external(&program, &argv, "ssh")
}

fn remote_wrapper(remote_sock: &str, remote_cmd: &[String]) -> String {
    if remote_cmd.is_empty() {
        format!(
            "env {ENV_SOCK}={remote_sock} /bin/sh -c \
             'trap \"rm -f {remote_sock}\" HUP INT TERM; \
              \"${{SHELL:-/bin/sh}}\" -l; _s=$?; rm -f {remote_sock}; exit $_s'"
        )
    } else {
        let joined = remote_cmd.join(" ");
        let quoted = single_quote(&joined);
        format!(
            "env {ENV_SOCK}={remote_sock} /bin/sh -c \
             'trap \"rm -f {remote_sock}\" HUP INT TERM; \
              \"${{SHELL:-/bin/sh}}\" -c \"$1\"; _s=$?; rm -f {remote_sock}; exit $_s' \
             _ {quoted}"
        )
    }
}

fn single_quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for ch in text.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}
