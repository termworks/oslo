//! Streaming pipelines led by a Lua `emit` tool (`oslo.register_tool { emit = ... }`).

use super::{
    Counted, FOLDING, NEEDS_KNOWN_COLUMNS, POSITIONAL, ROW_LOCAL, advance, carried, column_set,
    tool_name, write,
};
use crate::data::{Record, Sink};
use crate::env::Environment;
use crate::exec::pipeline::Pipeline;
use oslo_base::ast::types::Command;
use oslo_base::error::Result;
use std::cell::RefCell;
use std::rc::Rc;

/// Whether `pipeline` starts with a streaming Lua `emit` tool and every stage after it can stream.
pub(in crate::exec::pipeline::structured) fn can_stream(
    env: &Environment,
    pipeline: &Pipeline,
    sinks: &[Sink],
) -> bool {
    if pipeline.commands.len() < 2 {
        return false;
    }
    let Command::Simple(head) = &pipeline.commands[0] else {
        return false;
    };
    if !head.redirections.is_empty() {
        return false;
    }
    let Some(head_name) = super::super::simple_command_name(env, head) else {
        return false;
    };
    if !crate::data::custom::has_emitter(&head_name) {
        return false;
    }
    if crate::data::tool::lookup(&head_name)
        .is_none_or(|t| t.accepts != crate::data::Shape::Nothing)
    {
        return false;
    }
    let mut columns = column_set(env, &pipeline.commands[0]);
    for command in &pipeline.commands[1..] {
        let Some(name) = tool_name(env, command) else {
            return false;
        };
        if !ROW_LOCAL.contains(&name.as_str())
            && !POSITIONAL.contains(&name.as_str())
            && !FOLDING.contains(&name.as_str())
        {
            return false;
        }
        if NEEDS_KNOWN_COLUMNS.contains(&name.as_str()) && columns.names().is_none() {
            return false;
        }
        columns = advance(env, &columns, command);
    }
    matches!(sinks.last(), Some(Sink::Print | Sink::Text))
}

struct StageSpec {
    name: String,
    words: Vec<String>,
}

struct State {
    stages: Vec<StageSpec>,
    sinks: Vec<Sink>,
    counters: Vec<Counted>,
    statuses: Vec<i32>,
    header_written: bool,
    ended: bool,
    head_name: String,
    default_show: Option<Vec<String>>,
}

impl State {
    fn push(&mut self, mut rows: Vec<Record>, at_end: bool) -> bool {
        if !rows.is_empty() {
            rows = crate::data::derive::apply(&self.head_name, rows);
        }
        let mut ended = at_end;
        for (offset, stage) in self.stages.iter().enumerate() {
            let at = offset + 1;
            if rows.is_empty() && !ended {
                break;
            }
            if FOLDING.contains(&stage.name.as_str()) {
                rows = carried::folded(
                    &stage.name,
                    &stage.words,
                    rows,
                    &mut self.counters[at],
                    ended,
                );
                if !ended {
                    return false;
                }
                continue;
            }
            if POSITIONAL.contains(&stage.name.as_str()) {
                let (kept, done) =
                    carried::counted(&stage.name, &stage.words, rows, &mut self.counters[at]);
                rows = kept;
                ended |= done;
                continue;
            }
            let Some((code, produced)) =
                crate::data::tools::run_tool(&stage.name, &stage.words, Some(rows), None)
            else {
                self.ended = true;
                return true;
            };
            if code != 0 {
                self.statuses[at] = code;
                ended = true;
            }
            rows = produced.unwrap_or_default();
        }
        let out_rows = if matches!(self.sinks.last(), Some(Sink::Print))
            && let Some(cols) = &self.default_show
        {
            crate::data::tools::verbs::cols(&rows, cols)
        } else {
            rows
        };
        write(&out_rows, &self.sinks, &mut self.header_written);
        self.ended |= ended;
        self.ended
    }
}

/// Run a streaming `emit` pipeline, returning `false` from `yield` as soon as downstream finishes.
pub(in crate::exec::pipeline::structured) fn run(
    env: &mut Environment,
    pipeline: &Pipeline,
    sinks: &[Sink],
) -> Result<i32> {
    let Command::Simple(head) = &pipeline.commands[0] else {
        return Ok(1);
    };
    let head_name = super::super::simple_command_name(env, head).unwrap_or_default();
    let head_argv = super::super::expand_words(env, head)?;

    let mut stages = Vec::with_capacity(pipeline.commands.len() - 1);
    let mut default_show = crate::data::derive::show_columns(&head_name);
    for command in &pipeline.commands[1..] {
        let Command::Simple(simple) = command else {
            return Ok(1);
        };
        let name = super::super::simple_command_name(env, simple).unwrap_or_default();
        let words = super::super::expand_words(env, simple)?;
        if let Some(cols) = crate::data::derive::show_columns(&name) {
            default_show = Some(cols);
        } else if !crate::data::derive::preserves_show(&name) {
            default_show = None;
        }
        stages.push(StageSpec { name, words });
    }

    let count = pipeline.commands.len();
    let state = Rc::new(RefCell::new(State {
        stages,
        sinks: sinks.to_vec(),
        counters: (0..count).map(|_| Counted::default()).collect(),
        statuses: vec![0; count],
        header_written: false,
        ended: false,
        head_name: head_name.clone(),
        default_show,
    }));

    let _origin = crate::env::scope::origin::Published::new(env.origin());
    let state_for_sink = Rc::clone(&state);
    let sink: crate::data::custom::EmitSink = Rc::new(RefCell::new(move |record: Record| {
        let mut guard = state_for_sink.borrow_mut();
        if guard.ended {
            return false;
        }
        !guard.push(vec![record], false)
    }));

    if let Some(Err(e)) = crate::data::custom::emit_of(&head_name, &head_argv, None, None, sink) {
        eprintln!("{}{e}", crate::env::origin_now());
        state.borrow_mut().statuses[0] = 1;
    }

    {
        let mut guard = state.borrow_mut();
        if !guard.ended {
            guard.push(Vec::new(), true);
        }
    }

    let statuses = state.borrow().statuses.clone();
    let status = super::super::super::pipeline_status(env, &statuses);
    env.set_pipeline_status(statuses);
    Ok(status)
}
