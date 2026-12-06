use super::*;

fn run_analyze(
    line: &str,
    cursor: usize,
    check_word: bool,
    git_branch: Option<&str>,
) -> LineAnalysis {
    let is_builtin = |name: &str| matches!(name, "cd" | "echo" | "export" | "source" | ".");
    let is_function = |name: &str| matches!(name, "ll" | "my_macro");
    let ctx = Context {
        path: "",
        is_builtin: &is_builtin,
        is_function: &is_function,
        check_paths: false,
    };
    let alias_value = |name: &str| (name == "ll").then(|| "ls -la".to_string());
    let is_macro = |name: &str| name == "my_macro";
    let suggest_extra = |word: &str| (word == "gti").then(|| "git".to_string());
    let path_exists = |p: &str| p == "existing.txt" || p == "./ok";
    let path_nonempty_file = |p: &str| p == "existing.txt";
    let var_is_set = |name: &str| matches!(name, "HOME" | "PATH");
    let hooks = AnalyzeHooks {
        ctx: &ctx,
        git_branch,
        home: Some("/home/test"),
        check_word,
        alias_value: &alias_value,
        is_macro: &is_macro,
        suggest_extra: &suggest_extra,
        path_exists: &path_exists,
        path_nonempty_file: &path_nonempty_file,
        var_is_set: &var_is_set,
    };
    analyze(line, cursor, &hooks)
}

#[test]
fn detects_unknown_command_and_suggestion_after_space() {
    let a = run_analyze("gti ", 4, true, None);
    assert_eq!(
        a.word_check,
        Some(WordCheck::Command {
            char_start: 0,
            char_len: 3,
            word: "gti".into(),
            status: CommandStatus::Unknown {
                suggestion: Some("git".into())
            }
        })
    );
}

#[test]
fn detects_unknown_command_behind_sudo_and_arms_elevated() {
    let a = run_analyze("sudo gti ", 9, true, None);
    assert_eq!(
        a.elevated,
        Some(ElevatedMatch {
            char_start: 0,
            char_len: 4,
            word: "sudo".into()
        })
    );
    assert!(matches!(
        a.word_check,
        Some(WordCheck::Command {
            char_start: 5,
            char_len: 3,
            status: CommandStatus::Unknown { .. },
            ..
        })
    ));
}

#[test]
fn detects_alias_expansion_and_macro_kind() {
    let a = run_analyze("ll ", 3, true, None);
    assert_eq!(
        a.word_check,
        Some(WordCheck::Command {
            char_start: 0,
            char_len: 2,
            word: "ll".into(),
            status: CommandStatus::Valid {
                kind: "alias",
                expand: Some("ls -la".into())
            }
        })
    );
    let m = run_analyze("my_macro ", 9, true, None);
    assert!(matches!(
        m.word_check,
        Some(WordCheck::Command {
            status: CommandStatus::Valid { kind: "macro", .. },
            ..
        })
    ));
}

#[test]
fn detects_clobber_and_missing_path() {
    let c = run_analyze("echo hi > existing.txt ", 23, true, None);
    assert_eq!(
        c.word_check,
        Some(WordCheck::Clobber {
            char_start: 10,
            char_len: 12,
            path: "existing.txt".into()
        })
    );
    let miss = run_analyze("cat ./missing.rs ", 17, true, None);
    assert_eq!(
        miss.word_check,
        Some(WordCheck::MissingPath {
            char_start: 4,
            char_len: 12,
            path: "./missing.rs".into()
        })
    );
    let ok = run_analyze("cat ./ok ", 9, true, None);
    assert_eq!(ok.word_check, None);
}

#[test]
fn detects_danger_unclosed_secret_and_branch_guard() {
    let d = run_analyze("rm -rf /tmp/x", 13, false, None);
    assert_eq!(d.danger.as_ref().map(|x| x.kind), Some("rm_rf"));

    let u = run_analyze("echo \"hello", 11, false, None);
    assert_eq!(
        u.unclosed,
        Some(UnclosedMatch {
            char_start: 5,
            kind: "\""
        })
    );

    let s = run_analyze(" export TOKEN=1", 15, false, None);
    assert!(s.secret);

    let g = run_analyze("git push origin main", 20, false, Some("main"));
    assert_eq!(
        g.branch_guard,
        Some(BranchGuard {
            branch: "main".into(),
            cmd: "git push".into()
        })
    );

    let dev = run_analyze("git push origin feat", 20, false, Some("develop"));
    assert_eq!(dev.branch_guard, None);
}

#[test]
fn detects_env_context() {
    let vars = |k: &str| match k {
        "SSH_TTY" => Some("/dev/pts/1"),
        "HOSTNAME" => Some("prod-box.internal"),
        "AWS_PROFILE" => Some("my-prod"),
        _ => None,
    };
    let env = detect_env_context(false, vars);
    assert!(!env.root);
    assert!(env.ssh);
    assert!(env.prod);
    assert_eq!(env.ssh_host, "prod-box");
    assert_eq!(env.label, "PROD SSH:prod-box");
}

#[test]
fn detects_pair_match_and_coordinate() {
    let closed = run_analyze("echo (hi)", 9, false, None);
    assert_eq!(
        closed.pair_match,
        Some(PairMatch {
            open_char: 5,
            close_char: 8,
            kind: "paren",
        })
    );

    let autopair = run_analyze("echo ()", 6, false, None);
    assert_eq!(
        autopair.pair_match,
        Some(PairMatch {
            open_char: 5,
            close_char: 6,
            kind: "paren",
        })
    );

    let quoted = run_analyze("echo \"ok\"", 9, false, None);
    assert_eq!(
        quoted.pair_match,
        Some(PairMatch {
            open_char: 5,
            close_char: 8,
            kind: "dquote",
        })
    );

    let coord = run_analyze("echo {0:1} ", 11, true, None);
    assert_eq!(
        coord.word_check,
        Some(WordCheck::Coordinate {
            char_start: 5,
            char_len: 5,
            text: "{0:1}".into(),
        })
    );
}

#[test]
fn detects_unset_var_and_operator_after_space() {
    let unset = run_analyze("echo $MISSING ", 14, true, None);
    assert_eq!(
        unset.word_check,
        Some(WordCheck::UnsetVar {
            char_start: 5,
            char_len: 8,
            name: "MISSING".into(),
        })
    );
    let set = run_analyze("echo $HOME ", 11, true, None);
    assert_eq!(set.word_check, None);
    let special = run_analyze("echo $? ", 8, true, None);
    assert_eq!(special.word_check, None);

    let pipe = run_analyze("echo hi | ", 10, true, None);
    assert_eq!(
        pipe.word_check,
        Some(WordCheck::Operator {
            char_start: 8,
            char_len: 1,
            op: "|".into(),
        })
    );
    let chain = run_analyze("echo hi && ", 11, true, None);
    assert_eq!(
        chain.word_check,
        Some(WordCheck::Operator {
            char_start: 8,
            char_len: 2,
            op: "&&".into(),
        })
    );
    let redir = run_analyze("echo hi >> ", 11, true, None);
    assert_eq!(
        redir.word_check,
        Some(WordCheck::Operator {
            char_start: 8,
            char_len: 2,
            op: ">>".into(),
        })
    );
}
