use crate::InputError;

/// The highest render quality, as Audio Units take it: `kRenderQuality_Max`.
pub const MAX_RENDER_QUALITY: u8 = 127;

/// The most UTF-8 bytes of a [`TrackInfo`] name: CLAP's name buffer less its terminating NUL.
pub const TRACK_NAME_BYTES: usize = 255;

/// The track a chain's plugins play on, as an application tells them with
/// `Chain::set_track_info`: CLAP plugins through `track-info`, VST3 plugins through
/// `IInfoListener`, and Audio Units its name alone, as their context name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrackInfo {
    /// The track's name, or `None` to tell none: at most [`TRACK_NAME_BYTES`] UTF-8 bytes,
    /// without NUL.
    pub name: Option<String>,
    /// The track's color, or `None` to tell none. Audio Units are not told it.
    pub color: Option<TrackColor>,
    /// What the track is. Only CLAP plugins are told it.
    pub kind: TrackKind,
}

impl TrackInfo {
    /// A track named `name`, without a color, of [`TrackKind::Track`].
    #[must_use]
    pub fn new(name: impl Into<String>) -> TrackInfo {
        TrackInfo {
            name: Some(name.into()),
            color: None,
            kind: TrackKind::Track,
        }
    }

    /// The track with `color`.
    #[must_use]
    pub fn with_color(mut self, color: TrackColor) -> TrackInfo {
        self.color = Some(color);
        self
    }

    /// The track as one of `kind`.
    #[must_use]
    pub fn with_kind(mut self, kind: TrackKind) -> TrackInfo {
        self.kind = kind;
        self
    }

    /// Checks that every format can carry the name as it is.
    ///
    /// # Errors
    ///
    /// Fails with [`InputError::TrackName`] for a name over [`TRACK_NAME_BYTES`] or with a NUL.
    pub fn validate(&self) -> Result<(), InputError> {
        match &self.name {
            Some(name) if name.len() > TRACK_NAME_BYTES || name.contains('\0') => {
                Err(InputError::TrackName)
            }
            _ => Ok(()),
        }
    }
}

/// A track's color, 8 bits a component; an `alpha` of 255 is opaque.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrackColor {
    /// Red.
    pub red: u8,
    /// Green.
    pub green: u8,
    /// Blue.
    pub blue: u8,
    /// Opacity.
    pub alpha: u8,
}

impl TrackColor {
    /// An opaque color.
    #[must_use]
    pub const fn rgb(red: u8, green: u8, blue: u8) -> TrackColor {
        TrackColor {
            red,
            green,
            blue,
            alpha: u8::MAX,
        }
    }
}

/// What a track is, as CLAP's `track-info` tells plugins, which may start with settings suited
/// to it, such as fully wet on a return track.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TrackKind {
    /// An ordinary track.
    #[default]
    Track,
    /// A return (send, effects) track.
    Return,
    /// A bus (group) track.
    Bus,
    /// The master track.
    Master,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_every_format_carries_is_at_most_255_bytes_without_nul() {
        assert_eq!(TrackInfo::new("é".repeat(127) + "x").validate(), Ok(()));
        for name in ["a\0b".to_owned(), "x".repeat(TRACK_NAME_BYTES + 1)] {
            assert_eq!(TrackInfo::new(name).validate(), Err(InputError::TrackName));
        }
    }
}
