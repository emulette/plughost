//! The `editor` item: opens and closes the class's editor without taking the focus, and asks an
//! editor that takes host sizes for sizes it must adjust, to see that it reports the size it took.

use plughost::{Chain, FailureKind};

use super::items::{Outcome, RATE};
use super::session::{ItemError, Session};
use crate::errors::EDITOR_SIZE_MISMATCH;

/// Times the editor opens and closes.
const OPENINGS: usize = 5;
/// Sizes too small and too large for any editor to take as they are.
const SIZES: [(u32, u32); 2] = [(1, 1), (8192, 8192)];

fn size((width, height): (u32, u32)) -> String {
    format!("{width}x{height}")
}

pub fn editor(session: &mut Session) -> Result<Outcome, ItemError> {
    let chain = session.prepare(RATE)?;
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
    chain.open_editor_without_focus(0)?;
    let mut details = vec![format!("opened and closed {OPENINGS} times")];
    let mut mismatches = Vec::new();
    for asked in SIZES {
        let Some(taken) = chain.resize_editor(0, asked.0, asked.1)? else {
            continue;
        };
        details.push(format!("asked {}, took {}", size(asked), size(taken)));
        if let Some(reported) = chain.editor_size(0)?
            && reported != taken
        {
            mismatches.push(format!(
                "asked {}, took {}, reports {}",
                size(asked),
                size(taken),
                size(reported)
            ));
        }
    }
    let reopened = reopened_size(chain)?;
    details.extend(reopened);
    let details = details.join(", ");
    Ok(if mismatches.is_empty() {
        Outcome::passed(details)
    } else {
        Outcome::failed(format!(
            "{EDITOR_SIZE_MISMATCH}: {}; {details}",
            mismatches.join("; ")
        ))
    })
}

/// Closes the open editor and opens it again, telling the sizes it closed and reopened at:
/// plugins differ in which they reopen at, so neither is judged.
fn reopened_size(chain: &mut Chain) -> Result<Option<String>, ItemError> {
    let closed = chain.editor_size(0)?;
    chain.close_editor(0)?;
    chain.open_editor_without_focus(0)?;
    let reopened = chain.editor_size(0)?;
    chain.close_editor(0)?;
    Ok(closed.zip(reopened).map(|(closed, reopened)| {
        format!("closed at {}, reopened at {}", size(closed), size(reopened))
    }))
}
