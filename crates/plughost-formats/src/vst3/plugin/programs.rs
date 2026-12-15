use super::{MemoryStream, Plugin, StateKind, Vst3Error, lock, stream_ptr, wide_string};
use plughost_core::{
    FactoryPreset, FactoryPresetId, InputError, MAX_FACTORY_PRESETS, MAX_STATE_BYTES,
};
use vst3::Steinberg::Vst::{
    IComponentHandlerTrait, IEditControllerTrait, IProgramListData, IProgramListDataTrait,
    IUnitInfo, IUnitInfoTrait, ProgramListInfo, UnitInfo,
};
use vst3::Steinberg::{kResultOk, kResultTrue};

impl Plugin {
    /// Lists each unit's factory programs. IDs are scoped to this plugin class. Lists and
    /// programs the plugin cannot describe are left out; at most [`MAX_FACTORY_PRESETS`] are
    /// listed.
    pub(crate) fn factory_presets(&self) -> Result<Vec<FactoryPreset>, Vst3Error> {
        let units = self
            .controller
            .cast::<IUnitInfo>()
            .ok_or(Vst3Error::FactoryPresetsUnsupported)?;
        // Counts are bounded like the listing, so a bogus count cannot stall the owning thread.
        let bound = |count: i32| 0..count.min(MAX_FACTORY_PRESETS as i32);
        let mut unit_lists = Vec::new();
        // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
        for unit_index in bound(unsafe { units.getUnitCount() }) {
            // SAFETY: UnitInfo is plain C data the plugin fills in.
            let mut unit: UnitInfo = unsafe { std::mem::zeroed() };
            // SAFETY: a ComPtr keeps the interface alive, and the out-parameters are locals.
            if unsafe { units.getUnitInfo(unit_index, &mut unit) } == kResultOk
                && unit.programListId != -1
                && !unit_lists.contains(&(unit.id, unit.programListId))
            {
                unit_lists.push((unit.id, unit.programListId));
            }
        }
        let mut presets = Vec::new();
        let mut lists = Vec::new();
        // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
        for list_index in bound(unsafe { units.getProgramListCount() }) {
            // SAFETY: ProgramListInfo is plain C data the plugin fills in.
            let mut list: ProgramListInfo = unsafe { std::mem::zeroed() };
            // SAFETY: a ComPtr keeps the interface alive, and the out-parameters are locals.
            if unsafe { units.getProgramListInfo(list_index, &mut list) } != kResultOk
                || list.id == -1
                || lists.contains(&list.id)
            {
                continue;
            }
            lists.push(list.id);
            for program_index in bound(list.programCount) {
                let mut name = [0; 128];
                // SAFETY: a ComPtr keeps the interface alive, and `name` is a local String128.
                if unsafe { units.getProgramName(list.id, program_index, &mut name) } != kResultOk {
                    continue;
                }
                for &(unit_id, _) in unit_lists.iter().filter(|(_, id)| *id == list.id) {
                    if presets.len() == MAX_FACTORY_PRESETS {
                        return Ok(presets);
                    }
                    presets.push({
                        let mut factory_preset = FactoryPreset::new(
                            FactoryPresetId::Vst3 {
                                unit_id,
                                list_id: list.id,
                                program_index,
                            },
                            wide_string(&name),
                        );
                        factory_preset.group = Some(wide_string(&list.name));
                        factory_preset
                    });
                }
            }
        }
        Ok(presets)
    }

    /// Selects through the unit's program-change parameter and flushes it to the processor.
    /// Prepare first. Pending edits are discarded. The caller must stage on a separate instance
    /// for failure atomicity.
    pub(crate) fn select_factory_preset(&mut self, id: &FactoryPresetId) -> Result<(), Vst3Error> {
        let FactoryPresetId::Vst3 {
            unit_id,
            program_index,
            ..
        } = id
        else {
            return Err(Vst3Error::InvalidFactoryPreset);
        };
        if !self
            .factory_presets()?
            .iter()
            .any(|preset| preset.id == *id)
        {
            return Err(Vst3Error::InvalidFactoryPreset);
        }
        if lock(&self.engine).prepared.is_none() {
            return Err(Vst3Error::NotPrepared);
        }
        let parameters = self.parameter_cache();
        let index = (0..parameters.len())
            .find(|&index| {
                let flags = parameters.info(index).flags;
                parameters.unit(index) == *unit_id && flags.program_change && !flags.read_only
            })
            .ok_or(Vst3Error::FactoryPresetsUnsupported)?;
        let steps = parameters.info(index).step_count;
        let value = if steps == 0 {
            0.0
        } else {
            f64::from(*program_index) / f64::from(steps)
        };
        if value > 1.0 {
            return Err(Vst3Error::FactoryPresetMetadata);
        }
        let id = parameters.native_id(index);
        self.handler.take_pending();
        // As `set_parameter`, the controller's answer is not checked: some plugins refuse every
        // `setParamNormalized` and take the change only through `performEdit`.
        // SAFETY: a ComPtr keeps the controller alive, the handler is this host's own, and both
        // calls take plain values.
        unsafe {
            self.controller.setParamNormalized(id, value);
            if self.handler.performEdit(id, value) != kResultOk {
                return Err(Vst3Error::Input(plughost_core::InputError::EventCapacity));
            }
        }
        self.flush_edits()
    }

    /// Saves the data the component's `IProgramListData` gives of a listed program.
    pub(crate) fn program_data(&mut self, id: &FactoryPresetId) -> Result<Vec<u8>, Vst3Error> {
        let (programs, list_id, program_index) = self.program_list_data(id)?;
        let stream = MemoryStream::bounded(StateKind::Preset, MAX_STATE_BYTES);
        // SAFETY: a ComPtr keeps the interface alive, and the stream is this host's own, alive
        // across the call.
        let result =
            unsafe { programs.getProgramData(list_id, program_index, stream_ptr(&stream)) };
        if stream.exceeded() {
            return Err(Vst3Error::StateTooLarge);
        }
        if result != kResultOk {
            return Err(Vst3Error::GetProgramData(result));
        }
        Ok(stream.take_bytes())
    }

    /// Replaces a listed program's data through the component's `IProgramListData`.
    pub(crate) fn set_program_data(
        &mut self,
        id: &FactoryPresetId,
        data: &[u8],
    ) -> Result<(), Vst3Error> {
        if data.len() > MAX_STATE_BYTES {
            return Err(Vst3Error::Input(InputError::StateSize));
        }
        let (programs, list_id, program_index) = self.program_list_data(id)?;
        let stream = MemoryStream::from_bytes(data, StateKind::Preset);
        // SAFETY: a ComPtr keeps the interface alive, and the stream is this host's own, alive
        // across the call.
        let result =
            unsafe { programs.setProgramData(list_id, program_index, stream_ptr(&stream)) };
        if result != kResultOk {
            return Err(Vst3Error::SetProgramData(result));
        }
        Ok(())
    }

    /// The component's `IProgramListData`, when it gives the data of the list of `id`, a
    /// program the controller lists, and the program's list ID and index. The SDK allows its
    /// calls only on an initialized instance that is not set up for processing, so a prepared
    /// plugin refuses them.
    fn program_list_data(
        &self,
        id: &FactoryPresetId,
    ) -> Result<(vst3::ComPtr<IProgramListData>, i32, i32), Vst3Error> {
        let FactoryPresetId::Vst3 {
            list_id,
            program_index,
            ..
        } = *id
        else {
            return Err(Vst3Error::InvalidFactoryPreset);
        };
        if !self
            .factory_presets()?
            .iter()
            .any(|preset| preset.id == *id)
        {
            return Err(Vst3Error::InvalidFactoryPreset);
        }
        let engine = lock(&self.engine);
        if engine.prepared.is_some() {
            return Err(Vst3Error::ProgramDataWhilePrepared);
        }
        let instance = engine.handle()?;
        drop(engine);
        let programs = instance
            .component
            .cast::<IProgramListData>()
            .ok_or(Vst3Error::ProgramDataUnsupported)?;
        // SAFETY: a ComPtr keeps the interface alive, and the call takes a plain value.
        if unsafe { programs.programDataSupported(list_id) } != kResultTrue {
            return Err(Vst3Error::ProgramDataUnsupported);
        }
        Ok((programs, list_id, program_index))
    }
}
