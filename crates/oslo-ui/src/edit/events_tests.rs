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
}
