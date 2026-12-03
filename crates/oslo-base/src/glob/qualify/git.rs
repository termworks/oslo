//! Git status lookups for glob qualifiers (`tracked`, `untracked`, `modified`, `ignored`, `gitignore`).

use super::{Git, Test};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct GitSets {
    sets: Vec<(Git, HashSet<String>)>,
}

impl GitSets {
    pub(super) fn for_tests(tests: &[Test]) -> GitSets {
        let mut sets = Vec::new();
        for test in tests {
            let Test::Git(kind) = test else { continue };
            let ask = match kind {
                Git::Tracked => vec!["ls-files", "-z"],
                Git::Untracked => vec!["ls-files", "-z", "--others", "--exclude-standard"],
                Git::Modified => vec!["ls-files", "-z", "--modified"],
                Git::Ignored | Git::NotIgnored => vec![
                    "ls-files",
                    "-z",
                    "--others",
                    "--ignored",
                    "--exclude-standard",
                    "--directory",
                ],
            };
            let listed = std::process::Command::new("git")
                .args(&ask)
                .stderr(std::process::Stdio::null())
                .output()
                .map(|out| {
                    out.stdout
                        .split(|b| *b == 0)
                        .filter(|p| !p.is_empty())
                        .map(|p| String::from_utf8_lossy(p).trim_end_matches('/').to_string())
                        .collect()
                })
                .unwrap_or_default();
            sets.push((*kind, listed));
        }
        GitSets { sets }
    }

    pub(super) fn holds(&self, kind: Git, path: &str) -> bool {
        let path = path
            .strip_prefix("./")
            .unwrap_or(path)
            .trim_end_matches('/');
        let listed = |k: Git| {
            self.sets
                .iter()
                .find(|(have, _)| *have == k)
                .is_some_and(|(_, set)| {
                    set.contains(path) || set.iter().any(|dir| path.starts_with(&format!("{dir}/")))
                })
        };
        match kind {
            Git::NotIgnored => !listed(Git::NotIgnored),
            other => listed(other),
        }
    }
}
