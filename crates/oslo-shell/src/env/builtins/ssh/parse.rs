//! OpenSSH command-line argument parser for transparent forwarding.

/// Parsed parts of an `ssh` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSsh {
    pub options: Vec<String>,
    pub destination: String,
    pub host_alias: String,
    pub remote_cmd: Vec<String>,
    pub passthrough: bool,
    pub has_tty_flag: bool,
    pub has_no_tty_flag: bool,
}

/// Parse `args` (with `args[0]` being `"ssh"`).
pub fn parse(args: &[String]) -> ParsedSsh {
    let mut options = Vec::new();
    let mut passthrough = false;
    let mut has_tty_flag = false;
    let mut has_no_tty_flag = false;
    let mut i = 1;

    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            i += 1;
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            break;
        }
        let bytes = arg.as_bytes();
        let mut idx = 1;
        let mut takes_next = false;
        while idx < bytes.len() {
            let flag = bytes[idx] as char;
            match flag {
                'N' | 'f' | 'G' | 'O' | 'V' | 'Q' | 'W' | 's' => passthrough = true,
                't' => has_tty_flag = true,
                'T' => has_no_tty_flag = true,
                _ => {}
            }
            if takes_arg(flag) {
                if idx + 1 == bytes.len() {
                    takes_next = true;
                }
                break;
            }
            idx += 1;
        }
        options.push(arg.clone());
        i += 1;
        if takes_next {
            if let Some(val) = args.get(i) {
                options.push(val.clone());
                i += 1;
            } else {
                passthrough = true;
            }
        }
    }

    let Some(destination) = args.get(i).cloned() else {
        return ParsedSsh {
            options,
            destination: String::new(),
            host_alias: String::new(),
            remote_cmd: Vec::new(),
            passthrough: true,
            has_tty_flag,
            has_no_tty_flag,
        };
    };

    let remote_cmd = args[i + 1..].to_vec();
    let host_alias = extract_host(&destination);

    if has_no_tty_flag && remote_cmd.is_empty() {
        passthrough = true;
    }

    ParsedSsh {
        options,
        destination,
        host_alias,
        remote_cmd,
        passthrough,
        has_tty_flag,
        has_no_tty_flag,
    }
}

fn takes_arg(flag: char) -> bool {
    matches!(
        flag,
        'B' | 'b'
            | 'c'
            | 'D'
            | 'E'
            | 'e'
            | 'F'
            | 'I'
            | 'i'
            | 'J'
            | 'L'
            | 'l'
            | 'm'
            | 'O'
            | 'o'
            | 'P'
            | 'p'
            | 'Q'
            | 'R'
            | 'S'
            | 'W'
            | 'w'
    )
}

fn extract_host(dest: &str) -> String {
    let stripped = dest.strip_prefix("ssh://").unwrap_or(dest);
    let after_user = stripped
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(stripped);
    let host_part = after_user.split('/').next().unwrap_or(after_user);
    if let Some(bracketed) = host_part.strip_prefix('[')
        && let Some((host, _)) = bracketed.split_once(']')
    {
        return host.to_string();
    }
    host_part
        .split_once(':')
        .map(|(h, _)| h)
        .unwrap_or(host_part)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn parses_plain_host() {
        let p = parse(&s(&["ssh", "lama.netbird"]));
        assert!(!p.passthrough);
        assert_eq!(p.destination, "lama.netbird");
        assert_eq!(p.host_alias, "lama.netbird");
        assert!(p.remote_cmd.is_empty());
    }

    #[test]
    fn parses_options_user_and_remote_cmd() {
        let p = parse(&s(&[
            "ssh",
            "-p",
            "2222",
            "-o",
            "BatchMode=yes",
            "alice@lama.netbird",
            "oslo",
            "secret",
            "get",
            "token",
        ]));
        assert!(!p.passthrough);
        assert_eq!(p.options, s(&["-p", "2222", "-o", "BatchMode=yes"]));
        assert_eq!(p.destination, "alice@lama.netbird");
        assert_eq!(p.host_alias, "lama.netbird");
        assert_eq!(p.remote_cmd, s(&["oslo", "secret", "get", "token"]));
    }

    #[test]
    fn marks_control_and_tunnel_flags_as_passthrough() {
        assert!(parse(&s(&["ssh", "-N", "-L", "8080:localhost:80", "lama"])).passthrough);
        assert!(parse(&s(&["ssh", "-G", "lama"])).passthrough);
        assert!(parse(&s(&["ssh", "-V"])).passthrough);
        assert!(parse(&s(&["ssh", "-O", "check", "lama"])).passthrough);
    }
}
