//! Lua hooks for secret crypto, pre/post lock-unlock lifecycle, and custom key unsealing.

use crate::hooks::{self, at};
use crate::value::Value;
use base64::Engine;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use zeroize::Zeroizing;

/// Lua callback run before secret access; may return `false`, `{ ok = false, error = ... }`, or `{ key = ... }`.
pub type PreAccessFn = Rc<dyn Fn(&str, &str, &str) -> Result<Option<Zeroizing<String>>, String>>;

/// Lua callback run after secret access (always, even on error) to re-lock or clean up.
pub type PostAccessFn = Rc<dyn Fn(&str, &str, &str, bool)>;

/// Lua callback unwrapping a sealed key file into `OSLO-KEY-1:...` or `OSLO-PROFILE-1:...`.
pub type UnsealKeyFn = Rc<dyn Fn(&str, Option<&Path>) -> Result<Zeroizing<String>, String>>;

#[derive(Default)]
struct CustomHooks {
    pre: Option<PreAccessFn>,
    post: Option<PostAccessFn>,
    unseal_key: Option<UnsealKeyFn>,
}

thread_local! {
    static CUSTOM: RefCell<CustomHooks> = RefCell::new(CustomHooks::default());
    static DEPTH: Cell<usize> = const { Cell::new(0) };
    static ACTIVE_KEY: RefCell<Option<Zeroizing<String>>> = const { RefCell::new(None) };
}

/// Replace the `pre` lock/unlock callback (`None` clears it).
pub fn set_pre_access(handler: Option<PreAccessFn>) {
    CUSTOM.with(|slot| slot.borrow_mut().pre = handler);
}

/// Replace the `post` lock/cleanup callback (`None` clears it).
pub fn set_post_access(handler: Option<PostAccessFn>) {
    CUSTOM.with(|slot| slot.borrow_mut().post = handler);
}

/// Replace the `unseal_key` callback (`None` clears it).
pub fn set_unseal_key(handler: Option<UnsealKeyFn>) {
    CUSTOM.with(|slot| slot.borrow_mut().unseal_key = handler);
}

/// Clear all custom secret hooks on this thread.
pub fn clear_custom() {
    CUSTOM.with(|slot| *slot.borrow_mut() = CustomHooks::default());
}

/// Whether a custom `unseal_key` hook is installed on this thread.
pub fn has_unseal_key() -> bool {
    CUSTOM.with(|slot| slot.borrow().unseal_key.is_some())
}

/// Ask the installed `unseal_key` callback to unwrap a sealed key blob.
pub fn unseal_key(raw: &str, path: Option<&Path>) -> Option<Result<Zeroizing<String>, String>> {
    let func = CUSTOM.with(|slot| slot.borrow().unseal_key.clone())?;
    Some(func(raw, path))
}

/// Return any in-memory key provided by the active `pre` unlock hook for `store`.
#[cfg(feature = "crypt")]
pub fn active_unlocked_key(store: &str) -> Result<Option<super::native::SecretKey>, String> {
    let raw = ACTIVE_KEY.with(|slot| slot.borrow().clone());
    let Some(text) = raw else {
        return Ok(None);
    };
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .unwrap_or("");
    if first.starts_with(crate::track::profile::key::PREFIX) {
        let profile_key = crate::track::profile::key::decode(&text)?;
        return super::native::derive_store_key(&profile_key, store).map(Some);
    }
    super::native::read_secret(&text).map(Some)
}

/// RAII guard running `pre` unlock hooks on entry and guaranteeing `post` lock hooks on drop.
pub struct AccessGuard {
    outer: bool,
    store: String,
    name: String,
    how: &'static str,
    ok: bool,
}

impl AccessGuard {
    /// Enter a secret access scope, running `pre` hooks and aborting if any refuses.
    pub fn enter(store: &str, name: &str, how: &'static str) -> Result<Self, String> {
        let depth = DEPTH.with(|d| {
            let cur = d.get();
            d.set(cur + 1);
            cur
        });
        if depth > 0 {
            return Ok(Self {
                outer: false,
                store: String::new(),
                name: String::new(),
                how,
                ok: false,
            });
        }

        let mut provided_key: Option<Zeroizing<String>> = None;

        // 1. Run `oslo.secret.hooks` `pre` callback if installed.
        let custom_pre = CUSTOM.with(|slot| slot.borrow().pre.clone());
        if let Some(pre) = custom_pre {
            match pre(store, name, how) {
                Ok(key) => {
                    if key.is_some() {
                        provided_key = key;
                    }
                }
                Err(msg) => {
                    DEPTH.with(|d| d.set(0));
                    return Err(msg);
                }
            }
        }

        // 2. Run `oslo.on.pre_secret_access` hook if watched.
        if hooks::watched(at::PRE_SECRET_ACCESS) {
            let ctx = hooks::fields(&[
                ("store", Value::str(store)),
                ("name", Value::str(name)),
                ("how", Value::str(how)),
            ]);
            if let Some(answer) = hooks::answer_hook_with(at::PRE_SECRET_ACCESS, vec![ctx]) {
                match interpret_pre_answer(store, &answer) {
                    Ok(key) => {
                        if provided_key.is_none() && key.is_some() {
                            provided_key = key;
                        }
                    }
                    Err(msg) => {
                        DEPTH.with(|d| d.set(0));
                        return Err(msg);
                    }
                }
            }
        }

        if let Some(key) = provided_key {
            ACTIVE_KEY.with(|slot| *slot.borrow_mut() = Some(key));
        }

        Ok(Self {
            outer: true,
            store: store.to_string(),
            name: name.to_string(),
            how,
            ok: false,
        })
    }

    /// Record that the protected secret operation succeeded.
    pub fn mark_ok(&mut self) {
        self.ok = true;
    }
}

impl Drop for AccessGuard {
    fn drop(&mut self) {
        if !self.outer {
            DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
            return;
        }
        ACTIVE_KEY.with(|slot| {
            slot.borrow_mut().take();
        });
        DEPTH.with(|d| d.set(0));

        let custom_post = CUSTOM.with(|slot| slot.borrow().post.clone());
        if let Some(post) = custom_post {
            post(&self.store, &self.name, self.how, self.ok);
        }

        if hooks::watched(at::POST_SECRET_ACCESS) {
            let ok_str = if self.ok { "true" } else { "false" };
            let told = [
                ("store", self.store.as_str()),
                ("name", self.name.as_str()),
                ("how", self.how),
                ("ok", ok_str),
            ];
            hooks::fire_at_here(at::POST_SECRET_ACCESS, &told);
        }
    }
}

/// Interpret the return value of a `pre` secret access hook.
pub fn interpret_pre_answer(
    store: &str,
    answer: &Value,
) -> Result<Option<Zeroizing<String>>, String> {
    match answer {
        Value::Nil | Value::Bool(true) => Ok(None),
        Value::Bool(false) => Err(format!("{store}: secret access refused by unlock hook")),
        Value::Str(text) => Ok(Some(Zeroizing::new(text.to_string()))),
        Value::Table(table) => {
            let t = table.borrow();
            if matches!(t.get_str("ok"), Value::Bool(false)) {
                let reason = match t.get_str("error") {
                    Value::Str(s) if !s.is_empty() => s.to_string(),
                    _ => format!("{store}: secret access refused by unlock hook"),
                };
                return Err(reason);
            }
            if let Value::Str(key) = t.get_str("key")
                && !key.is_empty()
            {
                return Ok(Some(Zeroizing::new(key.to_string())));
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

/// Ask Lua to encrypt, and take the first handler that claims the store.
pub fn encrypt(store: &str, name: &str, value: &[u8]) -> Result<Vec<u8>, String> {
    if !hooks::watched(at::SECRET_ENCRYPT) {
        return Err(unreachable(store, "encrypt"));
    }
    let answer = hooks::answer_hook_with(at::SECRET_ENCRYPT, told(store, name, value));
    taken(answer, store, "encrypt")
}

/// Ask Lua to decrypt.
pub fn decrypt(store: &str, name: &str, ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    if !hooks::watched(at::SECRET_DECRYPT) {
        return Err(unreachable(store, "decrypt"));
    }
    let answer = hooks::answer_hook_with(at::SECRET_DECRYPT, told(store, name, ciphertext));
    taken(answer, store, "decrypt")
}

fn told(store: &str, name: &str, payload: &[u8]) -> Vec<Value> {
    vec![
        Value::str(store),
        Value::str(name),
        Value::str(encode(payload)),
    ]
}

fn taken(answer: Option<Value>, store: &str, verb: &str) -> Result<Vec<u8>, String> {
    match answer {
        Some(Value::Str(text)) => decode(&text)
            .ok_or_else(|| format!("{store}: what on-secret-{verb} answered is not base64")),
        _ => Err(format!(
            "{store}: no on-secret-{verb} handler claimed this store"
        )),
    }
}

fn unreachable(store: &str, verb: &str) -> String {
    format!(
        "{store}: its crypto is `crypto hook`, and nothing is attached to on-secret-{verb} here. \
         A hook needs a shell that has read your config; `oslo secret` from a script, a Makefile \
         or cron never does"
    )
}

/// Check whether a hook-backed store is usable in this process.
pub fn unreachable_here(store: &str) -> Option<String> {
    match hooks::watched(at::SECRET_DECRYPT) || hooks::watched(at::SECRET_ENCRYPT) {
        true => None,
        false => Some(unreachable(store, "decrypt")),
    }
}

fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn decode(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .ok()
}
