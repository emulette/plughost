//! The `editor` item: opens and closes the class's editor without taking the focus.

use plughost::FailureKind;

use super::items::Outcome;
use super::session::{ItemError, Session};

/// Times the editor opens and closes.
const OPENINGS: usize = 5;

pub(super) fn editor(session: &mut Session) -> Result<Outcome, ItemError> {
    let chain = session.prepare(session.rate())?;
    match chain.open_editor_without_focus(0) {
        Err(error)
            if matches!(
                error.kind(),
                FailureKind::Unsupported | FailureKind::NoDisplay
            ) =>
        {
            return Ok(Outcome::skipped(crate::describe(&error)));
        }
        opened => opened?,
    }
    chain.close_editor(0)?;
    for _ in 1..OPENINGS {
        chain.open_editor_without_focus(0)?;
        chain.close_editor(0)?;
    }
    Ok(Outcome::passed(format!(
        "opened and closed {OPENINGS} times"
    )))
}
