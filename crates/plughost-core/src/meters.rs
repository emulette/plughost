//! On-demand meter and display readings.

use crate::InputError;

/// Maximum horizontal resolution of a mini curve. Even one point per pixel on an 8K display fits.
pub const MAX_MINI_CURVE_POINTS: u32 = 8192;
/// Limit the display to 64 overlaid curves, or 1 MiB of 16-bit values at maximum resolution.
pub const MAX_MINI_CURVES: usize = 64;
/// The Audio Unit frequency response property's fixed bin count.
pub const MAX_RESPONSE_FREQUENCIES: usize = 1024;
/// Room for one axis label, including its trailing NUL.
pub const AXIS_NAME_BYTES: usize = 256;

/// A CLAP `mini-curve-display/3` curve in the plugin's own axis ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MiniCurve {
    /// The native kind, e.g. 1 for a gain response or 3 for a transfer curve.
    pub kind: i32,
    /// Points from left to right. 1 is the bottom and 65534 the top. Omit 0 and 65535.
    pub values: Vec<u16>,
    /// The horizontal axis label, empty when unavailable.
    pub x_name: String,
    /// The vertical axis label, empty when unavailable.
    pub y_name: String,
}

impl MiniCurve {
    /// Constructs a curve from native CLAP values and axis names.
    #[must_use]
    pub fn new(kind: i32, values: Vec<u16>, x_name: String, y_name: String) -> Self {
        Self {
            kind,
            values,
            x_name,
            y_name,
        }
    }
}

/// Validates a mini curve width before allocating the plugin's output buffers.
///
/// # Errors
///
/// Fails for zero points or more than [`MAX_MINI_CURVE_POINTS`].
pub fn validate_curve_points(points: u32) -> Result<(), InputError> {
    if !(1..=MAX_MINI_CURVE_POINTS).contains(&points) {
        return Err(InputError::MiniCurvePoints);
    }
    Ok(())
}

/// Validates the input to the Audio Unit frequency response property.
///
/// # Errors
///
/// Fails for an empty or oversized request or a negative or non-finite frequency.
pub fn validate_response_frequencies(hz: &[f64]) -> Result<(), InputError> {
    if hz.is_empty()
        || hz.len() > MAX_RESPONSE_FREQUENCIES
        || !hz.iter().all(|f| f.is_finite() && *f >= 0.0)
    {
        return Err(InputError::ResponseFrequencies);
    }
    Ok(())
}
