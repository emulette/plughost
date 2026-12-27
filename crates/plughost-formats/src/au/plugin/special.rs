//! Main-thread control of AUv2 properties and MusicDevice. Keep the bridge alive until
//! native calls and copies of borrowed migration descriptors are complete.

use std::ptr::{self, NonNull};

use objc2::rc::Retained;
use objc2_audio_toolbox::{
    AUAudioUnitV2Bridge, AUParameterMIDIMapping, AUParameterMIDIMappingFlags, AudioUnit,
    AudioUnitGetProperty, AudioUnitGetPropertyInfo, AudioUnitOtherPluginDesc,
    AudioUnitParameterValueTranslation, AudioUnitSetProperty, MusicDeviceStartNote,
    MusicDeviceStdNoteParams, MusicDeviceStopNote, kAudioUnitErr_InvalidProperty,
    kAudioUnitErr_InvalidPropertyValue, kAudioUnitMigrateProperty_FromPlugin,
    kAudioUnitMigrateProperty_OldAutomation, kAudioUnitProperty_AddParameterMIDIMapping,
    kAudioUnitProperty_AllParameterMIDIMappings, kAudioUnitProperty_HotMapParameterMIDIMapping,
    kAudioUnitProperty_IconLocation, kAudioUnitProperty_NickName,
    kAudioUnitProperty_RemoveParameterMIDIMapping, kAudioUnitScope_Global,
    kMusicDeviceProperty_SupportsStartStopNote, kMusicNoteEvent_Unused, kOtherPluginFormat_AU,
};
use objc2_core_audio_types::AudioClassDescription;
use objc2_core_foundation::{CFArray, CFRetained, CFString, CFType, CFURL};
use plughost_core::internal::{AU_MAX_RECORDS, AU_MAX_TEXT_BYTES};
use plughost_core::{AuMidiMapping, AuMigrationSource, InputError, StatePurpose};

use super::{AuError, Plugin, parse_class_id, plist};

const ALL: u32 = kAudioUnitProperty_AllParameterMIDIMappings;
const ADD: u32 = kAudioUnitProperty_AddParameterMIDIMapping;
const HOT: u32 = kAudioUnitProperty_HotMapParameterMIDIMapping;

struct Control(Retained<AUAudioUnitV2Bridge>);

fn check(status: i32) -> Result<(), AuError> {
    match status {
        0 => Ok(()),
        _ => Err(AuError::ControlStatus(status)),
    }
}

impl Control {
    fn unit(&self) -> AudioUnit {
        // SAFETY: the retained bridge owns this AudioUnit for the duration of each call.
        unsafe { self.0.audioUnit() }
    }

    /// Reads a fixed-size global property, including one with an input value.
    ///
    /// # Safety
    ///
    /// T must be the full native layout of the property, with any input fields initialized.
    unsafe fn get<T: Copy>(&self, property: u32, mut value: T) -> Result<T, AuError> {
        let mut bytes = size_of::<T>() as u32;
        // SAFETY: the caller supplies the property's native type. Both output pointers
        // refer to locals that outlive the call and the unit belongs to the retained bridge.
        check(unsafe {
            AudioUnitGetProperty(
                self.unit(),
                property,
                kAudioUnitScope_Global,
                0,
                NonNull::from(&mut value).cast(),
                NonNull::from(&mut bytes),
            )
        })?;
        if bytes as usize != size_of::<T>() {
            return Err(AuError::ControlResult);
        }
        Ok(value)
    }

    /// # Safety
    ///
    /// The property must return a nullable, owned Core Foundation object.
    unsafe fn copy_object(&self, property: u32) -> Result<Option<CFRetained<CFType>>, AuError> {
        // SAFETY: the property returns a CFTypeRef by the copy rule.
        let raw = unsafe { self.get(property, ptr::null_mut::<CFType>()) }?;
        Ok(NonNull::new(raw).map(|object| {
            // SAFETY: ownership transferred to the caller on success.
            unsafe { CFRetained::from_raw(object) }
        }))
    }

    fn supports_notes(&self) -> Result<bool, AuError> {
        // SAFETY: SupportsStartStopNote is a UInt32.
        match unsafe { self.get(kMusicDeviceProperty_SupportsStartStopNote, 0u32) } {
            Err(AuError::ControlStatus(code)) if code == kAudioUnitErr_InvalidProperty => Ok(false),
            result => result.map(|flag| flag != 0),
        }
    }

    fn mappings(&self) -> Result<Vec<AuMidiMapping>, AuError> {
        let mut size = 0;
        // SAFETY: the size is a local output. The writable flag is optional.
        check(unsafe {
            AudioUnitGetPropertyInfo(
                self.unit(),
                ALL,
                kAudioUnitScope_Global,
                0,
                &mut size,
                ptr::null_mut(),
            )
        })?;
        let count = mapping_count(size)?;
        if count == 0 {
            return Ok(Vec::new());
        }
        // Another thread may learn a mapping between these calls. Read no more than the
        // announced size, honor a shorter reply and omit unused zero-filled entries.
        let mut mappings = vec![native_mapping(AuMidiMapping::default()); count];
        // SAFETY: size is exactly the allocated mapping array's size, verified above.
        check(unsafe {
            AudioUnitGetProperty(
                self.unit(),
                ALL,
                kAudioUnitScope_Global,
                0,
                NonNull::from(mappings.as_mut_slice()).cast(),
                NonNull::from(&mut size),
            )
        })?;
        let actual = mapping_count(size)?;
        if actual > count {
            return Err(AuError::ControlResult);
        }
        mappings
            .into_iter()
            .take(actual)
            .filter(|m| m.mStatus != 0)
            .map(public_mapping)
            .collect()
    }

    fn set_mappings(&self, property: u32, mappings: &[AuMidiMapping]) -> Result<(), AuError> {
        if mappings.len() > AU_MAX_RECORDS
            || mappings.iter().any(|m| {
                !m.sub_range.into_iter().all(f32::is_finite)
                    || (matches!(property, ALL | ADD)
                        && (!(0x80..0xf0).contains(&m.status) || m.data1 > 127))
            })
        {
            return Err(AuError::Input(InputError::AuControl));
        }
        let native: Vec<_> = mappings.iter().copied().map(native_mapping).collect();
        let data = if native.is_empty() {
            ptr::null()
        } else {
            native.as_ptr().cast()
        };
        // SAFETY: these four properties take arrays of AUParameterMIDIMapping. An empty
        // array is the null, zero-byte remove-property request for All or HotMap.
        check(unsafe {
            AudioUnitSetProperty(
                self.unit(),
                property,
                kAudioUnitScope_Global,
                0,
                data,
                size_of_val(native.as_slice()) as u32,
            )
        })
    }
}

fn mapping_count(bytes: u32) -> Result<usize, AuError> {
    let bytes = bytes as usize;
    let stride = size_of::<AUParameterMIDIMapping>();
    if !bytes.is_multiple_of(stride) || bytes / stride > AU_MAX_RECORDS {
        return Err(AuError::ControlResult);
    }
    Ok(bytes / stride)
}

fn native_mapping(m: AuMidiMapping) -> AUParameterMIDIMapping {
    AUParameterMIDIMapping {
        mScope: m.scope,
        mElement: m.element,
        mParameterID: m.parameter,
        mFlags: AUParameterMIDIMappingFlags(m.flags),
        mSubRangeMin: m.sub_range[0],
        mSubRangeMax: m.sub_range[1],
        mStatus: m.status,
        mData1: m.data1,
        reserved1: 0,
        reserved2: 0,
        reserved3: 0,
    }
}

fn public_mapping(m: AUParameterMIDIMapping) -> Result<AuMidiMapping, AuError> {
    let sub_range = [m.mSubRangeMin, m.mSubRangeMax];
    if !sub_range.into_iter().all(f32::is_finite) {
        return Err(AuError::ControlResult);
    }
    Ok(AuMidiMapping {
        scope: m.mScope,
        element: m.mElement,
        parameter: m.mParameterID,
        flags: m.mFlags.0,
        sub_range,
        status: m.mStatus,
        data1: m.mData1,
    })
}

fn text(value: &CFString) -> Result<String, AuError> {
    if value.length() as usize > AU_MAX_TEXT_BYTES {
        return Err(AuError::ControlResult);
    }
    let text = value.to_string();
    if text.len() > AU_MAX_TEXT_BYTES {
        return Err(AuError::ControlResult);
    }
    Ok(text)
}

impl Plugin {
    fn control(&self) -> Result<Control, AuError> {
        self.shared_unit()?
            .downcast::<AUAudioUnitV2Bridge>()
            .map(Control)
            .map_err(|_| AuError::ControlUnsupported)
    }

    pub(super) fn supports_start_stop_note(&self) -> Result<bool, AuError> {
        self.control()?.supports_notes()
    }

    pub(super) fn start_note(
        &self,
        group: u32,
        pitch: f32,
        velocity: f32,
        offset: u32,
    ) -> Result<u32, AuError> {
        if !(0.0..128.0).contains(&pitch) || !(0.0..128.0).contains(&velocity) {
            return Err(AuError::Input(InputError::AuControl));
        }
        let control = self.control()?;
        if !control.supports_notes()? {
            return Err(AuError::ControlUnsupported);
        }
        let mut params = MusicDeviceStdNoteParams {
            argCount: 2,
            mPitch: pitch,
            mVelocity: velocity,
        };
        let mut note = 0;
        // SAFETY: the instrument implements StartNote. Its standard two-argument params are
        // the fixed prefix of MusicDeviceNoteParams with no trailing controls. The output
        // and params are locals valid throughout the call.
        check(unsafe {
            MusicDeviceStartNote(
                control.unit(),
                kMusicNoteEvent_Unused,
                group,
                NonNull::from(&mut note),
                offset,
                NonNull::from(&mut params).cast(),
            )
        })?;
        Ok(note)
    }

    pub(super) fn stop_note(&self, group: u32, note: u32, offset: u32) -> Result<(), AuError> {
        let control = self.control()?;
        if !control.supports_notes()? {
            return Err(AuError::ControlUnsupported);
        }
        // SAFETY: the bridge retains this MusicDevice. Only scalar arguments follow it.
        check(unsafe { MusicDeviceStopNote(control.unit(), group, note, offset) })
    }

    pub(super) fn midi_mappings(&self) -> Result<Vec<AuMidiMapping>, AuError> {
        self.control()?.mappings()
    }
    pub(super) fn set_midi_mappings(&self, mappings: &[AuMidiMapping]) -> Result<(), AuError> {
        self.control()?.set_mappings(ALL, mappings)
    }
    pub(super) fn add_midi_mapping(&self, mapping: AuMidiMapping) -> Result<(), AuError> {
        self.control()?.set_mappings(ADD, &[mapping])
    }
    pub(super) fn remove_midi_mapping(&self, mapping: AuMidiMapping) -> Result<(), AuError> {
        self.control()?
            .set_mappings(kAudioUnitProperty_RemoveParameterMIDIMapping, &[mapping])
    }
    pub(super) fn learn_midi_mapping(&self, target: Option<AuMidiMapping>) -> Result<(), AuError> {
        self.control()?.set_mappings(HOT, target.as_slice())
    }
    pub(super) fn learned_midi_mapping(&self) -> Result<Option<AuMidiMapping>, AuError> {
        let control = self.control()?;
        // SAFETY: HotMap returns exactly one AUParameterMIDIMapping when available.
        match unsafe { control.get(HOT, native_mapping(AuMidiMapping::default())) } {
            Err(AuError::ControlStatus(code)) if code == kAudioUnitErr_InvalidPropertyValue => {
                Ok(None)
            }
            result => public_mapping(result?).map(Some),
        }
    }

    pub(super) fn nickname(&self) -> Result<Option<String>, AuError> {
        // SAFETY: NickName returns a retained CFStringRef or null.
        let value = unsafe { self.control()?.copy_object(kAudioUnitProperty_NickName) }?;
        value
            .map(|object| {
                let name = object
                    .downcast::<CFString>()
                    .map_err(|_| AuError::ControlResult)?;
                text(&name)
            })
            .transpose()
    }

    pub(super) fn set_nickname(&self, name: Option<&str>) -> Result<(), AuError> {
        if name.is_some_and(|s| s.len() > AU_MAX_TEXT_BYTES) {
            return Err(AuError::Input(InputError::AuControl));
        }
        let control = self.control()?;
        let string = name.map(CFString::from_str);
        let value = string.as_deref().map_or(ptr::null(), ptr::from_ref);
        let (data, bytes) = if value.is_null() {
            (ptr::null(), 0)
        } else {
            (
                (&raw const value).cast(),
                size_of::<*const CFString>() as u32,
            )
        };
        // SAFETY: both the CFString and the local CFStringRef live through the call.
        // Null data and zero bytes request removal of the property.
        check(unsafe {
            AudioUnitSetProperty(
                control.unit(),
                kAudioUnitProperty_NickName,
                kAudioUnitScope_Global,
                0,
                data,
                bytes,
            )
        })
    }

    pub(super) fn icon_url(&self) -> Result<Option<String>, AuError> {
        // SAFETY: IconLocation returns a retained CFURLRef or null.
        let value = unsafe { self.control()?.copy_object(kAudioUnitProperty_IconLocation) }?;
        value
            .map(|object| {
                let url = object
                    .downcast::<CFURL>()
                    .map_err(|_| AuError::ControlResult)?;
                text(&url.string())
            })
            .transpose()
    }

    pub(super) fn migration_sources(&self) -> Result<Vec<AuMigrationSource>, AuError> {
        let control = self.control()?;
        // SAFETY: FromPlugin returns a retained CFArrayRef of plain descriptor pointers.
        let object = unsafe { control.copy_object(kAudioUnitMigrateProperty_FromPlugin) }?;
        let array = object
            .ok_or(AuError::ControlResult)?
            .downcast::<CFArray>()
            .map_err(|_| AuError::ControlResult)?;
        let count = array.count();
        if count as usize > AU_MAX_RECORDS {
            return Err(AuError::ControlResult);
        }
        let mut sources = Vec::with_capacity(count as usize);
        for index in 0..count {
            // SAFETY: the index is in bounds. These elements are pointers to descriptors,
            // not CF objects. Copy each while both the array and its unit live.
            let pointer = unsafe { array.value_at_index(index) }.cast::<AudioUnitOtherPluginDesc>();
            if pointer.is_null() {
                return Err(AuError::ControlResult);
            }
            // SAFETY: the FromPlugin contract keeps the non-null descriptor alive here.
            let desc = unsafe { pointer.read_unaligned() };
            sources.push(AuMigrationSource {
                format: desc.format,
                unit_type: desc.plugin.mType,
                subtype: desc.plugin.mSubType,
                manufacturer: desc.plugin.mManufacturer,
            });
        }
        Ok(sources)
    }

    pub(super) fn translate_automation(
        &self,
        source: AuMigrationSource,
        parameter: u32,
        value: f32,
    ) -> Result<(u32, f32), AuError> {
        if !value.is_finite() {
            return Err(AuError::Input(InputError::AuControl));
        }
        let translation = AudioUnitParameterValueTranslation {
            otherDesc: AudioUnitOtherPluginDesc {
                format: source.format,
                plugin: AudioClassDescription {
                    mType: source.unit_type,
                    mSubType: source.subtype,
                    mManufacturer: source.manufacturer,
                },
            },
            otherParamID: parameter,
            otherValue: value,
            auParamID: 0,
            auValue: f32::NAN,
        };
        // SAFETY: OldAutomation reads the old fields of this native structure and writes
        // the AU ID and value into the same buffer.
        let translated = unsafe {
            self.control()?
                .get(kAudioUnitMigrateProperty_OldAutomation, translation)
        }?;
        if !translated.auValue.is_finite() {
            return Err(AuError::ControlResult);
        }
        Ok((translated.auParamID, translated.auValue))
    }

    pub(super) fn restore_legacy_state(&mut self, bytes: &[u8]) -> Result<(), AuError> {
        let state = plist::decode(bytes)?;
        let desc = parse_class_id(&plist::inspect_dictionary(&state)?.class_id)?;
        let source = AuMigrationSource {
            format: kOtherPluginFormat_AU,
            unit_type: desc.componentType,
            subtype: desc.componentSubType,
            manufacturer: desc.componentManufacturer,
        };
        if !self.migration_sources()?.contains(&source) {
            return Err(AuError::StateMismatch);
        }
        // Keep the predecessor's identity in ClassInfo so the replacement can migrate it.
        self.restore_dictionary(state, StatePurpose::Preset)
    }
}
