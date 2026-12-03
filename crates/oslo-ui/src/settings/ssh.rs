//! `oslo.ssh` — SSH secret-forwarding configuration.

use oslo_base::value::{Table, Value};

/// `oslo.ssh` configuration block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ssh {
    pub secrets: SshSecrets,
}

/// `oslo.ssh.secrets` — automatic secret forwarding over SSH.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SshSecrets {
    pub enabled: bool,
    pub ifaces: Vec<String>,
    pub hosts: Vec<String>,
    pub rules: Vec<SshSecretRule>,
}

/// One matching rule under `oslo.ssh.secrets.rules`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshSecretRule {
    pub iface: Option<String>,
    pub host: Option<String>,
    pub direct: bool,
    pub store: Option<String>,
    pub allow: Vec<String>,
}

impl Default for SshSecretRule {
    fn default() -> Self {
        Self {
            iface: None,
            host: None,
            direct: true,
            store: None,
            allow: Vec::new(),
        }
    }
}

/// Read `oslo.ssh` into [`Ssh`], appending any diagnostics to `problems`.
pub(crate) fn read_from(oslo: &Table, problems: &mut Vec<String>) -> Ssh {
    let mut ssh = Ssh::default();
    let Value::Table(table) = oslo.get_str("ssh") else {
        return ssh;
    };
    let table = table.borrow();
    match table.get_str("secrets") {
        Value::Bool(enabled) => {
            ssh.secrets.enabled = enabled;
            if enabled {
                problems.push(
                    "oslo.ssh.secrets = true has no hosts, ifaces, or rules; configure a filter to forward"
                        .to_string(),
                );
            }
        }
        Value::Table(sec) => {
            read_secrets(&sec.borrow(), &mut ssh.secrets, problems);
            if ssh.secrets.enabled
                && ssh.secrets.rules.is_empty()
                && ssh.secrets.ifaces.is_empty()
                && ssh.secrets.hosts.is_empty()
            {
                problems.push(
                    "oslo.ssh.secrets.enabled = true has no hosts, ifaces, or rules; configure a filter to forward"
                        .to_string(),
                );
            }
        }
        Value::Nil => {}
        _ => problems.push("oslo.ssh.secrets: expected a boolean or table".to_string()),
    }
    ssh
}

fn read_secrets(table: &Table, out: &mut SshSecrets, problems: &mut Vec<String>) {
    if let Value::Bool(v) = table.get_str("enabled") {
        out.enabled = v;
    }
    read_string_list(
        table,
        "ifaces",
        "oslo.ssh.secrets.ifaces",
        &mut out.ifaces,
        problems,
    );
    read_string_list(
        table,
        "hosts",
        "oslo.ssh.secrets.hosts",
        &mut out.hosts,
        problems,
    );

    if let Value::Table(list) = table.get_str("rules") {
        for entry in list.borrow().sequence() {
            match entry {
                Value::Table(item) => {
                    if let Some(rule) = read_rule(&item.borrow(), problems) {
                        out.rules.push(rule);
                    }
                }
                _ => problems.push("oslo.ssh.secrets.rules: every entry must be a table".into()),
            }
        }
    }
}

fn read_rule(table: &Table, problems: &mut Vec<String>) -> Option<SshSecretRule> {
    let mut rule = SshSecretRule::default();
    if let Value::Str(v) = table.get_str("iface") {
        rule.iface = Some(v.to_string());
    }
    if let Value::Str(v) = table.get_str("host") {
        rule.host = Some(v.to_string());
    }
    if let Value::Bool(v) = table.get_str("direct") {
        rule.direct = v;
    }
    if let Value::Str(v) = table.get_str("store") {
        rule.store = Some(v.to_string());
    }
    read_string_list(
        table,
        "allow",
        "oslo.ssh.secrets.rules[].allow",
        &mut rule.allow,
        problems,
    );
    if rule.iface.is_none() && rule.host.is_none() {
        problems.push("oslo.ssh.secrets.rules: rule needs `iface` and/or `host`".into());
        return None;
    }
    Some(rule)
}

fn read_string_list(
    table: &Table,
    key: &str,
    label: &str,
    out: &mut Vec<String>,
    problems: &mut Vec<String>,
) {
    match table.get_str(key) {
        Value::Str(single) => out.push(single.to_string()),
        Value::Table(list) => {
            for item in list.borrow().sequence() {
                match item {
                    Value::Str(s) => out.push(s.to_string()),
                    _ => problems.push(format!("{label}: every entry must be a string")),
                }
            }
        }
        Value::Nil => {}
        _ => problems.push(format!("{label}: expected a string or list of strings")),
    }
}
