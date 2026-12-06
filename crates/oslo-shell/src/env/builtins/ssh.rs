//! `ssh` — transparent secret forwarding when both sides run oslo.

mod parse;
mod route;

use crate::env::origin_now;
use crate::env::scope::Environment;
use oslo_base::error::Result;
use oslo_base::feature;
use oslo_base::hooks;
use oslo_base::secrets::agent::{AgentGuard, Policy, remote_socket_path};
use oslo_base::secrets::dynamic::DynamicSecret;
use oslo_base::secrets::remote::ENV_SOCK;
use oslo_base::secrets::{Zeroizing, name as secret_name};
use oslo_base::value::Value;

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
    let Some(mut policy) = route::match_policy(&settings.ssh.secrets, &target) else {
        return super::spawn::run_external(&program, args, "ssh");
    };

    apply_ssh_dynamic_hook(&mut policy, &target, &parsed.destination);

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

    oslo_ui::edit::events::Tracker::emit_raw("env", "{\"action\":\"ssh\",\"secrets\":true}");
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

fn apply_ssh_dynamic_hook(policy: &mut Policy, target: &route::Target, destination: &str) {
    if !hooks::watched(hooks::at::SSH_SECRETS) {
        return;
    }
    let iface_val = target
        .route
        .as_ref()
        .map(|r| Value::str(&r.iface))
        .unwrap_or(Value::Nil);
    let direct_val = target
        .route
        .as_ref()
        .map(|r| Value::Bool(r.direct))
        .unwrap_or(Value::Bool(false));
    let ctx = hooks::fields(&[
        ("alias", Value::str(&target.alias)),
        ("hostname", Value::str(&target.hostname)),
        ("destination", Value::str(destination)),
        ("port", Value::int(target.port as i64)),
        ("iface", iface_val),
        ("direct", direct_val),
    ]);
    let Some(answer) = hooks::answer_hook_with(hooks::at::SSH_SECRETS, vec![ctx]) else {
        return;
    };
    let Value::Table(tbl) = answer else {
        oslo_base::messages::error(
            "on-ssh-secrets hook",
            format!(
                "expected a table of dynamic secrets, got {}",
                answer.type_name()
            ),
        );
        return;
    };
    for (k, v) in tbl.borrow().pairs() {
        let Value::Str(name) = k else {
            continue;
        };
        if let Err(e) = secret_name::check(&name) {
            oslo_base::messages::error("on-ssh-secrets hook", e);
            continue;
        }
        match v {
            Value::Bool(false) => {
                policy.overrides.insert(name.to_string(), None);
            }
            Value::Str(val) => {
                policy.overrides.insert(
                    name.to_string(),
                    Some(DynamicSecret::Value(Zeroizing::new(
                        val.as_bytes().to_vec(),
                    ))),
                );
            }
            Value::Table(cmd) => {
                let argv: Vec<String> = cmd
                    .borrow()
                    .sequence()
                    .iter()
                    .filter_map(|w| match w {
                        Value::Str(s) => Some(s.to_string()),
                        _ => None,
                    })
                    .collect();
                if argv.is_empty() || argv[0].is_empty() {
                    oslo_base::messages::error(
                        "on-ssh-secrets hook",
                        format!("{name}: command list must not be empty"),
                    );
                    continue;
                }
                policy
                    .overrides
                    .insert(name.to_string(), Some(DynamicSecret::Command(argv)));
            }
            other => {
                oslo_base::messages::error(
                    "on-ssh-secrets hook",
                    format!(
                        "{name}: expected command list, string, or false, got {}",
                        other.type_name()
                    ),
                );
            }
        }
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
