//! `ui choose` and `ui filter` — pick from a list.
//!
//! One widget, two doors. `choose` shows the list and moves through it; `filter` does the same and
//! also narrows it as you type. Keeping them one implementation is what makes typing in a `choose`
//! do the obvious thing instead of nothing.
//!
//! # Drawn in place, not on the alternate screen
//!
//! The list is printed below the question and erased when you leave, so the answer stays in the
//! scrollback and the rest of the screen is untouched. The history finder takes the whole screen
//! because you go there to browse; a script asking you to pick a branch should not clear what you
//! were reading.
//!
//! # Multi-select
//!
//! Space checks a row, Enter takes everything checked — or the row under the cursor when nothing
//! is. That last rule is what stops "I pressed Enter and got nothing" from being a state.

use super::look::{Row, Step, View};
use super::{Answer, Inline};
use crate::dropdown::width::{terminal_rows, truncate_to_width};
use crate::matching::{Fuzzed, Fuzzy, Quality};
use crate::term::{Key, Keys, Pressed, Restore, Screen};
use crate::theme;

/// How a list is asked.
#[derive(Debug, Clone)]
pub struct Choice {
    pub header: String,
    pub items: Vec<String>,
    /// Optional per-item return values (defaults to `items[i]`).
    pub values: Vec<String>,
    /// Optional per-item middle pill badges (completion-dropdown style).
    pub badges: Vec<String>,
    /// Optional per-item badge style overrides.
    pub badge_styles: Vec<Option<theme::Style>>,
    /// Optional per-item right-hand detail strings.
    pub details: Vec<String>,
    /// Let the person check more than one.
    pub multi: bool,
    /// Narrow the list as they type.
    pub filter: bool,
    /// Rows of list to show at once.
    pub height: usize,
    /// How loosely the filter matches.
    pub fuzzy: Fuzzy,
    /// The legend, the border, the screen and where on it. See `super::chrome`.
    pub chrome: super::chrome::Chrome,
    /// Where the filter sits and what colour the rows take. See `super::look`.
    pub look: super::look::Look,
    /// Offer what was typed as a new entry, labelled with this (`{}` stands for the query).
    pub create: Option<String>,
    /// Let Delete take a row out, asking with this label first (`{}` stands for the row).
    pub remove: Option<String>,
}

/// What a `pick_or_create` ended with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// A row that was already there.
    Chosen(String),
    /// The create row: what was typed, which is not in the list yet.
    New(String),
    /// Delete, on a row that was already there. **Nothing has been removed** — the widget has no
    /// idea what a row is; the caller does, and this is it being told.
    Removed(String),
}

/// The row offering to create the query, which has no index into `items`.
const CREATE_ROW: usize = usize::MAX;

impl Default for Choice {
    fn default() -> Self {
        Choice {
            header: String::new(),
            items: Vec::new(),
            values: Vec::new(),
            badges: Vec::new(),
            badge_styles: Vec::new(),
            details: Vec::new(),
            multi: false,
            filter: false,
            height: 10,
            fuzzy: Fuzzy::Smart,
            chrome: super::chrome::Chrome::default(),
            look: super::look::Look::default(),
            create: None,
            remove: None,
        }
    }
}

/// Show the list and move through it.
pub fn choose(spec: &Choice) -> Answer<Vec<String>> {
    run(&Choice {
        create: None,
        remove: None,
        ..spec.clone()
    })
    .map(picked)
}

/// The same list, narrowed as you type.
pub fn filter(spec: &Choice) -> Answer<Vec<String>> {
    run(&Choice {
        filter: true,
        create: None,
        remove: None,
        ..spec.clone()
    })
    .map(picked)
}

/// The list, narrowed as you type, with a row offering to create what was typed.
///
/// Unlike `choose` and `filter` this answers on an **empty** list: a list with nothing in it and a
/// query typed into it is exactly the case the create row exists for.
pub fn pick_or_create(spec: &Choice, label: &str) -> Answer<Pick> {
    run(&Choice {
        filter: true,
        multi: false,
        create: Some(label.to_string()),
        ..spec.clone()
    })
    .map(|outcome| match outcome {
        Outcome::New(query) => Pick::New(query),
        Outcome::Removed(row) => Pick::Removed(row),
        Outcome::Picked(mut rows) if !rows.is_empty() => Pick::Chosen(rows.remove(0)),
        Outcome::Picked(_) => Pick::New(String::new()),
    })
}

/// What the loop ended with, before it is shaped into whatever the caller asked for.
enum Outcome {
    Picked(Vec<String>),
    New(String),
    Removed(String),
}

/// The rows of an outcome that cannot be a creation, for the two entry points that forbid one.
fn picked(outcome: Outcome) -> Vec<String> {
    match outcome {
        Outcome::Picked(rows) => rows,
        Outcome::New(query) | Outcome::Removed(query) => vec![query],
    }
}

fn run(spec: &Choice) -> Answer<Outcome> {
    if spec.items.is_empty() && spec.create.is_none() {
        // Nothing to choose from is not a question. Answering "cancelled" keeps
        // `x=$(… | ui choose) || exit` correct when the pipeline produced no lines.
        return Answer::Cancelled;
    }
    let ui = theme::current().ui;
    let depth = theme::depth();

    let Some(raw) = Restore::enter(Screen::Inline) else {
        return Answer::NoTerminal;
    };

    let mut query = String::new();
    let mut shown: Vec<usize> = (0..spec.items.len()).collect();
    let mut checked = vec![false; spec.items.len()];
    let mut selected = 0usize;
    let mut offset = 0usize;
    // The row Delete has asked about, by its index into `items` rather than into `shown`: the list
    // is re-ranked on every keystroke, so a position means nothing a moment later.
    let mut arming: Option<usize> = None;
    let mut keys = Keys::on(raw.fd());
    let mut panel = Inline::with_chrome(spec.chrome.clone());
    let since = super::Since::now();

    let keys_shown: &[(&str, &str)] = if spec.multi {
        &[
            ("up/down", "move"),
            ("space", "check"),
            ("enter", "confirm"),
            ("esc", "cancel"),
        ]
    } else {
        &[("up/down", "move"), ("enter", "confirm"), ("esc", "cancel")]
    };
    // **The filter is told how wide the legend is.** The box is as wide as its widest row, and
    // that row is nearly always the legend — so a surface measured only against its own text sat
    // narrower than the rule beneath it, and shrank further as the query got shorter.
    let look = super::look::Look {
        min_width: match spec.chrome.legend {
            true => crate::prompt::printed_width(&super::chrome::legend_text(keys_shown)),
            false => spec.look.min_width,
        },
        ..spec.look.clone()
    };

    loop {
        // The chrome is whatever this frame will actually draw — the legend, plus a header and
        // whatever rows the look puts around the list. Computed from the same values the drawing
        // uses, so the clamp and the frame cannot disagree; a hard-coded constant here is how two
        // of these widgets ended up reserving a row they never drew.
        let chrome = spec.chrome.extra_rows()
            + usize::from(!spec.header.is_empty())
            + look.extra_rows(spec.filter);
        let height = spec
            .height
            .min(shown.len().max(1))
            .min(terminal_rows().saturating_sub(chrome + 1).max(1));
        if selected >= shown.len() {
            selected = shown.len().saturating_sub(1);
        }
        if selected < offset {
            offset = selected;
        } else if selected >= offset + height {
            offset = selected + 1 - height;
        }

        // Every row starts with `\r\n`, which is what makes the row count exact — see `Inline`.
        let mut frame = String::new();
        // Truncated like everything else: a header or a query longer than the terminal wraps, and
        // a wrapped row is two physical rows the count knows nothing about. The width comes from
        // the chrome, which is the only thing that knows what the border and padding will take.
        let room = spec.chrome.room();

        if !spec.header.is_empty() {
            let mut hstyle = ui.question;
            if let Some(bg) = spec.chrome.bg {
                hstyle.bg = Some(bg);
                if let Some(fg) = spec.look.row.fg {
                    hstyle.fg = Some(fg);
                }
            }
            frame.push_str(&format!(
                "\r\n\r\x1b[K{}",
                hstyle.paint(&truncate_to_width(&spec.header, room), depth)
            ));
        }
        // **The caret and the checkbox are two columns, not one.** They answer different
        // questions — where you are, and what is chosen — and folding them together left
        // `--multi` with no cursor at all. The caret is the look's marker; the box is the lead.
        let rows: Vec<Row> = shown
            .iter()
            .map(|&item| {
                if item == CREATE_ROW {
                    return Row {
                        text: create_label(spec, &query),
                        matchable: false,
                        ..Row::new(String::new())
                    };
                }
                // A row Delete has asked about says so where it stands. Not matchable while it
                // asks, because the label is not the row's name and a filter that hit it would be
                // matching a question.
                if arming == Some(item) {
                    return Row {
                        text: remove_label(spec, &spec.items[item]),
                        matchable: false,
                        ..Row::new(String::new())
                    };
                }
                Row {
                    text: spec.items[item].clone(),
                    lead: match spec.multi {
                        true if checked[item] => "◉ ".to_string(),
                        true => "◯ ".to_string(),
                        false => String::new(),
                    },
                    marked: checked[item],
                    badge: spec.badges.get(item).cloned().unwrap_or_default(),
                    badge_style: spec.badge_styles.get(item).copied().flatten(),
                    detail: spec.details.get(item).cloned().unwrap_or_default(),
                    ..Row::new(String::new())
                }
            })
            .collect();
        frame.push_str(&look.frame(
            &rows,
            &View {
                selected,
                offset,
                height,
                query: &query,
                // The create row is not a match. Counting it made an empty search of two tabs
                // read `1/2`, which says one of them matched when none did.
                matched: shown.iter().filter(|at| **at != CREATE_ROW).count(),
                total: spec.items.len(),
                marked: checked.iter().filter(|c| **c).count(),
                cols: room,
                filtering: spec.filter,
                elapsed_ms: since.ms(),
            },
        ));
        panel.draw(&frame, keys_shown);

        // A look that animates comes back on its own to draw the next frame; one that does not
        // blocks, exactly as before. See `super::awaited`.
        let pressed = match super::awaited(&mut keys, look.tick_ms()) {
            Pressed::Key(key) => key,
            Pressed::Timeout => continue,
            Pressed::Ended => {
                panel.close();
                return Answer::Cancelled;
            }
        };
        // **Every key disarms**, and Delete re-arms below. A question that survived the keystrokes
        // after it would be a row still offering to go while you were busy typing past it.
        let armed = arming.take();

        match pressed {
            // An abort is a cancel here: there is an answer to decline either way.
            Key::Cancel | Key::Abort => {
                panel.close();
                return Answer::Cancelled;
            }
            // Delete asks, and Delete again answers — the key is already under the finger, which is
            // the rule the history finder settled on. Esc and anything else say no by saying
            // nothing.
            Key::Delete if spec.remove.is_some() => {
                let Some(&item) = shown.get(selected) else {
                    continue;
                };
                // Nothing has been made yet, so there is nothing to take away.
                if item == CREATE_ROW {
                    continue;
                }
                if armed == Some(item) || !crate::settings::current().finder.confirm_delete {
                    panel.close();
                    return Answer::Given(Outcome::Removed(spec.items[item].clone()));
                }
                arming = Some(item);
            }
            Key::Accept if shown.get(selected) == Some(&CREATE_ROW) => {
                panel.close();
                return Answer::Given(Outcome::New(query));
            }
            Key::Accept => {
                let value_of = |i: usize| {
                    spec.values
                        .get(i)
                        .filter(|v| !v.is_empty())
                        .cloned()
                        .unwrap_or_else(|| spec.items[i].clone())
                };
                let picked: Vec<String> = if spec.multi {
                    let explicit: Vec<String> = (0..spec.items.len())
                        .filter(|&i| checked[i])
                        .map(value_of)
                        .collect();
                    // Nothing checked means the row under the cursor, so Enter always answers.
                    if explicit.is_empty() {
                        shown
                            .get(selected)
                            .map(|&i| vec![value_of(i)])
                            .unwrap_or_default()
                    } else {
                        explicit
                    }
                } else {
                    shown
                        .get(selected)
                        .map(|&i| vec![value_of(i)])
                        .unwrap_or_default()
                };
                panel.close();
                if picked.is_empty() {
                    return Answer::Cancelled;
                }
                // Nothing is echoed. The widget erases itself completely and the answer — which
                // the caller prints to stdout — is the line left in the transcript. Echoing as
                // well showed it twice, once from each stream. This is gum's arrangement and the
                // reason it is right: there is exactly one record, and `$(…)` captures it.
                return Answer::Given(Outcome::Picked(picked));
            }
            // The arrows follow the screen: a reversed list draws index 0 at the bottom, so Up has
            // to walk *towards* the far end of it. See `Look::step`.
            key if look.step(key).is_some() => {
                let step = look.step(key).unwrap_or(Step::Back);
                selected = step.from(selected, shown.len());
            }
            // Tab always toggles; space only when there is no query to type into. Swallowing
            // space unconditionally made multi-word filtering impossible in the one widget that
            // offers both.
            Key::ToggleScope if spec.multi => {
                if let Some(&item) = shown.get(selected) {
                    checked[item] = !checked[item];
                }
            }
            Key::ToggleScope if !shown.is_empty() => {
                selected = (selected + 1) % shown.len();
            }
            Key::BackTab if !spec.multi && !shown.is_empty() => {
                selected = selected.checked_sub(1).unwrap_or(shown.len() - 1);
            }
            Key::Char(' ') if spec.multi && !spec.filter => {
                if let Some(&item) = shown.get(selected) {
                    checked[item] = !checked[item];
                }
            }
            Key::Char(c) if spec.filter => {
                query.push(c);
                shown = narrow(spec, &query);
                selected = 0;
                offset = 0;
            }
            Key::Backspace if spec.filter => {
                query.pop();
                shown = narrow(spec, &query);
                selected = 0;
                offset = 0;
            }
            Key::Clear if spec.filter => {
                query.clear();
                shown = narrow(spec, &query);
                selected = 0;
                offset = 0;
            }
            _ => {}
        }
    }
}

/// The indices matching `query`, best first.
/// What the create row reads as, with `{}` standing for what has been typed.
fn create_label(spec: &Choice, query: &str) -> String {
    spec.create
        .as_deref()
        .unwrap_or("create {}")
        .replace("{}", query)
}

/// What an armed row reads as, with `{}` standing for the row it is asking about.
fn remove_label(spec: &Choice, row: &str) -> String {
    spec.remove
        .as_deref()
        .unwrap_or("{} — delete again")
        .replace("{}", row)
}

/// Whether a query should be offered as something new.
///
/// **Only when it names nothing already there.** Offering to create `work` while a tab called
/// `work` is in the list would make Enter ambiguous at the exact moment it matters, which is the
/// rule tab-rs settled on for the same reason.
fn offers_create(spec: &Choice, query: &str) -> bool {
    spec.create.is_some() && !query.is_empty() && !spec.items.iter().any(|item| item == query)
}

fn narrow(spec: &Choice, query: &str) -> Vec<usize> {
    if query.is_empty() {
        return (0..spec.items.len()).collect();
    }
    let pattern = Fuzzed::new(query, spec.fuzzy);
    let mut scored: Vec<(Quality, i32, usize)> = spec
        .items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| pattern.rank(item).map(|(q, s)| (q, s, i)))
        .collect();
    // **Kind first, the same order the history finder uses.** A list filtered here and a list
    // filtered there should not disagree about which match is better, and `--look history` exists
    // to make this widget *be* the history browser.
    //
    // There is no recency to order within a kind — these items are whatever the caller piped in —
    // so the score breaks the tie, and then the original order, which keeps a list the caller
    // sorted sorted among equals.
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    let mut found: Vec<usize> = scored.into_iter().map(|(_, _, i)| i).collect();
    // Last, so that a fuzzy match on something that exists is what Enter takes by default. Making
    // a new one is the answer you have to walk to.
    if offers_create(spec, query) {
        found.push(CREATE_ROW);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(items: &[&str]) -> Choice {
        Choice {
            items: items.iter().map(|s| s.to_string()).collect(),
            ..Choice::default()
        }
    }

    /// An empty list is not a question. Answering "cancelled" is what keeps
    /// `x=$(… | ui choose) || exit` correct when the pipeline produced nothing.
    #[test]
    fn an_empty_list_cancels() {
        assert_eq!(choose(&spec(&[])), Answer::Cancelled);
    }

    /// With no terminal there is nobody to ask, and unlike `input` there is no sensible default —
    /// picking the first item for a script would be worse than refusing.
    #[test]
    fn without_a_terminal_it_refuses() {
        assert_eq!(choose(&spec(&["a", "b"])), Answer::NoTerminal);
    }

    #[test]
    fn an_empty_filter_keeps_everything_in_order() {
        let s = spec(&["alpha", "beta", "gamma"]);
        assert_eq!(narrow(&s, ""), vec![0, 1, 2]);
    }

    #[test]
    fn a_filter_narrows_and_ranks() {
        let s = spec(&["cargo build", "cargo test", "npm install"]);
        let found = narrow(&s, "cargo");
        assert_eq!(found.len(), 2, "npm should not match");
        assert!(found.contains(&0) && found.contains(&1));
        assert!(narrow(&s, "zzzz").is_empty());
    }

    /// Among equal scores the caller's order survives, so a sorted list stays sorted.
    #[test]
    fn ties_keep_the_original_order() {
        let s = spec(&["match one", "match two", "match three"]);
        let found = narrow(&s, "match");
        assert_eq!(found, vec![0, 1, 2]);
    }

    fn creating(items: &[&str]) -> Choice {
        Choice {
            create: Some("create {}".to_string()),
            ..spec(items)
        }
    }

    /// The row is offered for a name the list does not have, and sits last so that Enter still
    /// takes a real match by default.
    #[test]
    fn a_query_naming_nothing_offers_a_new_one() {
        let s = creating(&["work", "api"]);
        let found = narrow(&s, "docs");
        assert_eq!(found, vec![CREATE_ROW]);

        let found = narrow(&s, "wor");
        assert_eq!(found.first(), Some(&0), "the fuzzy match comes first");
        assert_eq!(found.last(), Some(&CREATE_ROW), "and the new one is last");
    }

    /// Offering to create `work` while `work` is right there would make Enter ambiguous exactly
    /// when it matters.
    #[test]
    fn a_query_naming_something_that_exists_does_not() {
        let s = creating(&["work", "api"]);
        assert_eq!(narrow(&s, "work"), vec![0]);
    }

    #[test]
    fn nothing_typed_is_not_a_new_one() {
        let s = creating(&["work"]);
        assert_eq!(narrow(&s, ""), vec![0]);
    }

    /// A list with nothing in it is still a question when a name can be typed into it — which is
    /// the first tab there has ever been.
    #[test]
    fn an_empty_list_still_offers_the_new_one() {
        let s = creating(&[]);
        assert_eq!(narrow(&s, "first"), vec![CREATE_ROW]);
    }

    #[test]
    fn the_label_says_what_was_typed() {
        let s = creating(&[]);
        assert_eq!(create_label(&s, "docs"), "create docs");
    }

    /// The armed row says which one it is asking about, where the row already was.
    #[test]
    fn an_armed_row_names_itself() {
        let s = Choice {
            remove: Some("{} — delete again to kill".to_string()),
            ..spec(&["work"])
        };
        assert_eq!(remove_label(&s, "work"), "work — delete again to kill");
    }

    /// `ui choose` and `ui filter` hand back a list they did not take anything out of, so Delete
    /// has nothing to mean in them and the widget must not invent one.
    #[test]
    fn the_plain_doors_are_not_deletable() {
        assert!(spec(&["work"]).remove.is_none());
    }

    /// Without `create` nothing changes, which is what keeps `choose` and `filter` untouched.
    #[test]
    fn a_plain_filter_never_offers_one() {
        let s = spec(&["work"]);
        assert!(narrow(&s, "docs").is_empty());
    }
}
