//! The `editor` item: opens and closes the class's editor without taking the focus, and asks an
//! editor that takes host sizes for sizes it must adjust, to see that it reports the size it took.
//! The editor is closed at the size it opened at, since some plugins keep their last editor size
//! for every new instance.

use plughost::{Chain, Error, FailureKind};

use super::items::{Outcome, RATE};
use super::session::{ItemError, Session};
use crate::errors::{EDITOR_SIZE_MISMATCH, SIZE_NOT_RESTORED};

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
    let restored = restore(chain, took.then_some(initial).and_then(restorable));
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
        Err(error) => details.push(format!("{SIZE_NOT_RESTORED}: {}", crate::describe(&error))),
    }
    // Hosts ask an editor for sizes near those it can take, not these, so this warns.
    Ok(Outcome::warning(format!(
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

/// The size to ask an editor that took other sizes for when it closes: `initial`, unless it is
/// one [`Chain::resize_editor`] refuses, as a CLAP editor that reports a size of zero gives.
fn restorable(initial: (u32, u32)) -> Option<(u32, u32)> {
    let fits = |length: u32| length > 0 && i32::try_from(length).is_ok();
    (fits(initial.0) && fits(initial.1)).then_some(initial)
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

#[cfg(test)]
mod tests {
    use super::restorable;

    #[test]
    fn restores_only_sizes_resize_editor_takes() {
        assert_eq!(restorable((640, 480)), Some((640, 480)));
        assert_eq!(restorable((1, 1)), Some((1, 1)));
        assert_eq!(restorable((0, 0)), None);
        assert_eq!(restorable((640, 0)), None);
        assert_eq!(restorable((0, 480)), None);
        assert_eq!(restorable((1 << 31, 480)), None);
        assert_eq!(restorable((i32::MAX as u32, 1)), Some((i32::MAX as u32, 1)));
    }
}
