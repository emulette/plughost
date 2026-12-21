use super::{ClapError, Plugin};
use clack_host::prelude::ClapId;
use plughost_core::{InputError, PARAMETER_TEXT_BYTES};

impl Plugin {
    pub(super) fn parameter_range(&mut self, id: u64) -> Result<(u32, f64, f64), ClapError> {
        let cache = self.parameter_cache();
        let parameter = cache
            .get(id)
            .ok_or(ClapError::Input(InputError::UnknownParameter { id }))?;
        let (min, max) = crate::parameter_values::range(parameter.min, parameter.max)
            .ok_or(ClapError::ParameterResult)?;
        Ok((parameter.native.get(), min, max))
    }

    pub(super) fn plain_text(&mut self, native: u32, plain: f64) -> Result<String, ClapError> {
        let params = self
            .shared()
            .extensions()
            .params
            .ok_or(ClapError::ParameterConversion)?;
        let mut buffer = [0u8; PARAMETER_TEXT_BYTES + 1];
        let bytes = params
            .value_to_text(
                &self.instance.plugin_handle(),
                ClapId::new(native),
                plain,
                &mut buffer,
            )
            .map_err(|_| ClapError::ParameterConversion)?;
        if bytes.len() > PARAMETER_TEXT_BYTES {
            return Err(ClapError::ParameterResult);
        }
        String::from_utf8(bytes.to_vec()).map_err(|_| ClapError::ParameterResult)
    }
}
