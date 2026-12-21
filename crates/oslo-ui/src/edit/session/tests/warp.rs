use super::*;

#[test]
fn paint_active_and_leave_emit_vi_cursor_shapes() {
    let cursors = crate::settings::current().vi.cursors;
    let parts = crate::prompt::parts::PromptParts {
        left: "$ ".into(),
        ..Default::default()
    };
    let mut s = Session {
        vi: Some(crate::edit::vi::Vi::default()),
        ..Session::new("ls", 2)
    };
    let mut layers = crate::prompt::layer::PromptLayerEmitter::new();
    let mut out = Vec::new();
    frame::paint_active(
        &mut out,
        0,
        &parts,
        &s,
        &mut NoAssist,
        false,
        &mut layers,
        None,
        None,
    );
    assert!(String::from_utf8_lossy(&out).contains(cursors.insert.escape()));

    s.apply(Key::Cancel, &mut NoAssist);
    out.clear();
    frame::paint_active(
        &mut out,
        0,
        &parts,
        &s,
        &mut NoAssist,
        false,
        &mut layers,
        None,
        None,
    );
    assert!(String::from_utf8_lossy(&out).contains(cursors.normal.escape()));

    for step in [Step::Interrupted, Step::Eof] {
        let mut out = Vec::new();
        let mut tracker = Tracker::new();
        let mut layers = crate::prompt::layer::PromptLayerEmitter::new();
        let mut vi = crate::edit::vi::Vi::default();
        vi.mode = crate::edit::vi::Mode::Normal;
        let mut leaving = Session {
            vi: Some(vi),
            ..Session::new("ls", 1)
        };
        let at = ending::Leaving {
            out: &mut out,
            parts: &parts,
            assist: &mut NoAssist,
            at_row: 0,
            synchronized: false,
            tracker: &mut tracker,
            layers: &mut layers,
            pinned_top: None,
            output_row: None,
        };
        let _ = ending::leave(step, &mut leaving, at);
        assert!(String::from_utf8_lossy(&out).contains(cursors.insert.escape()));
    }
}

#[test]
fn three_row_prompt_places_top_input_and_footer_cleanly() {
    let parts = crate::prompt::parts::PromptParts {
        top_left: "host:~/repo".into(),
        top_right: "main".into(),
        left: "> ".into(),
        right: String::new(),
        footer: "\x1b[2menter run\x1b[0m".into(),
    };
    let s = Session {
        vi: None,
        ..Session::new("echo hi", 7)
    };
    let active = frame::draw_parts(&parts, &s, &mut NoAssist, true);
    assert_eq!(active.top_rows, 1);
    assert_eq!(active.footer_rows, 1);
    assert_eq!(active.rows, 3);
    assert_eq!(active.cursor_row, 1);
    assert_eq!(active.cursor_col, 9);
    assert!(active.top_right_col.is_some());

    let final_frame = frame::draw_parts(&parts, &s, &mut NoAssist, false);
    assert_eq!(final_frame.top_rows, 0);
    assert_eq!(final_frame.footer_rows, 0);
    assert_eq!(final_frame.rows, 1);
}

#[test]
fn multiline_shift_enter_and_up_down_navigation() {
    let mut s = Session {
        vi: None,
        ..Session::new("", 0)
    };
    for c in "echo a".chars() {
        s.apply(Key::Char(c), &mut NoAssist);
    }
    s.apply(Key::Newline, &mut NoAssist);
    for c in "echo b".chars() {
        s.apply(Key::Char(c), &mut NoAssist);
    }
    assert_eq!(s.buffer.text(), "echo a\necho b");
    assert_eq!(s.buffer.cursor(), 13);
    assert_eq!(
        s.apply(Key::Up, &mut NoAssist),
        Step::Continue { redraw: true }
    );
    assert_eq!(s.buffer.cursor(), 6);
    assert_eq!(
        s.apply(Key::Down, &mut NoAssist),
        Step::Continue { redraw: true }
    );
    assert_eq!(s.buffer.cursor(), 13);
}
