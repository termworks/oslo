//! Virtual redirection sink interception on the last stage of a structured pipeline.

use super::handover::Printed;
use crate::data::Record;
use crate::env::Environment;
use crate::exec::pipeline::Pipeline;
use oslo_base::ast::types::{Command, RedirectKind, Redirection};
use oslo_base::error::Result;

fn is_stdout_write(redir: &Redirection) -> bool {
    matches!(
        redir.kind,
        RedirectKind::Output | RedirectKind::Clobber | RedirectKind::Append
    ) && redir.fd.unwrap_or(1) == 1
}

/// Whether the pipeline's last stage writes stdout to a registered or built-in virtual sink.
pub(super) fn tail_targets_virtual_sink(env: &mut Environment, pipeline: &Pipeline) -> bool {
    if env.posix() {
        return false;
    }
    let Some(Command::Simple(last)) = pipeline.commands.last() else {
        return false;
    };
    let Some(name) = super::simple_command_name(env, last) else {
        return false;
    };
    if crate::data::tool::lookup(&name).is_none() {
        return false;
    }
    last.redirections.iter().any(|redir| {
        is_stdout_write(redir)
            && crate::expand::expand_word(env, &redir.target)
                .ok()
                .filter(|w| w.len() == 1)
                .is_some_and(|w| crate::data::sinks::matches(&w[0]))
    })
}

/// Separate the last stage's virtual stdout sink (if any) from ordinary redirections.
pub(super) fn split_last_redirections(
    env: &mut Environment,
    pipeline: &Pipeline,
) -> Result<(Option<String>, Vec<Redirection>)> {
    let Some(Command::Simple(last)) = pipeline.commands.last() else {
        return Ok((None, Vec::new()));
    };
    if last.redirections.is_empty() {
        return Ok((None, Vec::new()));
    }
    if env.posix() {
        return Ok((None, last.redirections.clone()));
    }
    let mut virtual_target = None;
    let mut real = Vec::with_capacity(last.redirections.len());
    for redir in &last.redirections {
        if is_stdout_write(redir) && !redir.ambiguous {
            let expanded = crate::expand::expand_word(env, &redir.target)?;
            if expanded.len() == 1 && crate::data::sinks::matches(&expanded[0]) {
                virtual_target = Some(expanded[0].clone());
                continue;
            }
        }
        real.push(redir.clone());
    }
    Ok((virtual_target, real))
}

/// Deliver final rows and/or captured stdout text to the virtual sink.
pub(super) fn deliver(
    target: &str,
    rows: Option<&[Record]>,
    printed: Option<Printed>,
) -> std::result::Result<(), String> {
    let printed_text = printed.map(Printed::finish).unwrap_or_default();
    let text = if !printed_text.is_empty() {
        printed_text
    } else if let Some(records) = rows {
        crate::data::render_transport(&crate::data::Val::table(records.to_vec()))
    } else {
        String::new()
    };
    crate::data::sinks::deliver(target, rows, &text)
}
