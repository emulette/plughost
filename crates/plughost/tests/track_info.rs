use plughost::*;

mod support;

use support::spawn;

/// The track the `track-info` fixture was told, which it gives as every parameter's text.
fn told(chain: &mut Chain, slot: usize) -> String {
    chain.parameter_text(slot, 0, 0.5).unwrap()
}

#[test]
#[ignore = "needs helper and the track-info fixture (.ps1 or .sh build scripts)"]
fn plugins_receive_the_track_its_changes_and_its_removal_and_new_instances_the_current_one() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        // VST3's `IInfoListener` has no track kind.
        let kind = |kind: &'static str| {
            if format == PluginFormat::Clap {
                kind
            } else {
                "-"
            }
        };
        let plugin = support::delay_variant(format, "track-info");
        let mut chain = spawn(std::slice::from_ref(&plugin));
        assert_eq!(told(&mut chain, 0), "untold", "{format:?}");

        let drums = TrackInfo::new("Drums")
            .with_color(TrackColor {
                red: 0xff,
                green: 0x80,
                blue: 0x00,
                alpha: 0x40,
            })
            .with_kind(TrackKind::Return);
        chain.set_track_info(Some(drums)).unwrap();
        let expected = format!("Drums|ff800040|{}", kind("return"));
        assert_eq!(told(&mut chain, 0), expected, "{format:?}");

        chain.set_track_info(Some(TrackInfo::new("Bass"))).unwrap();
        let expected = format!("Bass|-|{}", kind("track"));
        assert_eq!(told(&mut chain, 0), expected, "{format:?}");
        chain
            .insert_slot(1, &ChainSlot::new(plugin.clone()))
            .unwrap();
        assert_eq!(told(&mut chain, 1), expected, "{format:?}");
        let mut recovered = chain.recover(&support::initial(&chain)).unwrap();
        assert_eq!(told(&mut recovered, 0), expected, "{format:?}");

        chain.set_track_info(None).unwrap();
        // A CLAP plugin asks and is told none; a VST3 plugin is given an empty list.
        let expected = if format == PluginFormat::Clap {
            "untold"
        } else {
            "-|-|-"
        };
        assert_eq!(told(&mut chain, 0), expected, "{format:?}");
    }
}
