//! `oslo.prompt`, and the helpers a prompt function needs.
//!
//! A prompt is a Lua function, not a format string. `PS1`'s escapes are a small language that has
//! to grow a new letter for every new thing anyone wants in a prompt; a function needs nothing
//! added to it to call `oslo.git.branch()` or to count something itself.
//!
//! ```lua
//! oslo.prompt.left = function()
//!   return oslo.ui.style(oslo.path.shorten(oslo.fs.cwd()), "blue") .. " > "
//! end
//! oslo.prompt.right = function() return oslo.ui.style(os.date("%H:%M"), "brightblack") end
//! ```
//!
//! A string works too, for a prompt that never changes.

use super::util::{ok, put, text};
use crate::lua::engine::Registry;
use oslo_base::value::LuaError;
use oslo_base::value::{Table, Value};
use oslo_ui::theme::{self, Color, Style};
use std::rc::Rc;

/// Registry keys the prompt lives under.
pub(crate) const TOP_LEFT: &str = "prompt.top_left";
pub(crate) const TOP_RIGHT: &str = "prompt.top_right";
pub(crate) const LEFT: &str = "prompt.left";
pub(crate) const RIGHT: &str = "prompt.right";
pub(crate) const FOOTER: &str = "prompt.footer";
pub(crate) const STYLE: &str = "prompt.style";
pub(crate) const POSITION: &str = "prompt.position";
pub(crate) const CLICKS: &str = "prompt.clicks";
pub(crate) const ON_CLICK: &str = "prompt.on_click";
pub(crate) const GAP: &str = "prompt.gap";
pub(crate) const DIVIDER: &str = "prompt.divider";
pub(crate) const CONTINUATION: &str = "prompt.continuation";
/// What the prompt is redrawn as once its line has been accepted.
///
/// A "transient" prompt: the full prompt while you are typing, something short above the output
/// afterwards, so a screen of history is not three-quarters prompt. zsh users build this by
/// aliasing ZLE widgets — oh-my-posh wraps `zle-line-init` and calls `.recursive-edit` itself,
/// powerlevel10k wraps `zle-line-finish` — several hundred lines of editor surgery between them.
///
/// It is a render key here because the shell owns its own line editor and can simply redraw. Unset
/// means "leave the prompt as it was", which is what every shell does today.
pub(crate) const TRANSIENT: &str = "prompt.transient";
/// What the terminal's title bar and tab are named.
///
/// fish's `fish_title`, and the reason it is a function rather than a setting: the answer is
/// different at a prompt and while something is running. oslo picked both for you until now — the
/// directory, then the command's first word — which is a sensible default and not something a
/// config could argue with. A multiplexer naming tabs cares a great deal.
///
/// Called with `command` set while a command is in flight and `nil` at a prompt.
pub(crate) const TITLE: &str = "prompt.title";
pub(crate) const LAYER: &str = "prompt.layer";

/// Add `oslo.prompt`, `oslo.git` and `oslo.path.shorten`.
pub fn install(oslo: &mut Table, _ui: &mut Table, registry: &Registry) {
    oslo.set_str("prompt", build(registry));
    // **`oslo.ui.style` is not installed here.** It used to be, and `ui::prompt` installs one of
    // the same name *after* this runs — so this one was overwritten before any config could reach
    // it, and had been dead for as long as both existed. The survivor does everything this did and
    // more (borders, padding, width), and now accepts this one's two-argument call shape too.
    oslo.set_str("git", super::git::build());
    // The fine-grained shape: a prompt as a list of named, prioritised pieces rather than one
    // opaque string. See `super::segment`.
    oslo.set_str("segment", super::segment::constructor());
    oslo.set_str("theme", theme_table());
}

/// The `oslo.prompt` table.
///
/// Deliberately **empty**, with both `__index` and `__newindex`. Lua only consults `__newindex`
/// for a key the table does not already have — so pre-filling `left` with a setter function, which
/// was the first shape this took, meant `oslo.prompt.left = f` quietly replaced that field and
/// never reached the registry at all. The prompt simply never changed, and nothing said why.
fn build_on_click_table(registry: &Registry) -> Value {
    let table = Rc::new(std::cell::RefCell::new(Table::new()));
    let mut meta = Table::new();

    let for_read = Rc::clone(registry);
    meta.set(
        Value::str("__index"),
        super::util::native("oslo.prompt.on_click.__index", move |_, args| {
            let Some(Value::Str(region)) = args.get(1) else {
                return ok(Value::Nil);
            };
            let val = for_read
                .borrow()
                .get(ON_CLICK)
                .and_then(|v| match v {
                    Value::Table(t) => Some(t.borrow().get_str(region)),
                    _ => None,
                })
                .unwrap_or(Value::Nil);
            ok(val)
        }),
    );

    let for_write = Rc::clone(registry);
    meta.set(
        Value::str("__newindex"),
        super::util::native("oslo.prompt.on_click.__newindex", move |_, args| {
            let Some(Value::Str(region)) = args.get(1) else {
                return Err(LuaError::new(
                    "oslo.prompt.on_click: the region key must be a string",
                ));
            };
            let val = args.get(2).cloned().unwrap_or(Value::Nil);
            let mut reg = for_write.borrow_mut();
            let entry = reg
                .entry(ON_CLICK.to_string())
                .or_insert_with(|| Value::Table(Rc::new(std::cell::RefCell::new(Table::new()))));
            if let Value::Table(t) = entry {
                t.borrow_mut().set_str(region, val);
                let any = t
                    .borrow()
                    .pairs()
                    .into_iter()
                    .any(|(_, v)| !matches!(v, Value::Nil));
                oslo_ui::prompt::parts::set_has_click_handlers(any);
            }
            ok(Value::Bool(true))
        }),
    );

    table.borrow_mut().metatable = Some(Rc::new(std::cell::RefCell::new(meta)));
    Value::Table(table)
}

fn build(registry: &Registry) -> Value {
    let table = Rc::new(std::cell::RefCell::new(Table::new()));
    let mut meta = Table::new();

    let for_read = Rc::clone(registry);
    meta.set(
        Value::str("__index"),
        super::util::native("oslo.prompt.__index", move |_, args| {
            let Some(Value::Str(field)) = args.get(1) else {
                return ok(Value::Nil);
            };
            match key_for(field) {
                Some(ON_CLICK) => ok(build_on_click_table(&for_read)),
                Some(key) => ok(for_read.borrow().get(key).cloned().unwrap_or(Value::Nil)),
                None => ok(Value::Nil),
            }
        }),
    );

    let for_write = Rc::clone(registry);
    meta.set(
        Value::str("__newindex"),
        super::util::native("oslo.prompt.__newindex", move |_, args| {
            let Some(Value::Str(field)) = args.get(1) else {
                return Err(LuaError::new("oslo.prompt: the field must be a name"));
            };
            let Some(key) = key_for(field) else {
                return Err(LuaError::new(format!(
                    "oslo.prompt.{field} is not a prompt; the prompts are style, top_left, \
                     top_right, left, right, footer, position, clicks, on_click, gap, divider, \
                     continuation, transient, title and layer"
                )));
            };
            match args.get(2) {
                Some(value) if !matches!(value, Value::Nil) => {
                    if key == LAYER {
                        apply_layer_config(value);
                    } else if key == STYLE {
                        apply_style_config(value);
                    } else if key == POSITION {
                        apply_position_config(value);
                    } else if key == CLICKS {
                        apply_clicks_config(value);
                    } else if key == FOOTER {
                        apply_footer_config(value);
                    } else if key == GAP {
                        apply_gap_config(value);
                    } else if key == DIVIDER {
                        apply_divider_config(value);
                    } else if key == ON_CLICK {
                        let any = matches!(value, Value::Table(t) if t
                            .borrow()
                            .pairs()
                            .into_iter()
                            .any(|(_, v)| !matches!(v, Value::Nil)));
                        oslo_ui::prompt::parts::set_has_click_handlers(any);
                    }
                    for_write
                        .borrow_mut()
                        .insert(key.to_string(), value.clone());
                }
                _ => {
                    if key == LAYER {
                        oslo_ui::prompt::layer::set_config(
                            oslo_ui::prompt::layer::PromptLayerMode::Auto,
                            None,
                        );
                    } else if key == STYLE {
                        oslo_ui::prompt::parts::set_style(
                            oslo_ui::prompt::parts::PromptStyle::Classic,
                        );
                    } else if key == POSITION {
                        oslo_ui::prompt::parts::set_position(
                            oslo_ui::prompt::parts::PromptPosition::Top,
                        );
                    } else if key == CLICKS {
                        oslo_ui::prompt::parts::set_click_mode(
                            oslo_ui::prompt::parts::PromptClickMode::Auto,
                        );
                    } else if key == FOOTER {
                        oslo_ui::prompt::parts::set_footer_mode(
                            oslo_ui::prompt::parts::PromptFooterMode::Off,
                        );
                    } else if key == GAP {
                        oslo_ui::prompt::parts::set_block_gap(0);
                    } else if key == DIVIDER {
                        oslo_ui::prompt::parts::set_divider(false);
                    } else if key == ON_CLICK {
                        oslo_ui::prompt::parts::set_has_click_handlers(false);
                    }
                    for_write.borrow_mut().remove(key);
                }
            }
            ok(Value::Bool(true))
        }),
    );

    table.borrow_mut().metatable = Some(Rc::new(std::cell::RefCell::new(meta)));
    Value::Table(table)
}

/// The registry key a `oslo.prompt` field maps to.
fn key_for(field: &str) -> Option<&'static str> {
    match field {
        "top_left" => Some(TOP_LEFT),
        "top_right" => Some(TOP_RIGHT),
        "left" => Some(LEFT),
        "right" => Some(RIGHT),
        "footer" => Some(FOOTER),
        "style" => Some(STYLE),
        "position" => Some(POSITION),
        "clicks" => Some(CLICKS),
        "on_click" => Some(ON_CLICK),
        "gap" => Some(GAP),
        "divider" => Some(DIVIDER),
        "continuation" => Some(CONTINUATION),
        "transient" => Some(TRANSIENT),
        "title" => Some(TITLE),
        "layer" => Some(LAYER),
        _ => None,
    }
}

fn apply_style_config(value: &Value) {
    use oslo_ui::prompt::parts::{PromptStyle, set_style};
    let s = match value {
        Value::Str(s) if s.as_ref() == "modern" => PromptStyle::Modern,
        _ => PromptStyle::Classic,
    };
    set_style(s);
}

fn apply_position_config(value: &Value) {
    use oslo_ui::prompt::parts::{PromptPosition, set_position};
    let pos = match value {
        Value::Str(s) if s.as_ref() == "bottom" => PromptPosition::Bottom,
        Value::Str(s) if s.as_ref() == "bottom-chat" || s.as_ref() == "bottom_chat" => {
            PromptPosition::BottomChat
        }
        _ => PromptPosition::Top,
    };
    set_position(pos);
}

fn apply_clicks_config(value: &Value) {
    use oslo_ui::prompt::parts::{PromptClickMode, set_click_mode};
    let mode = match value {
        Value::Bool(false) => PromptClickMode::Off,
        Value::Bool(true) => PromptClickMode::Semantic,
        Value::Str(s) => match s.as_ref() {
            "off" | "none" => PromptClickMode::Off,
            "semantic" => PromptClickMode::Semantic,
            "legacy" => PromptClickMode::Legacy,
            _ => PromptClickMode::Auto,
        },
        _ => PromptClickMode::Auto,
    };
    set_click_mode(mode);
}

fn apply_footer_config(value: &Value) {
    use oslo_ui::prompt::parts::{PromptFooterMode, set_footer_mode};
    let mode = match value {
        Value::Bool(false) => PromptFooterMode::Off,
        Value::Bool(true) => PromptFooterMode::Auto,
        Value::Str(s) if s.as_ref() == "auto" => PromptFooterMode::Auto,
        Value::Str(s) if s.as_ref() == "off" || s.is_empty() => PromptFooterMode::Off,
        _ => PromptFooterMode::Custom,
    };
    set_footer_mode(mode);
}

fn apply_gap_config(value: &Value) {
    use oslo_ui::prompt::parts::set_block_gap;
    let rows = match value {
        Value::Bool(true) => 1,
        Value::Bool(false) => 0,
        Value::Number(n) => n.as_int().unwrap_or(0).clamp(0, 2) as u8,
        _ => 0,
    };
    set_block_gap(rows);
}

fn apply_divider_config(value: &Value) {
    use oslo_ui::prompt::parts::set_divider;
    let enabled = match value {
        Value::Bool(b) => *b,
        Value::Str(s) => !s.is_empty() && s.as_ref() != "off" && s.as_ref() != "false",
        _ => false,
    };
    set_divider(enabled);
}

fn apply_layer_config(value: &Value) {
    use oslo_ui::prompt::layer::{PromptLayerChrome, PromptLayerMode, set_config};
    match value {
        Value::Bool(false) => set_config(PromptLayerMode::Off, None),
        Value::Bool(true) => set_config(PromptLayerMode::On, None),
        Value::Str(s) => {
            let mode = match s.as_ref() {
                "off" => PromptLayerMode::Off,
                "on" => PromptLayerMode::On,
                _ => PromptLayerMode::Auto,
            };
            set_config(mode, None);
        }
        Value::Table(t) => {
            let t = t.borrow();
            let mode = match t.get_str("mode") {
                Value::Str(s) if s.as_ref() == "off" => PromptLayerMode::Off,
                Value::Str(s) if s.as_ref() == "on" => PromptLayerMode::On,
                _ => PromptLayerMode::Auto,
            };
            let str_of = |k: &str| match t.get_str(k) {
                Value::Str(s) => s.to_string(),
                _ => String::new(),
            };
            let u8_of = |k: &str| match t.get_str(k) {
                Value::Number(n) => n.as_int().map(|v| v.clamp(0, 255) as u8),
                _ => None,
            };
            let i8_of = |k: &str| match t.get_str(k) {
                Value::Number(n) => n.as_int().map(|v| v.clamp(-128, 127) as i8),
                _ => None,
            };
            let i16_of = |k: &str| match t.get_str(k) {
                Value::Number(n) => n.as_int().map(|v| v.clamp(-32768, 32767) as i16),
                _ => None,
            };
            let chrome = PromptLayerChrome {
                enabled: !matches!(t.get_str("enabled"), Value::Bool(false)),
                mode: str_of("layer_mode"),
                width: str_of("width"),
                z: i16_of("z"),
                panel_bg: str_of("panel_bg"),
                panel_bg2: str_of("panel_bg2"),
                panel_grad: str_of("panel_grad"),
                panel_a: u8_of("panel_a"),
                backdrop_blur: u8_of("backdrop_blur"),
                border: str_of("border"),
                border_a: u8_of("border_a"),
                border_w: u8_of("border_w"),
                radius: u8_of("radius"),
                pad_x: u8_of("pad_x"),
                pad_y: u8_of("pad_y"),
                shadow: str_of("shadow"),
                shadow_a: u8_of("shadow_a"),
                shadow_x: i8_of("shadow_x"),
                shadow_y: i8_of("shadow_y"),
                shadow_blur: u8_of("shadow_blur"),
                shader: str_of("shader"),
                uikit: Default::default(),
            };
            set_config(mode, Some(chrome));
        }
        _ => {}
    }
}

/// The `oslo.theme` table, whose `styles` field names colours.
///
/// `__newindex` again, for the reason `oslo.prompt` needs it: a plain table would accept the
/// assignment into itself and never reach the style registry, so the config would look right and
/// do nothing.
fn theme_table() -> Value {
    let styles = Rc::new(std::cell::RefCell::new(Table::new()));
    let mut meta = Table::new();
    meta.set(
        Value::str("__newindex"),
        super::util::native("oslo.theme.styles.__newindex", move |_, args| {
            let (Some(Value::Str(name)), Some(Value::Str(spec))) = (args.get(1), args.get(2))
            else {
                return Err(LuaError::new(
                    "oslo.theme.styles: a name maps to a style string, as in \
                     styles['git.branch'] = 'fg:cyan bold'"
                        .to_string(),
                ));
            };
            theme::styles::define(name, spec);
            ok(Value::Bool(true))
        }),
    );
    styles.borrow_mut().metatable = Some(Rc::new(std::cell::RefCell::new(meta)));

    let mut theme_table = Table::new();
    theme_table.set_str("styles", Value::Table(styles));
    Value::Table(Rc::new(std::cell::RefCell::new(theme_table)))
}

/// A span's `style`, which is a *name*.
///
/// Two vocabularies, because both are worth having. A dotted name — `prompt.user`, `prompt.git` —
/// is a **theme slot**: it follows whatever colour scheme is loaded, which is the whole point of
/// naming styles rather than writing colours into the prompt. Anything else is parsed as a colour,
/// so `"cyan"` or `"#8be9fd"` works without the config having to define a theme first.
pub fn style_named(name: &str) -> Style {
    // A config's own definition wins. That is what naming styles is for: `oslo.theme.styles` is
    // the one place a colour scheme lives, and a name defined there must outrank oslo's idea of
    // what, say, `prompt.git` should look like.
    if let Some(defined) = theme::styles::lookup(name) {
        return defined;
    }
    let theme = theme::current();
    match name {
        "prompt.cwd" => theme.prompt.cwd,
        "prompt.host" => theme.prompt.host,
        "prompt.user" => theme.prompt.user,
        "prompt.git" => theme.prompt.git,
        "prompt.ok" => theme.prompt.ok,
        "prompt.failed" => theme.prompt.failed,
        "prompt.aside" => theme.prompt.aside,
        // An unknown dotted name is a typo, not a colour: `prompt.usr` should not silently paint
        // nothing *and* not be mistaken for a colour called "prompt.usr".
        other => Color::parse(other).map(Style::fg).unwrap_or_default(),
    }
}

/// `oslo.path.shorten` — added to the existing `oslo.path` table.
pub fn shorten(table: &mut Table) {
    // oslo.path.shorten(path, keep) -> "~/d/o/t/rush"
    //
    // Home becomes `~` and every component but the last `keep` is cut to its first character,
    // which is the abbreviation every prompt eventually grows because a deep path pushes the
    // place you type off the right of the screen.
    put(table, "shorten", |_, args| {
        let path = text(&args, 1, "oslo.path.shorten")?;
        let keep = args
            .get(1)
            .and_then(Value::as_number)
            .and_then(|n| n.as_int())
            .unwrap_or(1)
            .max(0) as usize;
        ok(Value::str(oslo_ui::prompt::shorten(&path, keep)))
    });

    // oslo.path.home(path) -> the same path with $HOME written as `~`.
    put(table, "home", |_, args| {
        let path = text(&args, 1, "oslo.path.home")?;
        ok(Value::str(oslo_ui::prompt::tilde(&path)))
    });
}
