//! The CLAP voice configuration and the path from a project to a plugin.

use crate::{InputError, TRACK_NAME_BYTES, TrackColor};

/// The polyphony of the active CLAP plugin's current patch, from `voice-info`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceInfo {
    /// How many voices the current patch can play, not the number sounding now.
    pub count: u32,
    /// The most voices the instrument can play at once.
    pub capacity: u32,
    /// Whether overlapping notes at one address can be distinguished by note ID.
    pub supports_overlapping_notes: bool,
}

/// A level of a CLAP project location, from the project down to the plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProjectElementKind {
    /// The project itself.
    Project,
    /// A group of tracks.
    TrackGroup,
    /// A track, optionally of a particular [kind](ProjectTrackKind).
    Track,
    /// A plugin or another device.
    Device,
    /// A chain within a device.
    DeviceChain,
}

/// What a track on the path to a CLAP plugin holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProjectTrackKind {
    /// An instrument track.
    Instrument,
    /// An audio track.
    Audio,
    /// A track for both MIDI and audio.
    Hybrid,
    /// A return track.
    Return,
    /// The master track.
    Master,
}

/// One element of the path supplied through CLAP's `project-location/2`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProjectElement {
    /// The kind of element.
    pub kind: ProjectElementKind,
    /// The track's kind, only for [tracks](ProjectElementKind::Track).
    pub track: Option<ProjectTrackKind>,
    /// Its index within the parent.
    pub index: Option<u32>,
    /// The host's identifier, at most 1023 UTF-8 bytes without NUL.
    pub id: Option<String>,
    /// Its name, at most 255 UTF-8 bytes without NUL.
    pub name: Option<String>,
    /// Its color.
    pub color: Option<TrackColor>,
}

impl ProjectElement {
    /// An element of this kind with no optional information.
    #[must_use]
    pub const fn new(kind: ProjectElementKind) -> Self {
        Self {
            kind,
            track: None,
            index: None,
            id: None,
            name: None,
            color: None,
        }
    }
}

/// Bound the native array to 64 levels of nesting. The string limits leave room for CLAP's
/// terminating NUL in a path and a name.
///
/// # Errors
///
/// Rejects an unrepresentable path with [`InputError::ProjectLocation`].
pub fn validate_project_location(path: &[ProjectElement]) -> Result<(), InputError> {
    const MAX_DEPTH: usize = 64;
    const ID_BYTES: usize = 1023;
    let invalid = |s: &str, limit| s.len() > limit || s.contains('\0');
    if path.len() > MAX_DEPTH
        || path.iter().any(|element| {
            (element.track.is_some() && element.kind != ProjectElementKind::Track)
                || element
                    .id
                    .as_deref()
                    .is_some_and(|id| invalid(id, ID_BYTES))
                || element
                    .name
                    .as_deref()
                    .is_some_and(|name| invalid(name, TRACK_NAME_BYTES))
        })
    {
        return Err(InputError::ProjectLocation);
    }
    Ok(())
}

/// Information retained across a fresh instance of the same slot.
#[derive(Clone, Default)]
pub struct SlotContext {
    /// Whether a path was given, even an empty path to clear it.
    pub location: Option<Vec<ProjectElement>>,
    /// The octave number of middle C given by the application.
    pub middle_c: Option<i8>,
    /// The nickname the application assigned to this Audio Unit.
    pub au_nickname: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_location_fits_the_native_fields_or_fails_before_delivery() {
        let mut element = ProjectElement::new(ProjectElementKind::Track);
        element.track = Some(ProjectTrackKind::Instrument);
        element.name = Some("한".repeat(85));
        element.id = Some("a".repeat(1023));
        assert!(validate_project_location(&vec![element.clone(); 64]).is_ok());
        let rejected = Err(InputError::ProjectLocation);
        assert_eq!(
            validate_project_location(&vec![element.clone(); 65]),
            rejected
        );
        let validate =
            |element: &ProjectElement| validate_project_location(std::slice::from_ref(element));
        element.id = Some("a".repeat(1024));
        assert_eq!(validate(&element), rejected);
        element.id = None;
        element.name = Some("한".repeat(86));
        assert_eq!(validate(&element), rejected);
        element.name = Some("a\0b".to_owned());
        assert_eq!(validate(&element), rejected);
        element.name = None;
        element.kind = ProjectElementKind::Device;
        assert_eq!(validate(&element), rejected);
        assert!(validate_project_location(&[]).is_ok());
    }
}
