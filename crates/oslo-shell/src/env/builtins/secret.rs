//! `secret` — session-local dynamic and temporary RAM-only secrets.

use crate::env::scope::Environment;
use oslo_base::error::Result;
use oslo_base::secrets::{self, Store, Zeroizing};
use std::io::{IsTerminal, Read, Write};

const USAGE: &str = "\
Usage:
  secret temp <name>                  store a RAM-only secret (masked prompt or stdin)
  secret bind <name> -- <cmd> [args]  bind a lazy command secret (runs on demand)
  secret unbind [<name>... | --all]   remove one or more dynamic secrets, or clear all
  secret get <name>                   print a secret value (dynamic, store, or forwarded)
  secret list                         list active dynamic secret names";

/// `secret <temp|bind|unbind|get|list>`
pub fn builtin_secret(env: &mut Environment, args: &[String]) -> Result<i32> {
    let operands = &args[1..];
    match operands.first().map(String::as_str) {
        None | Some("list" | "ls") => Ok(list_dynamic(&operands[operands.len().min(1)..])),
        Some("--help" | "-h" | "help") => {
            println!("{USAGE}");
            Ok(0)
        }
        Some("temp" | "inject") => Ok(temp(env, &operands[1..])),
        Some("bind") => Ok(bind(env, &operands[1..])),
        Some("unbind") => Ok(unbind(&operands[1..])),
        Some("clear") => {
            if !operands[1..].is_empty() {
                return Ok(fail("secret clear: unexpected arguments"));
            }
            secrets::dynamic::clear();
            Ok(0)
        }
        Some("get") => Ok(get(&operands[1..])),
        Some(other) => Ok(fail(&format!(
            "secret: unknown subcommand `{other}` (run `secret --help`)"
        ))),
    }
}

fn temp(env: &mut Environment, args: &[String]) -> i32 {
    let [name] = args else {
        return fail("secret temp: usage: secret temp <name>");
    };
    if let Err(e) = secrets::name::check(name) {
        return fail(&format!("secret temp: {e}"));
    }

    let mut value = if std::io::stdin().is_terminal() {
        let asked = oslo_ui::ask::input(&oslo_ui::ask::Input {
            prompt: format!("{name}: "),
            password: true,
            required: true,
            ..Default::default()
        });
        match asked {
            oslo_ui::ask::Answer::Given(typed) => Zeroizing::new(typed.into_bytes()),
            oslo_ui::ask::Answer::Cancelled => return 1,
            oslo_ui::ask::Answer::NoTerminal => {
                return fail("secret temp: nothing to read the value from");
            }
        }
    } else {
        match read_stream(std::io::stdin().lock()) {
            Ok(bytes) => bytes,
            Err(e) => return fail(&format!("secret temp: {e}")),
        }
    };

    if value.is_empty() {
        return fail("secret temp: empty value");
    }

    crate::env::scope::sensitive::note(&value);
    let raw = std::mem::take(&mut *value);
    if let Err(e) = secrets::dynamic::inject(name, raw) {
        return fail(&format!("secret temp: {e}"));
    }
    expose_local_session(env);
    0
}

fn bind(env: &mut Environment, args: &[String]) -> i32 {
    let Some((name, mut rest)) = args.split_first() else {
        return fail("secret bind: usage: secret bind <name> -- <cmd> [args...]");
    };
    if let Err(e) = secrets::name::check(name) {
        return fail(&format!("secret bind: {e}"));
    }
    if rest.first().map(String::as_str) == Some("--") {
        rest = &rest[1..];
    }
    if rest.is_empty() || rest[0].is_empty() {
        return fail("secret bind: missing command after name");
    }
    if let Err(e) = secrets::dynamic::bind(name, rest.to_vec()) {
        return fail(&format!("secret bind: {e}"));
    }
    expose_local_session(env);
    0
}

fn unbind(args: &[String]) -> i32 {
    if args.is_empty() || (args.len() == 1 && args[0] == "--all") {
        secrets::dynamic::clear();
        return 0;
    }
    let mut status = 0;
    for name in args {
        if !secrets::dynamic::unbind(name) {
            eprintln!("secret unbind: no dynamic secret named `{name}`");
            status = 1;
        }
    }
    status
}

fn list_dynamic(args: &[String]) -> i32 {
    if !args.is_empty() {
        return fail("secret list: unexpected arguments");
    }
    for name in secrets::dynamic::names() {
        println!("{}", secrets::name::shown(&name));
    }
    0
}

fn get(args: &[String]) -> i32 {
    let [name] = args else {
        return fail("secret get: usage: secret get <name>");
    };
    let store = match Store::selected(None) {
        Ok(s) => s,
        Err(e) => return fail(&format!("secret get: {e}")),
    };
    match store.get(name) {
        Ok(value) => {
            let mut out = std::io::stdout();
            if out.write_all(&value).is_err() || out.flush().is_err() {
                return fail("secret get: cannot write value");
            }
            0
        }
        Err(e) => fail(&format!("secret get: {e}")),
    }
}

/// Start the local session agent and export `$OSLO_SECRET_SOCK` if none is set.
fn expose_local_session(env: &mut Environment) {
    if let Some(existing) = env.get_var(secrets::remote::ENV_SOCK)
        && !existing.is_empty()
    {
        return;
    }
    if let Ok(path) = secrets::agent::ensure_local_session() {
        env.set_var(secrets::remote::ENV_SOCK, &path.to_string_lossy(), true);
    }
}

/// Read up to `secrets::LARGEST` bytes from `reader`, stripping one trailing newline.
fn read_stream<R: Read>(reader: R) -> std::result::Result<Zeroizing<Vec<u8>>, String> {
    let mut value = Zeroizing::new(Vec::with_capacity(256));
    reader
        .take(secrets::LARGEST + 1)
        .read_to_end(&mut value)
        .map_err(|e| format!("cannot read standard input: {e}"))?;
    if value.len() > secrets::LARGEST as usize {
        return Err("value exceeds 16 MiB limit".to_string());
    }
    if value.ends_with(b"\n") {
        value.pop();
        if value.ends_with(b"\r") {
            value.pop();
        }
    }
    Ok(value)
}

fn fail(message: &str) -> i32 {
    eprintln!("{message}");
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn words(list: &[&str]) -> Vec<String> {
        std::iter::once("secret")
            .chain(list.iter().copied())
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn read_stream_trims_single_trailing_newline() {
        let a = read_stream(&b"hunter2\n"[..]).unwrap();
        assert_eq!(&*a, b"hunter2");
        let b = read_stream(&b"hunter2\r\n"[..]).unwrap();
        assert_eq!(&*b, b"hunter2");
        let c = read_stream(&b"line1\nline2\n\n"[..]).unwrap();
        assert_eq!(&*c, b"line1\nline2\n");
    }

    #[test]
    fn bind_list_and_unbind_roundtrip() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        secrets::dynamic::clear();
        secrets::agent::stop_local_session();

        let mut env = Environment::new();
        env.unset_var(secrets::remote::ENV_SOCK);

        assert_eq!(
            builtin_secret(
                &mut env,
                &words(&["bind", "dyn-a", "--", "/bin/sh", "-c", "printf 'val-a'"])
            )
            .unwrap(),
            0
        );
        assert!(env.get_var(secrets::remote::ENV_SOCK).is_some());
        assert_eq!(secrets::dynamic::names(), vec!["dyn-a"]);
        let got = secrets::dynamic::get("dyn-a", Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(&*got, b"val-a");

        assert_eq!(
            builtin_secret(&mut env, &words(&["unbind", "dyn-a"])).unwrap(),
            0
        );
        assert!(secrets::dynamic::names().is_empty());
        assert_eq!(
            builtin_secret(&mut env, &words(&["unbind", "missing"])).unwrap(),
            1
        );

        secrets::agent::stop_local_session();
        secrets::dynamic::clear();
    }

    #[test]
    fn invalid_names_and_usage_fail() {
        let mut env = Environment::new();
        assert_eq!(
            builtin_secret(&mut env, &words(&["temp", "../bad"])).unwrap(),
            1
        );
        assert_eq!(builtin_secret(&mut env, &words(&["temp"])).unwrap(), 1);
        assert_eq!(
            builtin_secret(&mut env, &words(&["bind", "ok", "--"])).unwrap(),
            1
        );
        assert_eq!(builtin_secret(&mut env, &words(&["unknown"])).unwrap(), 1);
    }
}
