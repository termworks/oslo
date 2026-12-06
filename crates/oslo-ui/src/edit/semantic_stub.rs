//! No-op semantic analyzer when built without the `spark` feature.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineAnalysis;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvContext;

pub fn detect_env_context<'a>(
    _is_root: bool,
    _var: impl Fn(&str) -> Option<&'a str>,
) -> EnvContext {
    EnvContext
}

pub fn classify_accepted(_line: &str) -> (bool, bool) {
    (false, false)
}
