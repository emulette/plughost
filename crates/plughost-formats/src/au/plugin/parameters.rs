use super::{AUParameter, AuError, Plugin, Retained, parameter_info};
use plughost_core::InputError;
use plughost_core::internal::validate_normalized;

impl Plugin {
    pub(super) fn parameter(&self, id: u64) -> Result<Retained<AUParameter>, AuError> {
        let unit = self.shared_unit()?;
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        (unsafe { unit.parameterTree() })
            // SAFETY: a Retained keeps the object alive, and the call takes plain values.
            .and_then(|tree| unsafe { tree.parameterWithAddress(id) })
            .ok_or(AuError::Input(InputError::UnknownParameter { id }))
    }

    pub(crate) fn parameter_to_plain(&self, id: u64, value: f64) -> Result<f64, AuError> {
        let parameter = self.parameter(id)?;
        validate_normalized(value).map_err(AuError::Input)?;
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        let (min, max) = unsafe {
            (
                f64::from(parameter.minValue()),
                f64::from(parameter.maxValue()),
            )
        };
        if !min.is_finite() || !max.is_finite() || min > max {
            return Err(AuError::ParameterResult);
        }
        let plain = min + value * (max - min);
        // Whole for a discrete parameter, as an edit with `value` selects it.
        Ok(if parameter_info(&parameter).flags.discrete {
            plain.round()
        } else {
            plain
        })
    }

    /// A value the unit reports, normalized, when it is one of the parameter's: in its range or
    /// past an end by rounding.
    pub(crate) fn reported_normalized(&self, id: u64, plain: f64) -> Option<f64> {
        let parameter = self.parameter(id).ok()?;
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        let (min, max) = unsafe { (parameter.minValue(), parameter.maxValue()) };
        crate::parameter_values::reported(plain, f64::from(min), f64::from(max))
    }
}

pub(super) fn group_path(
    group: &objc2_audio_toolbox::AUParameterGroup,
    id: u64,
) -> Option<Vec<plughost_core::ParameterGroup>> {
    // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
    let children = unsafe { group.children() };
    for index in 0..children.count() {
        let node = children.objectAtIndex(index);
        if let Some(parameter) = node.downcast_ref::<AUParameter>()
            // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
            && unsafe { parameter.address() } == id
        {
            return Some(Vec::new());
        }
        if let Some(child) = node.downcast_ref::<objc2_audio_toolbox::AUParameterGroup>()
            && let Some(mut path) = group_path(child, id)
        {
            path.insert(
                0,
                plughost_core::ParameterGroup::new(
                    // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
                    super::text(&*unsafe { child.keyPath() }),
                    // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
                    super::text(&*unsafe { child.displayName() }),
                    None,
                ),
            );
            return Some(path);
        }
    }
    None
}
