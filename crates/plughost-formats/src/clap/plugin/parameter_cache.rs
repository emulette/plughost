//! The plugin's parameter list, read again only after the plugin rescans its parameter info
//! (`params.rescan` with `INFO` or `ALL`).

use std::collections::HashMap;

use clack_extensions::params::{ParamInfoBuffer, ParamInfoFlags, PluginParams};
use clack_host::events::Pckn;
use clack_host::events::event_types::{ParamModEvent, ParamValueEvent};
use clack_host::prelude::{ClapId, PluginMainThreadHandle};
use clack_host::utils::Cookie;
use plughost_core::{NoteScope, ParameterFlags, ParameterInfo};

/// More parameters than a plugin has. A plugin that reports more has only the first ones read,
/// so that its count bounds neither the host's memory nor its time.
pub(super) const MAX_PARAMETERS: u32 = 1 << 16;

/// What an event names the parameter it changes by: its ID, and the cookie the plugin gave with it,
/// which spares the plugin a lookup. Plugins must take an event without the cookie, but those built
/// on clap-juce-extensions before 2023 crash on one.
#[derive(Clone, Copy)]
pub(super) struct Target {
    id: ClapId,
    cookie: Cookie,
}

impl Target {
    pub(super) fn without_cookie(id: ClapId) -> Target {
        Target {
            id,
            cookie: Cookie::empty(),
        }
    }

    /// The event that sets the parameter to `plain` for the notes `pckn` names.
    pub(super) fn value(self, time: u32, pckn: Pckn, plain: f64) -> ParamValueEvent {
        // SAFETY: the cookie is the parameter's current one. The plugin ends it only as it is
        // destroyed or with a rescan of `ALL`, which CLAP allows only while it is inactive, and the
        // list is read again after a rescan before an inactive plugin gets events and as it
        // activates.
        unsafe { ParamValueEvent::new(time, self.id, pckn, plain).with_cookie(self.cookie) }
    }

    /// The event that modulates the parameter by `amount`, in plain units, for the notes `pckn`
    /// names.
    pub(super) fn modulation(self, time: u32, pckn: Pckn, amount: f64) -> ParamModEvent {
        // SAFETY: as in `value`.
        unsafe { ParamModEvent::new(time, self.id, pckn, amount).with_cookie(self.cookie) }
    }
}

pub(super) struct Parameter {
    pub info: ParameterInfo,
    pub native: ClapId,
    cookie: Cookie,
    pub min: f64,
    pub max: f64,
    pub module: String,
}

impl Parameter {
    pub(super) fn target(&self) -> Target {
        Target {
            id: self.native,
            cookie: self.cookie,
        }
    }

    /// The plain value for a normalized one, or `None` when the plugin's range is not finite.
    /// Stepped parameters take whole values.
    pub(super) fn plain(&self, normalized: f64) -> Option<f64> {
        let (min, max) = crate::parameter_values::range(self.min, self.max)?;
        let plain = min + normalized * (max - min);
        Some(if self.info.flags.discrete {
            plain.round()
        } else {
            plain
        })
    }

    /// A normalized modulation `amount` as CLAP gives it, in the plain units of the range, or
    /// `None` when the plugin's range is not finite.
    pub(super) fn plain_amount(&self, amount: f64) -> Option<f64> {
        let (min, max) = crate::parameter_values::range(self.min, self.max)?;
        Some(amount * (max - min))
    }

    /// `plain` normalized over the range and clamped to it, or `None` when either is not finite.
    pub(super) fn normalized(&self, plain: f64) -> Option<f64> {
        crate::parameter_values::normalized(plain, self.min, self.max)
    }

    /// A value the plugin reports normalized, when it is one of the parameter's: in the range
    /// or past an end by rounding.
    pub(super) fn reported(&self, plain: f64) -> Option<f64> {
        crate::parameter_values::reported(plain, self.min, self.max)
    }
}

#[derive(Default)]
pub(super) struct ParameterCache {
    parameters: Vec<Parameter>,
    index: HashMap<u64, usize>,
}

impl ParameterCache {
    /// Reads every parameter the plugin describes, up to [`MAX_PARAMETERS`], with the count it
    /// reported. Call on the main thread.
    pub(super) fn read(
        params: Option<PluginParams>,
        handle: &PluginMainThreadHandle,
    ) -> (ParameterCache, u32) {
        let Some(params) = params else {
            return (ParameterCache::default(), 0);
        };
        let count = params.count(handle);
        let mut buffer = ParamInfoBuffer::new();
        let parameters: Vec<Parameter> = (0..count.min(MAX_PARAMETERS))
            .filter_map(|index| {
                let info = params.get_info(handle, index, &mut buffer)?;
                let flags = info.flags;
                let stepped = flags.contains(ParamInfoFlags::IS_STEPPED);
                let name = String::from_utf8_lossy(info.name).into_owned();
                let mut parameter = Parameter {
                    info: {
                        let short_title = name.chars().take(8).collect();
                        let mut parameter_info = ParameterInfo::new(u64::from(info.id.get()), name);
                        parameter_info.short_title = short_title;
                        parameter_info.step_count = if stepped {
                            (info.max_value - info.min_value).round().max(0.0) as u32
                        } else {
                            0
                        };
                        parameter_info.flags = {
                            let mut parameter_flags = ParameterFlags::default();
                            parameter_flags.discrete = stepped;
                            parameter_flags.wrapping = flags.contains(ParamInfoFlags::IS_PERIODIC);
                            parameter_flags.automatable =
                                flags.contains(ParamInfoFlags::IS_AUTOMATABLE);
                            parameter_flags.read_only = flags.contains(ParamInfoFlags::IS_READONLY);
                            parameter_flags.hidden = flags.contains(ParamInfoFlags::IS_HIDDEN);
                            parameter_flags.bypass = flags.contains(ParamInfoFlags::IS_BYPASS);
                            parameter_flags.list = flags.contains(ParamInfoFlags::IS_ENUM);
                            parameter_flags.modulatable =
                                flags.contains(ParamInfoFlags::IS_MODULATABLE);
                            // CLAP gives the note scopes only to an automatable or modulatable
                            // parameter.
                            parameter_flags.note_automation = note_scope(
                                flags,
                                ParamInfoFlags::IS_AUTOMATABLE,
                                [
                                    ParamInfoFlags::IS_AUTOMATABLE_PER_NOTE_ID,
                                    ParamInfoFlags::IS_AUTOMATABLE_PER_KEY,
                                    ParamInfoFlags::IS_AUTOMATABLE_PER_CHANNEL,
                                    ParamInfoFlags::IS_AUTOMATABLE_PER_PORT,
                                ],
                            );
                            parameter_flags.note_modulation = note_scope(
                                flags,
                                ParamInfoFlags::IS_MODULATABLE,
                                [
                                    ParamInfoFlags::IS_MODULATABLE_PER_NOTE_ID,
                                    ParamInfoFlags::IS_MODULATABLE_PER_KEY,
                                    ParamInfoFlags::IS_MODULATABLE_PER_CHANNEL,
                                    ParamInfoFlags::IS_MODULATABLE_PER_PORT,
                                ],
                            );
                            parameter_flags
                        };
                        parameter_info
                    },
                    native: info.id,
                    cookie: info.cookie,
                    min: info.min_value,
                    max: info.max_value,
                    module: String::from_utf8_lossy(info.module).into_owned(),
                };
                parameter.info.default_value = parameter.normalized(info.default_value);
                Some(parameter)
            })
            .collect();
        let index = parameters
            .iter()
            .enumerate()
            .map(|(index, parameter)| (parameter.info.id, index))
            .collect();
        (ParameterCache { parameters, index }, count)
    }

    pub(super) fn get(&self, id: u64) -> Option<&Parameter> {
        self.index.get(&id).map(|&index| &self.parameters[index])
    }

    /// The target of the parameter with native ID `id`, without a cookie for one the list lacks;
    /// `None` for an ID CLAP reserves.
    pub(super) fn target(&self, id: u32) -> Option<Target> {
        match self.get(u64::from(id)) {
            Some(parameter) => Some(parameter.target()),
            None => ClapId::from_raw(id).map(Target::without_cookie),
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Parameter> {
        self.parameters.iter()
    }
}

/// The note scope `flags` give a parameter that has `base`: by note ID, key, channel and port.
fn note_scope(
    flags: ParamInfoFlags,
    base: ParamInfoFlags,
    scopes: [ParamInfoFlags; 4],
) -> NoteScope {
    let mut scope = NoteScope::default();
    if flags.contains(base) {
        let [note_id, key, channel, port] = scopes.map(|scope| flags.contains(scope));
        (scope.note_id, scope.key, scope.channel, scope.port) = (note_id, key, channel, port);
    }
    scope
}
