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

/// Ask the unit for its abbreviated label only for a user-facing listing or detail query,
/// keeping the extra call off preparation and the paths that set or convert a value.
pub(super) fn listed_info(parameter: &AUParameter) -> plughost_core::ParameterInfo {
    const SHORT_TITLE_CHARS: usize = 8;
    let mut info = parameter_info(parameter);
    // A v2 bridge can return nil when the unit has no shortened name despite the SDK's
    // nonnull declaration.
    // SAFETY: the parameter is live, the method takes an NSInteger and returns NSString or nil.
    let short: Option<Retained<super::NSString>> =
        unsafe { objc2::msg_send![parameter, displayNameWithLength: SHORT_TITLE_CHARS as isize] };
    let short = short.as_deref().map(super::text);
    info.short_title = short
        .as_deref()
        .unwrap_or(&info.title)
        .chars()
        .take(SHORT_TITLE_CHARS)
        .collect();
    info
}

/// Like the CLAP parameter listing, bound how many addresses one request can return.
const MAX_PARAMETER_ADDRESSES: usize = 1 << 16;

pub(super) fn dependents(parameter: &AUParameter) -> Vec<u64> {
    // SAFETY: the parameter is live and the getter takes no arguments.
    let Some(addresses) = (unsafe { parameter.dependentParameters() }) else {
        return Vec::new();
    };
    (0..addresses.count().min(MAX_PARAMETER_ADDRESSES))
        .map(|i| addresses.objectAtIndex(i).unsignedLongLongValue())
        .collect()
}

pub(super) fn overview_index(
    unit: &super::AUAudioUnit,
    tree: &objc2_audio_toolbox::AUParameterTree,
    id: u64,
) -> Option<u32> {
    // SAFETY: the tree is live and the getter takes no arguments.
    let count = unsafe { tree.allParameters() }
        .count()
        .min(MAX_PARAMETER_ADDRESSES);
    // SAFETY: the unit is live and the call takes a bounded count.
    let addresses = unsafe { unit.parametersForOverviewWithCount(count as isize) };
    (0..addresses.count().min(count))
        .find(|&i| addresses.objectAtIndex(i).unsignedLongLongValue() == id)
        .map(|i| i as u32)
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
