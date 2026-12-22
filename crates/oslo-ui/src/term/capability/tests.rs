use super::*;

#[test]
fn unknown_hosts_get_only_safe_portable_features() {
    let capabilities = Capabilities::from_environment(Some("xterm-kitty"));
    assert_eq!(capabilities.semantic, SemanticProtocol::Osc133);
    assert!(capabilities.semantic_basic);
    assert!(capabilities.bracketed_paste);
    assert!(!capabilities.osc133_cmdline_url);
    assert!(!capabilities.synchronized_output);
    assert!(!capabilities.kitty_keyboard);
    assert!(!capabilities.semantic_clicks);
    assert!(!capabilities.legacy_clicks);
    assert!(!capabilities.osc9_progress);
    assert!(!capabilities.osc99_notifications);
}

#[test]
fn disabled_sessions_select_a_null_backend() {
    let capabilities = Capabilities::disabled();
    assert_eq!(capabilities.semantic, SemanticProtocol::None);
    assert!(!capabilities.semantic_basic);
    assert!(!capabilities.bracketed_paste);
    assert!(!capabilities.kitty_keyboard);
}

#[test]
fn exact_host_contracts_enable_only_their_own_features() {
    let vscode = Capabilities::from_environment(Some("vscode"));
    assert_eq!(vscode.semantic, SemanticProtocol::Vscode633);
    assert!(vscode.vscode_rich);
    assert!(!vscode.osc1337_user_vars);

    for host in ["iTerm.app", "WezTerm"] {
        let capabilities = Capabilities::from_environment(Some(host));
        assert!(capabilities.osc1337_user_vars, "{host}");
        assert!(!capabilities.vscode_rich, "{host}");
    }
    assert!(Capabilities::from_environment(Some("iTerm.app")).osc9_progress);
    assert!(!Capabilities::from_environment(Some("WezTerm")).osc9_progress);
}

#[test]
fn click_events_require_an_explicit_exact_opt_in() {
    for value in [None, Some(""), Some("0"), Some("true"), Some("yes")] {
        assert!(
            !Capabilities::portable()
                .with_editor_opt_ins(value)
                .semantic_clicks
        );
    }
    assert!(
        Capabilities::portable()
            .with_editor_opt_ins(Some("1"))
            .semantic_clicks
    );
    assert!(
        Capabilities::portable()
            .with_editor_opt_ins(Some("legacy"))
            .legacy_clicks
    );
    assert!(
        !Capabilities::portable()
            .with_editor_opt_ins(Some("legacy"))
            .semantic_clicks
    );
}

#[test]
fn synchronized_output_requires_an_explicit_exact_opt_in() {
    let off = Capabilities::portable().with_explicit_opt_ins(Some("true"), None, None);
    assert!(!off.synchronized_output);
    let on = Capabilities::portable().with_explicit_opt_ins(Some("1"), None, None);
    assert!(on.synchronized_output);
    let forced_off = Capabilities::portable()
        .with_explicit_opt_ins(Some("0"), None, None)
        .with_verified(Verified {
            synchronized_output: true,
            ..Verified::default()
        });
    assert!(!forced_off.synchronized_output);
}

#[test]
fn kitty_semantic_extensions_require_an_exact_opt_in() {
    for value in [None, Some(""), Some("1"), Some("Kitty")] {
        let capabilities = Capabilities::portable().with_explicit_opt_ins(None, None, value);
        assert!(!capabilities.semantic_secondary, "{value:?}");
        assert!(!capabilities.osc133_cmdline_url, "{value:?}");
    }
    let capabilities = Capabilities::portable().with_explicit_opt_ins(None, None, Some("kitty"));
    assert!(capabilities.semantic_secondary);
    assert!(capabilities.osc133_cmdline_url);
}

#[test]
fn negotiated_features_are_explicit_and_visible_in_the_summary() {
    let capabilities = Capabilities::portable().with_verified(Verified {
        synchronized_output: true,
        kitty_keyboard: true,
        osc99_notifications: true,
        ..Verified::default()
    });
    let summary = capabilities.summary();
    assert!(summary.synchronized_output);
    assert!(summary.kitty_keyboard_disambiguate);
    assert!(summary.osc99_notifications);
    assert!(!summary.semantic_clicks);
    assert!(!summary.legacy_clicks);
}

#[test]
fn ext_osc_env_enables_layer_canvas_and_shader_flags() {
    let none = Capabilities::portable().with_ext_osc(None);
    assert!(!none.ext_layers_44200);
    assert!(!none.ext_layer_cur_anchor);
    assert!(!none.ext_canvas_44300);
    assert!(!none.ext_layer_shaders_44205);

    let full =
        Capabilities::portable().with_ext_osc(Some("44000:1,44200:1,44205:1,44300:1,44401:1"));
    assert!(full.ext_layers_44200);
    assert!(full.ext_layer_cur_anchor);
    assert!(full.ext_canvas_44300);
    assert!(full.ext_layer_shaders_44205);
}

#[test]
fn merged_ext_osc_env_upgrades_missing_44200_and_preserves_existing_tokens() {
    let caps = Capabilities::portable().with_verified(Verified {
        ext_layers_44200: true,
        ext_canvas_44300: true,
        ext_layer_shaders_44205: true,
        ..Verified::default()
    });
    assert_eq!(
        caps.merged_ext_osc_env(None).as_deref(),
        Some("44000:1,44102:1,44200:1,44201:1,44202:1,44203:1,44300:1,44205:1")
    );
    let merged = caps
        .merged_ext_osc_env(Some("44000:1,44100:1,44101:1,44102:1,44400:1,44401:1"))
        .unwrap();
    assert!(merged.contains("44100:1"));
    assert!(merged.contains("44401:1"));
    assert!(merged.contains("44200:1"));
    assert!(merged.contains("44300:1"));
    assert!(merged.contains("44205:1"));
    assert!(
        caps.merged_ext_osc_env(Some(
            "44000:1,44102:1,44200:1,44201:1,44202:1,44203:1,44300:1,44205:1"
        ))
        .is_none()
    );
    let with_uikit = caps.with_verified(Verified {
        ext_uikit_44600: true,
        ..Verified::default()
    });
    let upgraded = with_uikit
        .merged_ext_osc_env(Some(
            "44000:1,44102:1,44200:1,44201:1,44202:1,44203:1,44300:1,44205:1",
        ))
        .unwrap();
    assert!(upgraded.contains("44600:1"));
}

#[test]
fn no_osc44xxx_value_parses_truthy_and_falsy_settings() {
    assert!(!no_osc44xxx_value(None));
    assert!(!no_osc44xxx_value(Some("")));
    assert!(!no_osc44xxx_value(Some("   ")));
    assert!(!no_osc44xxx_value(Some("0")));
    assert!(!no_osc44xxx_value(Some("false")));
    assert!(!no_osc44xxx_value(Some("FALSE")));
    assert!(!no_osc44xxx_value(Some("no")));
    assert!(!no_osc44xxx_value(Some("off")));
    assert!(no_osc44xxx_value(Some("1")));
    assert!(no_osc44xxx_value(Some("true")));
    assert!(no_osc44xxx_value(Some("yes")));
    assert!(no_osc44xxx_value(Some(" 1 ")));
}
