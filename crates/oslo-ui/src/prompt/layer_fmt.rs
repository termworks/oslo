//! Geometry and OSC formatting helpers for prompt layers.

use super::{PromptLayerChrome, PromptPillChrome};
use std::fmt::Write as _;

fn ends_with_visible_space(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut last_byte = None;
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
        last_byte = Some(bytes[i]);
        i += 1;
    }
    last_byte == Some(b' ')
}

pub(super) fn prompt_content_dims(prompt: &str) -> (usize, usize) {
    let mut max_w = 0usize;
    let mut rows = 0usize;
    for line in prompt.split('\n') {
        rows += 1;
        let mut w = crate::prompt::printed_width(line);
        if w > 1 && ends_with_visible_space(line) {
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
    pad_override: Option<(u8, u8)>,
    inner_box: bool,
    focused: bool,
    use_uikit: bool,
) -> String {
    let mut cfg = String::with_capacity(200);
    let _ = write!(cfg, "layer={name};z={z};pin=0;vis=1");
    if local_clip {
        cfg.push_str(";local=1;clip=1");
    }
    let _ = write!(cfg, ";rx={rx}c;ry=cur-{offset_up}c;rw={rw}c;rh={rh}c");
    let pad_x = pad_override.map(|p| p.0).or(chrome.pad_x);
    let pad_y = pad_override.map(|p| p.1).or(chrome.pad_y);
    if use_uikit {
        cfg.push_str(";panel_a=0;backdrop_blur=0;radius=0");
        if let Some(px) = pad_x {
            let _ = write!(cfg, ";pad_x={px}");
        }
        if let Some(py) = pad_y {
            let _ = write!(cfg, ";pad_y={py}");
        }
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
        let eff = if focused {
            a
        } else {
            ((u16::from(a) * 70) / 100) as u8
        };
        let _ = write!(cfg, ";panel_a={eff}");
    }
    if !inner_box && let Some(b) = chrome.backdrop_blur {
        let _ = write!(cfg, ";backdrop_blur={b}");
    }
    if !chrome.border.is_empty() {
        let _ = write!(cfg, ";border={}", chrome.border);
    }
    if let Some(ba) = chrome.border_a {
        let eff = if focused {
            ba
        } else {
            ((u16::from(ba) * 60) / 100) as u8
        };
        let _ = write!(cfg, ";border_a={eff}");
    }
    if let Some(bw) = chrome.border_w {
        let _ = write!(cfg, ";border_w={bw}");
    }
    if let Some(r) = chrome.radius {
        let eff_r = if inner_box { r.saturating_sub(2) } else { r };
        let _ = write!(cfg, ";radius={eff_r}");
    }
    if let Some(px) = pad_x {
        let _ = write!(cfg, ";pad_x={px}");
    }
    if let Some(py) = pad_y {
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
