//! Geometry and OSC formatting helpers for prompt layers.

use super::{PromptLayerChrome, PromptPillChrome, PromptUikitOverrides};
use std::fmt::Write as _;

fn strip_ansi(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'[' => {
                    i += 2;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                    continue;
                }
                b']' => {
                    i += 2;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                    continue;
                }
                _ => {}
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn trim_trailing_prompt_sigil(plain: &str) -> Option<&str> {
    let t = plain.trim_end_matches(' ');
    let last = t.chars().next_back()?;
    if !matches!(last, '$' | 'λ' | '#' | '❯' | '›' | '>') {
        return None;
    }
    let before_sigil = &t[..t.len() - last.len_utf8()];
    let before_ws = before_sigil.trim_end_matches(' ');
    let body = before_ws.strip_suffix('|').unwrap_or(before_sigil);
    if body.trim().is_empty() {
        return None;
    }
    Some(body)
}

pub(super) fn prompt_content_dims(prompt: &str) -> (usize, usize) {
    let mut max_w = 0usize;
    let mut rows = 0usize;
    for line in prompt.split('\n') {
        rows += 1;
        let plain = strip_ansi(line);
        let eff = trim_trailing_prompt_sigil(&plain).unwrap_or(plain.as_str());
        let mut w = crate::prompt::printed_width(eff);
        if eff == plain.as_str() && w > 1 && plain.ends_with(' ') {
            w -= 1;
        }
        max_w = max_w.max(w);
    }
    (max_w, rows.max(1))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_cfg(
    name: &str,
    z: i16,
    local_clip: bool,
    rx: usize,
    offset_up: usize,
    rw: usize,
    rh: usize,
    chrome: &PromptLayerChrome,
    inner_box: bool,
    use_uikit: bool,
) -> String {
    let mut cfg = String::with_capacity(200);
    let _ = write!(cfg, "layer={name};z={z};pin=0;vis=1");
    if local_clip {
        cfg.push_str(";local=1;clip=1");
    }
    let _ = write!(cfg, ";rx={rx}c;ry=cur-{offset_up}c;rw={rw}c;rh={rh}c");
    if use_uikit {
        cfg.push_str(";panel_a=0;backdrop_blur=0;radius=0;pad_x=0;pad_y=0");
        return cfg;
    }
    if !chrome.panel_bg.is_empty() {
        let _ = write!(cfg, ";panel_bg={}", chrome.panel_bg);
    }
    if !chrome.panel_bg2.is_empty() {
        let _ = write!(cfg, ";panel_bg2={}", chrome.panel_bg2);
    }
    if !chrome.panel_grad.is_empty() {
        let _ = write!(cfg, ";panel_grad={}", chrome.panel_grad);
    }
    if let Some(a) = chrome.panel_a {
        let _ = write!(cfg, ";panel_a={a}");
    }
    if !inner_box && let Some(b) = chrome.backdrop_blur {
        let _ = write!(cfg, ";backdrop_blur={b}");
    }
    if !chrome.border.is_empty() {
        let _ = write!(cfg, ";border={}", chrome.border);
    }
    if let Some(ba) = chrome.border_a {
        let _ = write!(cfg, ";border_a={ba}");
    }
    if let Some(bw) = chrome.border_w {
        let _ = write!(cfg, ";border_w={bw}");
    }
    if let Some(r) = chrome.radius {
        let eff_r = if inner_box { r.saturating_sub(2) } else { r };
        let _ = write!(cfg, ";radius={eff_r}");
    }
    if let Some(px) = chrome.pad_x {
        let _ = write!(cfg, ";pad_x={px}");
    }
    if let Some(py) = chrome.pad_y {
        let _ = write!(cfg, ";pad_y={py}");
    }
    if !inner_box {
        if let Some(sb) = chrome.shadow_blur
            && sb > 0
        {
            let _ = write!(cfg, ";shadow={sb}");
        }
        if !chrome.shadow.is_empty() {
            let _ = write!(cfg, ";shadow_rgb={}", chrome.shadow);
        }
        if let Some(sa) = chrome.shadow_a {
            let _ = write!(cfg, ";shadow_a={sa}");
        }
        if let Some(sx) = chrome.shadow_x {
            let _ = write!(cfg, ";shadow_dx={sx}");
        }
        if let Some(sy) = chrome.shadow_y {
            let _ = write!(cfg, ";shadow_dy={sy}");
        }
    }
    cfg
}

/// Build an `OSC 44600;set` payload carrying the semantic role plus any explicit `layer.uikit` overrides.
pub(super) fn build_uikit_set(
    id: &str,
    default_role: &str,
    layer: &str,
    z: i16,
    uikit: &PromptUikitOverrides,
) -> String {
    let role = if uikit.role.is_empty() {
        default_role
    } else {
        uikit.role.as_str()
    };
    let mut uk = String::with_capacity(160);
    let _ = write!(
        uk,
        "set;id={id};role={role};layer={layer};z={z};state=focused"
    );
    if !uikit.bg.is_empty() {
        let _ = write!(uk, ";bg={}", uikit.bg);
    }
    if let Some(a) = uikit.panel_a {
        let _ = write!(uk, ";panel_a={a}");
    }
    if let Some(b) = uikit.blur {
        let _ = write!(uk, ";blur={b}");
    }
    if !uikit.border.is_empty() {
        let _ = write!(uk, ";border={}", uikit.border);
    }
    if let Some(ba) = uikit.border_a {
        let _ = write!(uk, ";border_a={ba}");
    }
    if let Some(bw) = uikit.border_w {
        let _ = write!(uk, ";border_w={bw}");
    }
    if let Some(r) = uikit.radius {
        let _ = write!(uk, ";radius={r}");
    }
    if let Some(px) = uikit.pad_x {
        let _ = write!(uk, ";pad_x={px}");
    }
    if let Some(py) = uikit.pad_y {
        let _ = write!(uk, ";pad_y={py}");
    }
    if let Some(sb) = uikit.shadow {
        let _ = write!(uk, ";shadow={sb}");
    }
    if let Some(sa) = uikit.shadow_a {
        let _ = write!(uk, ";shadow_a={sa}");
    }
    if !uikit.decor.is_empty() {
        let _ = write!(uk, ";decor={}", uikit.decor);
    }
    uk
}

pub(super) fn build_pills(layer: &str, prefix: &str, pills: &[PromptPillChrome]) -> String {
    let mut out = String::new();
    for (i, pill) in pills.iter().enumerate() {
        if pill.len == 0 {
            continue;
        }
        let _ = write!(
            out,
            "\x1b]44300;rect;id={prefix}{i};layer={layer};z=-1;pin=0;x={};y=0;w={};h=1",
            pill.col, pill.len
        );
        if !pill.bg.is_empty() {
            let _ = write!(out, ";fill={}", pill.bg);
        }
        if pill.alpha > 0 {
            let _ = write!(out, ";fa={}", pill.alpha);
        }
        if pill.radius > 0 {
            let _ = write!(out, ";r={}", pill.radius);
        }
        if !pill.border.is_empty() {
            let _ = write!(out, ";stroke={}", pill.border);
        }
        if pill.border_a > 0 {
            let _ = write!(out, ";sa={}", pill.border_a);
        }
        if pill.border_w > 0 {
            let _ = write!(out, ";sw={}", pill.border_w);
        }
        out.push_str("\x1b\\");
    }
    out
}
