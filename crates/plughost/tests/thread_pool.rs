//! A CLAP plugin's `thread-pool` tasks through a real helper process: the host runs them offline
//! and refuses them in realtime, where the plugin runs them itself. Build the helper and the test
//! plugins first.
use plughost::*;

mod support;

use support::{block, delay, delay_variant, spawn};

/// Who ran the `thread-pool` fixture's last block's tasks, which it gives as its parameters' text.
fn runner(chain: &mut Chain) -> String {
    chain.parameter_text(0, 0, 0.5).unwrap()
}

/// A chain of `plugin` prepared for `mode`, stereo at 48 kHz in 512-frame blocks.
fn prepared(plugin: &PluginRef, mode: ProcessMode) -> Chain {
    let mut chain = spawn(std::slice::from_ref(plugin));
    let mut config = support::stereo_config(&mut chain);
    config.mode = mode;
    chain.prepare_audio(&config).unwrap();
    chain
}

#[test]
#[ignore = "needs helper and the thread-pool fixture (.ps1 or .sh build scripts)"]
fn the_host_runs_the_tasks_of_a_plugin_offline_and_refuses_them_in_realtime() {
    let pooled = delay_variant(PluginFormat::Clap, "thread-pool");
    // The fixture plays its input at its gain times the share of its tasks that ran once with
    // subnormal numbers flushed, as they are on the processing thread, and as the plain delay fixture plays it at its gain.
    let mut reference = prepared(&delay(PluginFormat::Clap), ProcessMode::Offline);
    let expected: Vec<Vec<f32>> = (0..4).map(|_| block(&mut reference, 512, 1.0)).collect();
    for (mode, ran) in [
        (ProcessMode::Offline, "pool"),
        (ProcessMode::Realtime, "refused"),
    ] {
        let mut chain = prepared(&pooled, mode);
        assert_eq!(runner(&mut chain), "none");
        let played: Vec<Vec<f32>> = (0..4).map(|_| block(&mut chain, 512, 1.0)).collect();
        assert_eq!(played, expected, "{mode:?}");
        assert_eq!(runner(&mut chain), ran, "{mode:?}");
    }
}
