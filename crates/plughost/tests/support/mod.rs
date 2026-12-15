//! Fixture locations and chain helpers shared by the integration test targets. Build the helper
//! and the test plugins with `scripts/build-helper.sh` and `scripts/build-test-plugins.sh` (the
//! `.ps1` versions on Windows) first.
#![allow(
    dead_code,
    reason = "every test target compiles this module and uses a different subset of it"
)]

#[cfg(target_os = "macos")]
pub mod desktop;
pub mod realtime;
pub mod stall;

/// Desktop activation is process-global; editor tests in one test executable run serially. A
/// failed editor test does not fail the ones after it.
pub fn editor_test() -> std::sync::MutexGuard<'static, ()> {
    static EDITORS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    EDITORS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

use std::fs;
use std::path::{Path, PathBuf};

use plughost::{
    BlockContext, Chain, Events, HostIdentity, Layout, PluginFormat, PluginRef, RoutedChainConfig,
    Timeouts,
};

/// Says why a test returns without judging, on the standard error itself, which the test harness
/// does not capture, so that every run shows it.
pub fn skipped(why: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "skipped: {why}");
}

pub fn target() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")
}

pub fn helper() -> PathBuf {
    target().join(if cfg!(target_os = "macos") {
        "helper/PlughostHelper.app/Contents/MacOS/plughost-helper"
    } else {
        "helper/plughost-helper.exe"
    })
}

pub fn plugins() -> PathBuf {
    target().join("test-plugins")
}

fn extension(format: PluginFormat) -> &'static str {
    match format {
        PluginFormat::Vst3 => "vst3",
        PluginFormat::Clap => "clap",
        _ => unreachable!("fixtures exist for VST3 and CLAP only"),
    }
}

/// A test plugin bundle, such as `plughost-test-delay`, in the format's bundle form.
pub fn bundle(format: PluginFormat, name: &str) -> PathBuf {
    plugins().join(format!("{name}.{}", extension(format)))
}

pub fn fixture(format: PluginFormat, name: &str, class_id: &str) -> PluginRef {
    match format {
        PluginFormat::Vst3 => PluginRef::vst3(bundle(format, name), class_id),
        PluginFormat::Clap => PluginRef::clap(bundle(format, name), class_id),
        other => panic!("no {other:?} fixture bundle"),
    }
}

/// A variant of the delay fixture: the bundle `plughost-test-<name>`, with the class ID the
/// fixture's variant list gives that module name.
pub fn delay_variant(format: PluginFormat, name: &str) -> PluginRef {
    const VARIANTS: &str = include_str!("../../../../test-plugins/delay/src/variant.rs");
    let module = format!("plughost-test-{name}");
    let class = VARIANTS
        .split_once(&format!("\"{module}\","))
        .and_then(|(_, after)| after.trim_start().strip_prefix("0x"))
        .and_then(|after| after.split(',').next())
        .and_then(|hex| u32::from_str_radix(&hex.replace('_', ""), 16).ok())
        .unwrap_or_else(|| panic!("no delay variant {name}"));
    let class_id = match format {
        PluginFormat::Vst3 => format!("706C7567686F737444656C61{class:08X}"),
        _ => format!("com.studio.plughost.test-delay.{class:x}"),
    };
    fixture(format, &module, &class_id)
}

pub fn delay(format: PluginFormat) -> PluginRef {
    delay_variant(format, "delay")
}

pub fn routing(format: PluginFormat) -> PluginRef {
    let class_id = match format {
        PluginFormat::Vst3 => "706C7567686F7374526F7574696E6701",
        _ => "com.studio.plughost.test-routing",
    };
    fixture(format, "plughost-test-routing", class_id)
}

/// The instrument fixture, which plays notes by their IDs with their tuning and pressure.
pub fn synth(format: PluginFormat) -> PluginRef {
    let class_id = match format {
        PluginFormat::Vst3 => "706C7567686F737453796E7468000001",
        _ => "com.studio.plughost.test-synth",
    };
    fixture(format, "plughost-test-synth", class_id)
}

/// The chain's plugins in their initial states, to recover it from.
pub fn initial(chain: &Chain) -> Vec<plughost::ChainSlot> {
    chain
        .references()
        .iter()
        .cloned()
        .map(plughost::ChainSlot::from)
        .collect()
}

/// Loads a fixture in this process, to compare with the helper's.
pub fn native(plugin: &PluginRef) -> Box<dyn plughost_formats::HostedPlugin> {
    // SAFETY: the tests load only the repository's fixture plugins.
    unsafe { plughost_formats::load(plugin, &HostIdentity::default()) }.unwrap()
}

pub fn spawn(plugins: &[PluginRef]) -> Chain {
    spawn_with(plugins, &HostIdentity::default(), Timeouts::default())
}

pub fn spawn_with(plugins: &[PluginRef], identity: &HostIdentity, timeouts: Timeouts) -> Chain {
    Chain::spawn(
        &helper(),
        &plugins
            .iter()
            .cloned()
            .map(plughost::ChainSlot::from)
            .collect::<Vec<_>>(),
        &plughost::SpawnOptions::new(identity.clone(), timeouts),
    )
    .unwrap()
}

/// A stereo-in, stereo-out configuration at 48 kHz with 512-frame blocks.
pub fn stereo_config(chain: &mut Chain) -> RoutedChainConfig {
    let outputs = vec![Layout::Stereo; chain.plugins().len()];
    chain
        .main_bus_config(48_000.0, 512, Layout::Stereo, &outputs)
        .unwrap()
}

pub fn prepare(chain: &mut Chain) {
    let config = stereo_config(chain);
    chain.prepare_audio(&config).unwrap();
}

/// Processes `frames` of constant stereo `value` and returns the left channel.
pub fn block(chain: &mut Chain, frames: usize, value: f32) -> Vec<f32> {
    let input = vec![value; frames];
    let mut left = vec![0.0; frames];
    let mut right = vec![0.0; frames];
    chain
        .process_audio_f32(
            &BlockContext::new(frames),
            &[&input, &input],
            &mut [&mut left, &mut right],
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    left
}

/// Copies a file or a whole directory tree.
pub fn copy(source: &Path, destination: &Path) {
    if source.is_dir() {
        fs::create_dir_all(destination).unwrap();
        for entry in fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            copy(&entry.path(), &destination.join(entry.file_name()));
        }
    } else {
        fs::copy(source, destination).unwrap();
    }
}

/// The plain delay fixture in a prepared single-slot chain.
pub fn prepared_delay(format: PluginFormat) -> Chain {
    let mut chain = spawn(&[delay(format)]);
    prepare(&mut chain);
    chain
}
