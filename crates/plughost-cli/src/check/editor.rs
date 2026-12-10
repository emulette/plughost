//! The `editor` item: opens and closes the class's editor without taking the focus, and asks an
//! editor that takes host sizes for sizes it must adjust, to see that it reports the size it took.
//! The editor is closed at the size it opened at, since some plugins keep their last editor size
//! for every new instance.

use plughost::{Chain, Error, FailureKind};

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
    let Some(initial) = chain.editor_size(0)? else {
        chain.close_editor(0)?;
        return Ok(Outcome::passed(details.join(", ")));
    };
    details.push(format!("initial size {}", size(initial)));
    let mut took = false;
    let resized = resize(chain, &mut took, &mut details);
    let restored = restore(chain, took.then_some(initial));
    let mismatches = resized?;
    if mismatches.is_empty() {
        if let Some(restored) = restored? {
            details.push(format!("restored to {}", size(restored)));
        }
        return Ok(Outcome::passed(details.join(", ")));
    }
    match restored {
        Ok(Some(restored)) => details.push(format!("restored to {}", size(restored))),
        Ok(None) => {}
        Err(error) => details.push(format!("not restored: {}", crate::describe(&error))),
    }
    Ok(Outcome::failed(format!(
        "{EDITOR_SIZE_MISMATCH}: {}; {}",
        mismatches.join("; "),
        details.join(", ")
    )))
}

/// Asks the open editor for each of [`SIZES`] and reopens it, adding what it saw to `details`
/// and setting `took` once the editor takes a size. Returns the sizes the editor took but did not
/// report. The editor is open when this succeeds.
fn resize(
    chain: &mut Chain,
    took: &mut bool,
    details: &mut Vec<String>,
) -> Result<Vec<String>, ItemError> {
    let mut mismatches = Vec::new();
    for asked in SIZES {
        let Some(taken) = chain.resize_editor(0, asked.0, asked.1)? else {
            continue;
        };
        *took = true;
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
    details.extend(reopened_size(chain)?);
    Ok(mismatches)
}

/// Closes the open editor and opens it again, telling the sizes it closed and reopened at:
/// plugins differ in which they reopen at, so neither is judged.
fn reopened_size(chain: &mut Chain) -> Result<Option<String>, ItemError> {
    let closed = chain.editor_size(0)?;
    chain.close_editor(0)?;
    chain.open_editor_without_focus(0)?;
    let reopened = chain.editor_size(0)?;
    Ok(closed.zip(reopened).map(|(closed, reopened)| {
        format!("closed at {}, reopened at {}", size(closed), size(reopened))
    }))
}

/// Closes the editor, first asking it for `initial` when given, opening it if it is closed.
/// Returns the size it reports then.
fn restore(chain: &mut Chain, initial: Option<(u32, u32)>) -> Result<Option<(u32, u32)>, Error> {
    let Some((width, height)) = initial else {
        if chain.editor_size(0)?.is_some() {
            chain.close_editor(0)?;
        }
        return Ok(None);
    };
    if chain.editor_size(0)?.is_none() {
        chain.open_editor_without_focus(0)?;
    }
    chain.resize_editor(0, width, height)?;
    let restored = chain.editor_size(0)?;
    chain.close_editor(0)?;
    Ok(restored)
}
