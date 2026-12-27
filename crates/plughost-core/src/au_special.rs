//! Values exchanged with the native Audio Unit v2 control properties.

/// A native parameter mapping. Status and data1 are MIDI 1.0 bytes. A learn target may
/// leave them at zero. The unit fills them when it receives the matching message.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AuMidiMapping {
    /// Audio Unit scope, zero for global.
    pub scope: u32,
    /// Element within the scope.
    pub element: u32,
    /// Native Audio Unit parameter ID.
    pub parameter: u32,
    /// The bits of AUParameterMIDIMappingFlags, preserved across read and write.
    pub flags: u32,
    /// Minimum and maximum in native parameter units when the SubRange flag is set.
    pub sub_range: [f32; 2],
    /// MIDI channel voice status (0x80 through 0xef), including the channel.
    pub status: u8,
    /// First data byte, for example a controller number.
    pub data1: u8,
}

/// One plugin the Audio Unit declares it can replace. The codes are unsigned FourCCs in
/// big-endian notation, for example `u32::from_be_bytes(*b"aufx")` for an AU effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AuMigrationSource {
    /// OtherPluginFormat, e.g. 3 for AU or 2 for VST.
    pub format: u32,
    /// Component type or the format-specific descriptor.
    pub unit_type: u32,
    /// Component subtype.
    pub subtype: u32,
    /// Component manufacturer.
    pub manufacturer: u32,
}

/// Limit per list of parameter addresses (512 KiB), mappings (2 MiB) or migration sources (1 MiB).
pub const AU_MAX_RECORDS: usize = 65_536;
/// A control string, including an icon URL, has a separate 64 KiB UTF-8 budget.
pub const AU_MAX_TEXT_BYTES: usize = 65_536;
