//! Local code editing for the notebook composer and the Code worksheet.
mod completion;
mod diagnostics;

pub(in crate::ui) use completion::{accept, suffix, suggestions};
pub(in crate::ui) use diagnostics::{Draft, Status};
