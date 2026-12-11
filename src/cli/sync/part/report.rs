//! What a sync says it did.
//!
//! Three storages produce three differently-shaped reports; a person wants one shape. So each is
//! flattened into [`Moved`] here, and printed in one format — which is also what lets the far end's
//! line be echoed under ours without looking like a different program wrote it.

use super::Part;

/// What changed, on each machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Moved {
    pub added_here: usize,
    pub updated_here: usize,
    pub deleted_here: usize,
    pub added_there: usize,
    pub updated_there: usize,
    pub deleted_there: usize,
    pub unchanged: usize,
}

impl Moved {
    pub fn from_history(report: &oslo::track::SyncReport) -> Moved {
        Moved {
            added_here: report.added_left,
            updated_here: report.updated_left,
            deleted_here: report.deleted_left,
            added_there: report.added_right,
            updated_there: report.updated_right,
            deleted_there: report.deleted_right,
            unchanged: report.unchanged,
        }
    }

    pub fn from_macros(report: &oslo::macros::sync::MacroReport) -> Moved {
        Moved {
            added_here: report.added_left,
            updated_here: report.updated_left,
            deleted_here: report.deleted_left,
            added_there: report.added_right,
            updated_there: report.updated_right,
            deleted_there: report.deleted_right,
            unchanged: report.unchanged,
        }
    }

    #[cfg(feature = "secrets")]
    pub fn from_secrets(report: &oslo::secrets::sync::SecretReport) -> Moved {
        Moved {
            added_here: report.added_left,
            updated_here: report.updated_left,
            deleted_here: report.deleted_left,
            added_there: report.added_right,
            updated_there: report.updated_right,
            deleted_there: report.deleted_right,
            unchanged: report.unchanged,
        }
    }
}

/// The far end says nothing.
pub fn say_far(_part: Part, _moved: &Moved) {}
