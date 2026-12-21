//! Frames a prompt tool hands over all at once, and the clock that plays them.
//!
//! A tool asked for one frame per draw is a process per frame: at ten frames a second that is ten
//! spawns a second, for as long as the shell is open, to turn one glyph. Asked for a *filmstrip* it
//! is one spawn, and the playing is arithmetic — which is what this file is.
//!
//! # The horizon is what keeps it honest
//!
//! Frames are drawn ahead of time, so everything they show is a guess about the future: a branch
//! may change, a command may fail. The tool is told how far ahead to draw and the strip is thrown
//! away when that long has passed, so a wrong guess lasts one horizon rather than the session.
//! Inside it the strip repeats, because a cycle shorter than the horizon is an animation and not a
//! one-shot.
//!
//! # A tool that does not speak it is not broken by it
//!
//! Anything that is not a filmstrip is the prompt itself, exactly as before — see [`absorb`].
//! starship and hexe print a prompt and always will.

use oslo_ui::prompt::layer::{
    PromptLayerChrome, PromptPillChrome, PromptSlotMeta, PromptUikitOverrides,
};
use oslo_ui::prompt::parts::SlotRegion;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

struct FrameEntry {
    text: String,
    hold: Duration,
    meta: Option<PromptSlotMeta>,
    regions: Vec<SlotRegion>,
}

pub(super) struct Strip {
    frames: Vec<FrameEntry>,
    began: Instant,
    horizon: Duration,
    sig: Vec<String>,
}

impl Strip {
    /// The frame due now, or `None` once the horizon has passed.
    fn due(&self) -> Option<(&str, Option<&PromptSlotMeta>, &[SlotRegion])> {
        let elapsed = self.began.elapsed();
        if elapsed >= self.horizon || self.frames.is_empty() {
            return None;
        }
        let cycle: Duration = self.frames.iter().map(|f| f.hold).sum();
        if cycle.is_zero() {
            return self
                .frames
                .first()
                .map(|f| (f.text.as_str(), f.meta.as_ref(), f.regions.as_slice()));
        }
        let mut at = Duration::from_nanos((elapsed.as_nanos() % cycle.as_nanos()) as u64);
        for frame in &self.frames {
            if at < frame.hold {
                return Some((
                    frame.text.as_str(),
                    frame.meta.as_ref(),
                    frame.regions.as_slice(),
                ));
            }
            at -= frame.hold;
        }
        self.frames
            .last()
            .map(|f| (f.text.as_str(), f.meta.as_ref(), f.regions.as_slice()))
    }
}

fn json_str(obj: &serde_json::Value, key: &str) -> String {
    obj.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

fn json_u8(obj: &serde_json::Value, key: &str) -> Option<u8> {
    obj.get(key)
        .and_then(|v| v.as_i64())
        .map(|n| n.clamp(0, 255) as u8)
}

fn json_i8(obj: &serde_json::Value, key: &str) -> Option<i8> {
    obj.get(key)
        .and_then(|v| v.as_i64())
        .map(|n| n.clamp(-128, 127) as i8)
}

fn json_i16(obj: &serde_json::Value, key: &str) -> Option<i16> {
    obj.get(key)
        .and_then(|v| v.as_i64())
        .map(|n| n.clamp(-32768, 32767) as i16)
}

fn parse_uikit(val: &serde_json::Value) -> PromptUikitOverrides {
    let Some(u) = val.get("uikit").filter(|v| v.is_object()) else {
        return PromptUikitOverrides::default();
    };
    let pad = json_u8(u, "pad");
    PromptUikitOverrides {
        role: json_str(u, "role"),
        decor: json_str(u, "decor"),
        bg: {
            let b = json_str(u, "bg");
            if b.is_empty() {
                json_str(u, "panel_bg")
            } else {
                b
            }
        },
        panel_a: json_u8(u, "panel_a").or_else(|| json_u8(u, "a")),
        blur: json_u8(u, "blur").or_else(|| json_u8(u, "backdrop_blur")),
        border: {
            let b = json_str(u, "border");
            if b.is_empty() {
                json_str(u, "border_rgb")
            } else {
                b
            }
        },
        border_a: json_u8(u, "border_a"),
        border_w: json_u8(u, "border_w"),
        radius: json_u8(u, "radius").or_else(|| json_u8(u, "r")),
        pad_x: json_u8(u, "pad_x").or(pad),
        pad_y: json_u8(u, "pad_y").or(pad),
        shadow: json_u8(u, "shadow"),
        shadow_a: json_u8(u, "shadow_a"),
    }
}

fn parse_chrome(val: &serde_json::Value) -> Option<PromptLayerChrome> {
    let obj = val.as_object()?;
    if obj.is_empty() {
        return None;
    }
    let enabled = val.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
    let pad = json_u8(val, "pad");
    Some(PromptLayerChrome {
        enabled,
        mode: json_str(val, "mode"),
        width: json_str(val, "width"),
        z: json_i16(val, "z"),
        panel_bg: json_str(val, "panel_bg"),
        panel_bg2: json_str(val, "panel_bg2"),
        panel_grad: json_str(val, "panel_grad"),
        panel_a: json_u8(val, "panel_a"),
        backdrop_blur: json_u8(val, "backdrop_blur").or_else(|| json_u8(val, "blur")),
        border: {
            let b = json_str(val, "border");
            if b.is_empty() {
                json_str(val, "border_rgb")
            } else {
                b
            }
        },
        border_a: json_u8(val, "border_a"),
        border_w: json_u8(val, "border_w"),
        radius: json_u8(val, "radius").or_else(|| json_u8(val, "r")),
        pad_x: json_u8(val, "pad_x").or(pad),
        pad_y: json_u8(val, "pad_y").or(pad),
        shadow: {
            let s = json_str(val, "shadow_rgb");
            if s.is_empty() {
                json_str(val, "shadow")
            } else {
                s
            }
        },
        shadow_a: json_u8(val, "shadow_a"),
        shadow_x: json_i8(val, "shadow_x").or_else(|| json_i8(val, "shadow_dx")),
        shadow_y: json_i8(val, "shadow_y").or_else(|| json_i8(val, "shadow_dy")),
        shadow_blur: json_u8(val, "shadow").or_else(|| json_u8(val, "shadow_blur")),
        shader: json_str(val, "shader"),
        uikit: parse_uikit(val),
    })
}

fn parse_pills(val: &serde_json::Value) -> Vec<PromptPillChrome> {
    let Some(list) = val.as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| {
            let len = item
                .get("width")
                .or_else(|| item.get("len"))
                .and_then(|v| v.as_u64())? as usize;
            if len == 0 {
                return None;
            }
            let col = item
                .get("x")
                .or_else(|| item.get("col"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as usize;
            let bg = {
                let f = json_str(item, "fill");
                if f.is_empty() {
                    json_str(item, "bg")
                } else {
                    f
                }
            };
            Some(PromptPillChrome {
                col,
                len,
                bg,
                alpha: json_u8(item, "a")
                    .or_else(|| json_u8(item, "alpha"))
                    .unwrap_or(0),
                radius: json_u8(item, "r")
                    .or_else(|| json_u8(item, "radius"))
                    .unwrap_or(0),
                pad_x: json_u8(item, "pad_x").unwrap_or(0),
                pad_y: json_u8(item, "pad_y").unwrap_or(0),
                border: json_str(item, "border"),
                border_a: json_u8(item, "border_a").unwrap_or(0),
                border_w: json_u8(item, "border_w").unwrap_or(0),
            })
        })
        .collect()
}

fn parse_regions(val: &serde_json::Value) -> Vec<SlotRegion> {
    let Some(list) = val.as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| {
            let id = json_str(item, "id");
            let col = item
                .get("x")
                .or_else(|| item.get("col"))
                .and_then(|v| v.as_u64())? as usize;
            let row = item
                .get("y")
                .or_else(|| item.get("row"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as usize;
            let len = item
                .get("width")
                .or_else(|| item.get("len"))
                .and_then(|v| v.as_u64())? as usize;
            if id.is_empty() || len == 0 {
                return None;
            }
            Some(SlotRegion {
                id,
                value: json_str(item, "value"),
                row,
                col,
                len,
            })
        })
        .collect()
}

fn parse_slot_meta(obj: &serde_json::Value) -> Option<PromptSlotMeta> {
    let layer = obj.get("layer").and_then(parse_chrome);
    let pills = obj.get("pills").map(parse_pills).unwrap_or_default();
    if layer.is_none() && pills.is_empty() {
        None
    } else {
        Some(PromptSlotMeta { layer, pills })
    }
}

/// Parse a single `--layer-meta` JSON response (`{"mode":"line","text":...,"layer":...,"regions":...}`).
pub(super) fn parse_layer_meta(
    out: &str,
) -> Option<(String, Option<PromptSlotMeta>, Vec<SlotRegion>)> {
    let trimmed = out.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    if parsed.get("frames").is_some() {
        return None;
    }
    let has_meta_keys = parsed.get("layer").is_some()
        || parsed.get("pills").is_some()
        || parsed.get("regions").is_some()
        || parsed.get("mode").and_then(|v| v.as_str()) == Some("line");
    if !has_meta_keys {
        return None;
    }
    let text = parsed.get("text")?.as_str()?.to_string();
    let meta = parse_slot_meta(&parsed);
    let regions = parsed.get("regions").map(parse_regions).unwrap_or_default();
    Some((text, meta, regions))
}

/// A filmstrip reply: `{"frames":[{"text":…,"next_frame_ms":N}, …]}`.
pub(super) fn parse_strip(out: &str, horizon: Duration) -> Option<Strip> {
    let parsed: serde_json::Value = serde_json::from_str(out.trim()).ok()?;
    let list = parsed.get("frames")?.as_array()?;
    let mut frames = Vec::with_capacity(list.len());
    for frame in list {
        let text = frame.get("text")?.as_str()?.to_string();
        let hold = frame
            .get("next_frame_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let meta = parse_slot_meta(frame);
        let regions = frame.get("regions").map(parse_regions).unwrap_or_default();
        frames.push(FrameEntry {
            text,
            hold: Duration::from_millis(hold),
            meta,
            regions,
        });
    }
    (!frames.is_empty()).then_some(Strip {
        frames,
        began: Instant::now(),
        horizon,
        sig: Vec::new(),
    })
}

fn meta_cache() -> &'static Mutex<HashMap<String, Option<PromptSlotMeta>>> {
    static META: OnceLock<Mutex<HashMap<String, Option<PromptSlotMeta>>>> = OnceLock::new();
    META.get_or_init(|| Mutex::new(HashMap::new()))
}

fn region_cache() -> &'static Mutex<HashMap<String, Vec<SlotRegion>>> {
    static REGIONS: OnceLock<Mutex<HashMap<String, Vec<SlotRegion>>>> = OnceLock::new();
    REGIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn publish_cached_meta(slot: &str, key: &str) {
    if slot.is_empty() {
        return;
    }
    if let Ok(guard) = meta_cache().lock()
        && let Some(meta) = guard.get(key)
    {
        oslo_ui::prompt::layer::publish_slot(slot, meta.clone());
    }
    if let Ok(guard) = region_cache().lock()
        && let Some(regions) = guard.get(key)
    {
        oslo_ui::prompt::parts::publish_regions(slot, regions.clone());
    }
}

pub(super) fn absorb(
    slot: &str,
    key: &str,
    out: String,
    horizon: Option<Duration>,
    sig: Vec<String>,
) -> String {
    if let Some(horizon) = horizon
        && let Some(mut strip) = parse_strip(&out, horizon)
    {
        strip.sig = sig;
        let (text, meta, regions) = strip
            .due()
            .map(|(t, m, r)| (t.to_string(), m.cloned(), r.to_vec()))
            .unwrap_or_default();
        if !slot.is_empty() {
            oslo_ui::prompt::layer::publish_slot(slot, meta.clone());
            oslo_ui::prompt::parts::publish_regions(slot, regions.clone());
        }
        if let Ok(mut guard) = meta_cache().lock() {
            guard.insert(key.to_string(), meta);
        }
        if let Ok(mut guard) = region_cache().lock() {
            guard.insert(key.to_string(), regions);
        }
        if let Ok(mut held) = strips().lock() {
            held.insert(key.to_string(), strip);
        }
        remember(key, text.clone());
        return text;
    }
    if let Some((text, meta, regions)) = parse_layer_meta(&out) {
        if !slot.is_empty() {
            oslo_ui::prompt::layer::publish_slot(slot, meta.clone());
            oslo_ui::prompt::parts::publish_regions(slot, regions.clone());
        }
        if let Ok(mut guard) = meta_cache().lock() {
            guard.insert(key.to_string(), meta);
        }
        if let Ok(mut guard) = region_cache().lock() {
            guard.insert(key.to_string(), regions);
        }
        remember(key, text.clone());
        return text;
    }
    if !slot.is_empty() {
        oslo_ui::prompt::layer::publish_slot(slot, None);
        oslo_ui::prompt::parts::publish_regions(slot, Vec::new());
    }
    if let Ok(mut guard) = meta_cache().lock() {
        guard.insert(key.to_string(), None);
    }
    if let Ok(mut guard) = region_cache().lock() {
        guard.insert(key.to_string(), Vec::new());
    }
    remember(key, out.clone());
    out
}

fn cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn remembered(key: &str) -> Option<String> {
    cache().lock().ok()?.get(key).cloned()
}

pub(super) fn remember(key: &str, value: String) {
    if let Ok(mut c) = cache().lock() {
        c.insert(key.to_string(), value);
    }
}

pub(super) fn strips() -> &'static Mutex<HashMap<String, Strip>> {
    static STRIPS: OnceLock<Mutex<HashMap<String, Strip>>> = OnceLock::new();
    STRIPS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn clear_strip_and_meta() {
    if let Ok(mut c) = cache().lock() {
        c.clear();
    }
    if let Ok(mut held) = strips().lock() {
        held.clear();
    }
    if let Ok(mut guard) = meta_cache().lock() {
        guard.clear();
    }
    if let Ok(mut guard) = region_cache().lock() {
        guard.clear();
    }
}

pub(super) fn playing(slot: &str, key: &str, sig: &[String]) -> Option<String> {
    let held = strips().lock().ok()?;
    let strip = held.get(key)?;
    if strip.sig != sig {
        return None;
    }
    let (text, meta, regions) = strip.due()?;
    if !slot.is_empty() {
        oslo_ui::prompt::layer::publish_slot(slot, meta.cloned());
        oslo_ui::prompt::parts::publish_regions(slot, regions.to_vec());
    }
    Some(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filmstrip_is_recognised_and_anything_else_is_not() {
        let strip = parse_strip(
            r#"{"frames":[{"text":"a","next_frame_ms":100},{"text":"b","next_frame_ms":100}]}"#,
            Duration::from_millis(1000),
        )
        .expect("two frames");
        assert_eq!(strip.frames.len(), 2);
        assert_eq!(strip.frames[0].hold, Duration::from_millis(100));

        assert!(parse_strip("\u{1b}[32m~/src\u{1b}[0m", Duration::from_millis(1000)).is_none());
        assert!(parse_strip("{\"frames\":[]}", Duration::from_millis(1000)).is_none());
    }

    #[test]
    fn playback_wraps_within_the_cycle_and_stops_at_the_horizon() {
        let mk = |t: &str| FrameEntry {
            text: t.to_string(),
            hold: Duration::from_millis(100),
            meta: None,
            regions: Vec::new(),
        };
        let strip = Strip {
            frames: vec![mk("a"), mk("b")],
            began: Instant::now() - Duration::from_millis(250),
            horizon: Duration::from_millis(1000),
            sig: Vec::new(),
        };
        assert_eq!(strip.due().map(|(t, _, _)| t), Some("a"));

        let mid = Strip {
            frames: vec![mk("a"), mk("b")],
            began: Instant::now() - Duration::from_millis(150),
            horizon: Duration::from_millis(1000),
            sig: Vec::new(),
        };
        assert_eq!(mid.due().map(|(t, _, _)| t), Some("b"));

        let spent = Strip {
            frames: vec![mk("a"), mk("b")],
            began: Instant::now() - Duration::from_millis(1200),
            horizon: Duration::from_millis(1000),
            sig: Vec::new(),
        };
        assert!(spent.due().is_none());
    }

    #[test]
    fn parses_single_layer_meta_json_with_pills() {
        let raw = r##"{"mode":"line","text":"~/src > ","layer":{"panel_bg":"#1e1e2e","backdrop_blur":18,"radius":10},"pills":[{"x":0,"width":5,"fill":"#313244","a":85,"r":6}],"regions":[{"id":"directory","x":0,"y":0,"width":5,"height":1,"value":"/home/me/src"}]}"##;
        let (text, meta, regions) = parse_layer_meta(raw).expect("layer meta json");
        assert_eq!(text, "~/src > ");
        let meta = meta.expect("slot meta");
        let chrome = meta.layer.expect("layer chrome");
        assert_eq!(chrome.panel_bg, "#1e1e2e");
        assert_eq!(chrome.backdrop_blur, Some(18));
        assert_eq!(chrome.radius, Some(10));
        assert_eq!(meta.pills.len(), 1);
        assert_eq!(meta.pills[0].len, 5);
        assert_eq!(meta.pills[0].bg, "#313244");
        assert_eq!(meta.pills[0].alpha, 85);
        assert_eq!(meta.pills[0].radius, 6);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].id, "directory");
        assert_eq!(regions[0].value, "/home/me/src");
        assert!(parse_layer_meta("~/plain > ").is_none());
    }
}
