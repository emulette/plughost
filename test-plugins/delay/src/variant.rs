//! Which variant a copy of this binary plays. The build scripts copy the one binary under several
//! bundle names, and the name of the module the host loaded picks the variant, so the faults
//! still trigger at the native entry points (`GetPluginFactory`, the CLAP entry, `process`).

use std::sync::OnceLock;

use crate::errors;

include!("../variants.rs");

/// The variant named by the module this code was loaded from.
pub fn variant() -> Variant {
    static VARIANT: OnceLock<Variant> = OnceLock::new();
    *VARIANT.get_or_init(|| {
        Variant::of_module(&crate::module_stem::module_stem()).expect(errors::UNKNOWN_VARIANT)
    })
}
