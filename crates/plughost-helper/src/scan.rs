//! Scan mode: load one VST3, CLAP, or Audio Unit bundle and report its classes, or list the registered Audio Units. Each
//! message is progress, so loading the module and the work after it each get the application's
//! stall timeout, and a slow load does not cut off its enumeration and unloading.

use std::io;
use std::path::Path;

use plughost_core::HostIdentity;
use plughost_core::ipc::Response;
use plughost_formats::vst3::Module;

use crate::Responder;

pub(crate) fn scan(bundle: &Path, host: &HostIdentity, responder: &Responder) -> io::Result<()> {
    let has_extension = |name: &str| {
        bundle
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case(name))
    };
    if has_extension("component") {
        return scan_audio_units(bundle, responder);
    }
    if has_extension("clap") {
        // SAFETY: plugin code runs only in this helper process, so whatever it does stays in it.
        let entry = match unsafe { plughost_formats::clap::Entry::load(bundle) } {
            Ok(entry) => entry,
            Err(error) => {
                return responder.fail(None, error.failure());
            }
        };
        responder.send(&Response::ModuleLoaded)?;
        match entry.classes() {
            Ok(classes) => send(classes, responder)?,
            Err(error) => {
                return responder.fail(None, error.failure());
            }
        }
        // The entry deinitializes after its classes are reported.
        drop(entry);
    } else {
        // SAFETY: plugin code runs only in this helper process, so whatever it does stays in it.
        let module = match unsafe { Module::load_with_host(bundle, host) } {
            Ok(module) => module,
            Err(error) => {
                return responder.fail(None, error.failure());
            }
        };
        responder.send(&Response::ModuleLoaded)?;
        send(module.classes(), responder)?;
        // The application reads the JSON: the helper has no JSON reader of its own. A module with
        // module info is not asked, as the SDK has a host read that instead.
        let module_info = bundle.join("Contents/Resources/moduleinfo.json");
        if !module_info.is_file()
            && let Some(compatibility) = module.compatibility()
        {
            responder.send(&Response::Compatibility(compatibility))?;
        }
        // The module unloads after its classes are reported.
        drop(module);
    }
    responder.send(&Response::Done)
}

fn send(classes: Vec<plughost_core::PluginInfo>, responder: &Responder) -> io::Result<()> {
    for class in classes {
        responder.send(&Response::Class(class))?;
    }
    Ok(())
}

/// Reports the units of an Audio Unit bundle: loading it registers them, without making any.
#[cfg(target_os = "macos")]
fn scan_audio_units(bundle: &Path, responder: &Responder) -> io::Result<()> {
    // SAFETY: plugin code runs only in this helper process, so whatever it does stays in it.
    match unsafe { plughost_formats::au::bundle_classes(bundle) } {
        Ok(classes) => {
            responder.send(&Response::ModuleLoaded)?;
            send(classes, responder)?;
            responder.send(&Response::Done)
        }
        Err(error) => responder.fail(None, error.failure()),
    }
}

#[cfg(not(target_os = "macos"))]
fn scan_audio_units(_: &Path, responder: &Responder) -> io::Result<()> {
    let failure = plughost_core::Failure::new(
        plughost_core::FailureKind::Unsupported,
        "Audio Unit bundles load on macOS only",
    );
    responder.fail(None, failure)
}

/// Reports the Audio Units in the system registry. Reading the registry loads no plugin code.
pub(crate) fn list_audio_units(responder: &Responder) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    for class in plughost_formats::au::components() {
        responder.send(&Response::Class(class))?;
    }
    responder.send(&Response::Done)
}
