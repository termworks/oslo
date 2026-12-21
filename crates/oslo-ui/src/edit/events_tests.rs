use super::*;

fn before(text: &str, cursor: usize, row: usize, col: usize) -> Before {
    Before {
        text: text.to_string(),
        cursor,
        row,
        col,
    }
}

#[test]
fn classifies_all_spark_actions() {
    assert_eq!(
        classify(Trigger::Key(Key::Char('a')), &before("", 0, 0, 2), "a", 1),
        Some(Pending::Type { ch: "a".into() })
    );
    assert_eq!(
        classify(
            Trigger::Key(Key::Char(' ')),
            &before("hello", 5, 0, 7),
            "hello ",
            6
        ),
        Some(Pending::Space { word_len: 5 })
    );
    assert_eq!(
        classify(Trigger::Key(Key::Left), &before("hi", 2, 0, 4), "hi", 1),
        Some(Pending::Move {
            from_row: 0,
            from_col: 4,
            dir: -1
        })
    );
    assert_eq!(
        classify(
            Trigger::Key(Key::Home),
            &before("hello", 5, 0, 7),
            "hello",
            0
        ),
        Some(Pending::Jump {
            from_row: 0,
            from_col: 7
        })
    );
    assert_eq!(
        classify(
            Trigger::Complete,
            &before("cd sr", 5, 0, 7),
            "cd src/main.rs",
            14
        ),
        Some(Pending::Complete {
            start_cursor: 5,
            text: "c/main.rs".into()
        })
    );
    assert_eq!(
        classify(Trigger::Key(Key::Backspace), &before("ab", 2, 0, 4), "a", 1),
        Some(Pending::Backspace { ch: "b".into() })
    );
    assert_eq!(
        classify(Trigger::Key(Key::Delete), &before("ab", 0, 0, 2), "b", 0),
        Some(Pending::Delete { ch: "a".into() })
    );
    assert_eq!(
        classify(
            Trigger::Key(Key::Ctrl('w')),
            &before("echo spark", 10, 0, 12),
            "echo ",
            5
        ),
        Some(Pending::Cut {
            from_row: 0,
            from_col: 12,
            text: "spark".into()
        })
    );
    assert_eq!(
        classify(
            Trigger::Key(Key::Ctrl('y')),
            &before("echo ", 5, 0, 7),
            "echo spark",
            10
        ),
        Some(Pending::Yank {
            start_cursor: 5,
            text: "spark".into(),
            source: "yank"
        })
    );
    assert_eq!(
        classify(
            Trigger::Key(Key::Up),
            &before("git st", 6, 0, 8),
            "git status",
            10
        ),
        Some(Pending::History {
            dir: -1,
            prefix: 6,
            old_text: "git st".into(),
            new_text: "git status".into()
        })
    );
    assert_eq!(
        classify(
            Trigger::Key(Key::Ctrl('t')),
            &before("ab", 2, 0, 4),
            "ba",
            2
        ),
        Some(Pending::Transpose {
            a: "b".into(),
            b: "a".into()
        })
    );
    assert_eq!(
        classify(
            Trigger::Key(Key::Alt('u')),
            &before("echo hi", 5, 0, 7),
            "echo HI",
            7
        ),
        Some(Pending::EditSpan {
            action: "case_word",
            start_cursor: 5,
            text: "HI".into(),
        })
    );
}

struct MockSemanticAssist {
    analysis: Option<super::super::semantic::LineAnalysis>,
}

impl Assist for MockSemanticAssist {
    fn semantic_snapshot(
        &mut self,
        _line: &str,
        _cursor: usize,
        _check_word: bool,
    ) -> Option<super::super::semantic::LineAnalysis> {
        self.analysis.clone()
    }
}

#[test]
fn emits_edge_triggered_semantic_cmd_and_env_events() {
    use super::super::semantic::*;

    let mut tracker = Tracker {
        active: true,
        before: Before::default(),
        pending: Some(Pending::Space { word_len: 3 }),
        semantic: SemanticEmitted::default(),
        last_vi_op: None,
    };
    let session = Session::new("sudo gti ", 9);
    let placed = Placed {
        text: "$ sudo gti ".into(),
        cursor_row: 0,
        cursor_col: 11,
        rows: 1,
        ..Default::default()
    };
    let mut assist = MockSemanticAssist {
        analysis: Some(LineAnalysis {
            elevated: Some(ElevatedMatch {
                char_start: 0,
                char_len: 4,
                word: "sudo".into(),
            }),
            danger: Some(DangerMatch {
                kind: "rm_rf",
                severity: "critical",
                char_start: 5,
                char_len: 6,
                text: "rm -rf".into(),
            }),
            unclosed: Some(UnclosedMatch {
                char_start: 2,
                kind: "\"",
            }),
            secret: true,
            branch_guard: Some(BranchGuard {
                branch: "main".into(),
                cmd: "git push".into(),
            }),
            pair_match: Some(PairMatch {
                open_char: 0,
                close_char: 2,
                kind: "paren",
            }),
            word_check: Some(WordCheck::Command {
                char_start: 5,
                char_len: 3,
                word: "gti".into(),
                status: CommandStatus::Unknown {
                    suggestion: Some("git".into()),
                },
            }),
        }),
    };

    let mut buf = Vec::new();
    tracker.flush("$ ", &session, &placed, 80, 0, &mut assist, &mut buf);
    let out = String::from_utf8(buf).unwrap();
    assert!(out.contains("44401;event;edit;{\"action\":\"space\",\"word_len\":3}"));
    assert!(out.contains("44401;event;cmd;{\"action\":\"unknown\",\"from_dx\":-4,\"from_dy\":0,\"len\":3,\"word\":\"gti\",\"suggestion\":\"git\"}"));
    assert!(out.contains("44401;event;cmd;{\"action\":\"elevated\",\"active\":true"));
    assert!(
        out.contains("44401;event;cmd;{\"action\":\"danger\",\"active\":true,\"kind\":\"rm_rf\"")
    );
    assert!(out.contains("44401;event;cmd;{\"action\":\"unclosed\",\"active\":true"));
    assert!(out.contains("44401;event;cmd;{\"action\":\"secret\",\"active\":true}"));
    assert!(out.contains(
        "44401;event;cmd;{\"action\":\"branch_guard\",\"active\":true,\"branch\":\"main\""
    ));
    assert!(out.contains(
        "44401;event;cmd;{\"action\":\"pair_match\",\"open_dx\":-9,\"open_dy\":0,\"close_dx\":-7,\"close_dy\":0,\"kind\":\"paren\"}"
    ));

    // Repeating the same state emits no duplicate armed messages.
    assist.analysis.as_mut().unwrap().word_check = None;
    let mut buf_same = Vec::new();
    tracker.flush("$ ", &session, &placed, 80, 0, &mut assist, &mut buf_same);
    assert!(buf_same.is_empty());

    // Clearing all states emits disarm transitions.
    assist.analysis = Some(LineAnalysis::default());
    let mut buf_off = Vec::new();
    tracker.flush("$ ", &session, &placed, 80, 0, &mut assist, &mut buf_off);
    let out_off = String::from_utf8(buf_off).unwrap();
    assert!(out_off.contains("44401;event;cmd;{\"action\":\"elevated\",\"active\":false}"));
    assert!(out_off.contains("44401;event;cmd;{\"action\":\"danger\",\"active\":false}"));
    assert!(out_off.contains("44401;event;cmd;{\"action\":\"unclosed\",\"active\":false}"));
    assert!(out_off.contains("44401;event;cmd;{\"action\":\"secret\",\"active\":false}"));
    assert!(out_off.contains("44401;event;cmd;{\"action\":\"branch_guard\",\"active\":false}"));

    let env_seq = encode_env_context(&EnvContext {
        root: false,
        ssh: true,
        ssh_host: "srv".into(),
        prod: true,
        nix: true,
        label: "PROD SSH:srv".into(),
    });
    assert!(env_seq.contains("44401;event;env;{\"action\":\"context\",\"root\":false,\"ssh\":true,\"ssh_host\":\"srv\",\"prod\":true,\"nix\":true,\"label\":\"PROD SSH:srv\"}"));
}

#[test]
fn detects_44401_in_term_ext_osc_spec() {
    assert!(term_ext_osc_has("44000:1,44401:1,44500:1", "44401"));
    assert!(!term_ext_osc_has("44000:1,144401:1,44400:1", "44401"));
    assert!(!term_ext_osc_has("44401:", "44401"));
    assert!(!term_ext_osc_has("", "44401"));
}
