use super::*;

fn caps_full() -> Capabilities {
    Capabilities::portable().with_ext_osc(Some("44000:1,44200:1,44205:1,44300:1"))
}

fn sample_chrome() -> PromptLayerChrome {
    PromptLayerChrome {
        enabled: true,
        panel_bg: "#1e1e2e".into(),
        panel_a: Some(72),
        backdrop_blur: Some(18),
        border: "#89b4fa".into(),
        border_a: Some(40),
        border_w: Some(1),
        radius: Some(10),
        pad_x: Some(8),
        pad_y: Some(3),
        ..Default::default()
    }
}

#[test]
fn emits_exact_cur_anchor_and_suppresses_unchanged_frames() {
    let mut emitter = PromptLayerEmitter::new();
    let caps = caps_full();
    let left = (sample_chrome(), vec![]);
    let placed1 = Placed {
        text: String::new(),
        rows: 2,
        cursor_row: 1,
        cursor_col: 12,
        ..Default::default()
    };
    let first = emitter.sync_with_resolved(
        &caps,
        &placed1,
        80,
        1,
        " user | $ ",
        "",
        true,
        Some(&left),
        None,
    );
    assert!(first.contains("\x1b]44200;alloc;name=oslo.prompt;z=-18;pin=0;quiet=1\x1b\\"));
    assert!(first.contains("layer=oslo.prompt;z=-18;pin=0;vis=1;rx=0c;ry=cur-0c;rw=80c;rh=1c"));
    assert!(first.contains("backdrop_blur=18"));
    assert!(first.contains("pad_x=8;pad_y=3"));
    assert!(first.contains("\x1b]44200;alloc;name=oslo.prompt.left;z=-14;pin=0;quiet=1\x1b\\"));
    assert!(first.contains("layer=oslo.prompt.left;z=-14;pin=0;vis=1;rx=0c;ry=cur-0c;rw=6c;rh=1c"));

    let same = emitter.sync_with_resolved(
        &caps,
        &placed1,
        80,
        1,
        " user | $ ",
        "",
        true,
        Some(&left),
        None,
    );
    assert!(same.is_empty(), "unchanged geometry emits zero bytes");

    let wrapped = Placed {
        text: String::new(),
        rows: 3,
        cursor_row: 2,
        cursor_col: 4,
        ..Default::default()
    };
    let second = emitter.sync_with_resolved(
        &caps,
        &wrapped,
        80,
        1,
        " user | $ ",
        "",
        true,
        Some(&left),
        None,
    );
    assert!(!second.contains("44200;alloc"));
    assert!(second.contains("layer=oslo.prompt;z=-18;pin=0;vis=1;rx=0c;ry=cur-1c;rw=80c;rh=2c"));
    assert!(
        second.contains("layer=oslo.prompt.left;z=-14;pin=0;vis=1;rx=0c;ry=cur-1c;rw=6c;rh=1c")
    );

    let unfocused = emitter.sync_with_resolved(
        &caps,
        &wrapped,
        80,
        1,
        " user | $ ",
        "",
        false,
        Some(&left),
        None,
    );
    assert!(
        unfocused.is_empty(),
        "focus loss keeps prompt chrome unchanged"
    );

    let cleared = emitter.clear_all();
    assert!(cleared.contains("\x1b]44200;free;layer=oslo.prompt.left\x1b\\"));
    assert!(cleared.contains("\x1b]44200;free;layer=oslo.prompt\x1b\\"));
    assert!(emitter.clear_all().is_empty());
}

#[test]
fn emits_attached_pills_and_overlay_right_prompt() {
    let mut emitter = PromptLayerEmitter::new();
    let caps = caps_full();
    let pill = PromptPillChrome {
        col: 2,
        len: 6,
        bg: "#313244".into(),
        alpha: 85,
        radius: 6,
        pad_x: 4,
        pad_y: 1,
        ..Default::default()
    };
    let left = (sample_chrome(), vec![pill]);
    let mut right_chrome = sample_chrome();
    right_chrome.mode = "overlay".into();
    let right = (right_chrome, vec![]);
    let placed = Placed {
        text: String::new(),
        rows: 1,
        cursor_row: 0,
        cursor_col: 10,
        ..Default::default()
    };
    let seq = emitter.sync_with_resolved(
        &caps,
        &placed,
        80,
        0,
        " user | $ ",
        "12:34",
        true,
        Some(&left),
        Some(&right),
    );
    assert!(seq.contains(
        "\x1b]44300;rect;id=op_0;layer=oslo.prompt.left;z=-1;pin=0;x=2;y=0;w=6;h=1;fill=#313244;fa=85;r=6"
    ));
    assert!(seq.contains("\x1b]44200;alloc;name=oslo.prompt.right;z=15;pin=0;quiet=1\x1b\\"));
    assert!(seq.contains("local=1;clip=1;rx=75c;ry=cur-0c;rw=5c;rh=1c"));
    assert!(seq.contains("\x1b]44201;use;layer=oslo.prompt.right;own_cursor=1;ba=auto\x1b\\"));

    let freed = emitter.clear_all();
    assert!(freed.contains("\x1b]44300;del;id=op_0\x1b\\"));
    assert!(freed.contains("\x1b]44200;free;layer=oslo.prompt.left\x1b\\"));
    assert!(freed.contains("\x1b]44200;free;layer=oslo.prompt\x1b\\"));
    assert!(freed.contains("\x1b]44200;free;layer=oslo.prompt.right\x1b\\"));
}

#[test]
fn uikit_focus_transition_updates_prompt_states() {
    let mut emitter = PromptLayerEmitter::new();
    let caps = Capabilities::portable().with_ext_osc(Some("44200:1,44600:1"));
    let left = (sample_chrome(), vec![]);
    let mut right_chrome = sample_chrome();
    right_chrome.mode = "overlay".into();
    let right = (right_chrome, vec![]);
    let placed = Placed {
        text: String::new(),
        rows: 1,
        cursor_row: 0,
        cursor_col: 8,
        ..Default::default()
    };
    let f1 = emitter.sync_with_resolved(
        &caps,
        &placed,
        80,
        0,
        "\x1b[31m user \x1b[0m ",
        "12:34",
        true,
        Some(&left),
        Some(&right),
    );
    assert!(f1.contains(
        "\x1b]44600;set;id=oslo.prompt;role=prompt;layer=oslo.prompt;z=-18;state=focused\x1b\\"
    ));
    assert!(f1.contains(
        "\x1b]44600;set;id=oslo.prompt.left;role=prompt_left;layer=oslo.prompt.left;z=-14;state=focused\x1b\\"
    ));
    assert!(f1.contains("\x1b]44600;set;id=oslo.prompt.right;role=prompt_right;layer=oslo.prompt.right;z=15;state=focused\x1b\\"));
    assert!(f1.contains("layer=oslo.prompt;z=-18;pin=0;vis=1;rx=0c;ry=cur-0c;rw=80c;rh=1c;panel_a=0;backdrop_blur=0;radius=0;pad_x=0;pad_y=0"));
    assert!(f1.contains("layer=oslo.prompt.left;z=-14;pin=0;vis=1;rx=0c;ry=cur-0c;rw=6c;rh=1c;panel_a=0;backdrop_blur=0;radius=0;pad_x=0;pad_y=0"));
    assert!(f1.contains("layer=oslo.prompt.right;z=15;pin=0;vis=1;local=1;clip=1;rx=75c;ry=cur-0c;rw=5c;rh=1c;panel_a=0;backdrop_blur=0;radius=0;pad_x=0;pad_y=0"));

    // Explicit layer.uikit opt-in overrides flow into 44600;set.
    let mut ov = PromptLayerEmitter::new();
    let custom = (
        PromptLayerChrome {
            enabled: true,
            uikit: PromptUikitOverrides {
                pad_x: Some(2),
                pad_y: Some(0),
                border_w: Some(0),
                ..Default::default()
            },
            ..Default::default()
        },
        vec![],
    );
    let m1 = ov.sync_with_resolved(&caps, &placed, 80, 0, " $ ", "", true, Some(&custom), None);
    assert!(m1.contains(
        "\x1b]44600;set;id=oslo.prompt;role=prompt;layer=oslo.prompt;z=-18;state=focused;border_w=0;pad_x=2;pad_y=0\x1b\\"
    ));

    let f2 = emitter.sync_with_resolved(
        &caps,
        &placed,
        80,
        0,
        "\x1b[31m user \x1b[0m ",
        "12:34",
        false,
        Some(&left),
        Some(&right),
    );
    assert!(
        f2.is_empty(),
        "focus loss keeps uikit prompt state unchanged"
    );

    let f3 = emitter.sync_with_resolved(
        &caps,
        &placed,
        80,
        0,
        "\x1b[31m user \x1b[0m ",
        "12:34",
        false,
        Some(&left),
        Some(&right),
    );
    assert!(f3.is_empty());
}
