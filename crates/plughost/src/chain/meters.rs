//! Queries for a slot's native metering and display extensions.
use plughost_core::internal::{
    AXIS_NAME_BYTES, validate_curve_points, validate_response_frequencies,
};
use plughost_core::ipc::{Request, Response};
use plughost_core::{MAX_MINI_CURVES, MiniCurve};

use super::{Chain, Error};

impl Chain {
    /// Reads a VST3 controller's PreSonus `IGainReductionInfo` or a CLAP plugin's
    /// `gain-adjustment-metering/0`. The value is in dB, negative for gain reduction.
    /// A controller may reset its peak on read. CLAP reports the last block.
    ///
    /// # Errors
    ///
    /// Fails for an invalid slot, an unsupported or invalid reading, or a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn gain_adjustment_db(&mut self, slot: usize) -> Result<f64, Error> {
        match self.request(Request::GainAdjustment { slot }, self.timeouts.control)? {
            Response::GainAdjustment(db) if db.is_finite() => Ok(db),
            _ => Err(self.protocol_error()),
        }
    }

    /// Renders a CLAP plugin's mini curves, beginning observation if necessary. Each curve
    /// has `points` columns in the plugin's own ranges. Render again when
    /// [`Self::mini_curves_changed`] is true or on resizing. When done, call
    /// [`Self::stop_observing_mini_curves`]. Observation belongs to this plugin instance;
    /// replacing it, including by restoring state, ends observation.
    ///
    /// # Errors
    ///
    /// Fails for an invalid slot, zero points or more than [`crate::MAX_MINI_CURVE_POINTS`],
    /// an unsupported display, more than [`crate::MAX_MINI_CURVES`] curves, a failed render,
    /// or a [helper failure](crate::Chain#helper-failures).
    pub fn mini_curves(&mut self, slot: usize, points: u32) -> Result<Vec<MiniCurve>, Error> {
        validate_curve_points(points).map_err(|error| Error::Input {
            slot: Some(slot),
            error,
        })?;
        match self.request(Request::MiniCurves { slot, points }, self.timeouts.control)? {
            Response::MiniCurves(curves)
                if curves.len() <= MAX_MINI_CURVES
                    && curves.iter().all(|curve| {
                        curve.values.len() == points as usize
                            && [&curve.x_name, &curve.y_name]
                                .iter()
                                .all(|name| name.len() < AXIS_NAME_BYTES && !name.contains('\0'))
                    }) =>
            {
                Ok(curves)
            }
            _ => Err(self.protocol_error()),
        }
    }

    /// Whether the slot's CLAP curves or axis labels need rendering. True before the first
    /// render, after observation ends, and always for dynamic displays. Reading this flag
    /// does not clear it; a successful [`Self::mini_curves`] refreshes a static display.
    ///
    /// # Errors
    ///
    /// Fails for an invalid slot, an unsupported display or a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn mini_curves_changed(&mut self, slot: usize) -> Result<bool, Error> {
        match self.request(Request::MiniCurvesChanged { slot }, self.timeouts.control)? {
            Response::MiniCurvesChanged(changed) => Ok(changed),
            _ => Err(self.protocol_error()),
        }
    }

    /// Stops observing a CLAP display. This has no effect if observation has already ended.
    ///
    /// # Errors
    ///
    /// Fails for an invalid slot, an unsupported display or a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn stop_observing_mini_curves(&mut self, slot: usize) -> Result<(), Error> {
        self.request_done(
            Request::StopObservingMiniCurves { slot },
            self.timeouts.control,
        )
    }

    /// Reads an Audio Unit v2's `kAudioUnitProperty_FrequencyResponse`, giving one native
    /// magnitude per requested frequency in Hz, in the same order. Signed values such as gain in dB
    /// are preserved. Query again after edits.
    ///
    /// # Errors
    ///
    /// Fails for an invalid slot, an empty list, more than [`crate::MAX_RESPONSE_FREQUENCIES`]
    /// bins, negative or non-finite frequencies, an unsupported or failed property read, or a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn frequency_response(
        &mut self,
        slot: usize,
        frequencies_hz: &[f64],
    ) -> Result<Vec<f64>, Error> {
        validate_response_frequencies(frequencies_hz).map_err(|error| Error::Input {
            slot: Some(slot),
            error,
        })?;
        let request = Request::FrequencyResponse {
            slot,
            frequencies_hz: frequencies_hz.to_vec(),
        };
        match self.request(request, self.timeouts.control)? {
            Response::FrequencyResponse(values)
                if values.len() == frequencies_hz.len()
                    && values.iter().all(|value| value.is_finite()) =>
            {
                Ok(values)
            }
            _ => Err(self.protocol_error()),
        }
    }
}
