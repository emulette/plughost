//! Chain definitions: reading and writing them, and opening the chains they define.
use std::path::Path;

use plughost::{
    CHAIN_DEFINITION_SCHEMA, Chain, ChainDefinition, ChainLayout, DefinitionError, Layout,
    MAX_STATE_BYTES, ParameterAddress, ParameterSetting, ParameterTitleError, ParameterValue,
    PluginFormat, PluginId, PluginRef, SlotDefinition, SlotState, SpawnOptions, StatePurpose,
};

mod support;

use support::{delay, helper};

fn clap_delay() -> PluginId {
    PluginId::new(
        PluginFormat::Clap,
        "com.studio.plughost.test-delay.79000001",
    )
}

fn syntax(result: Result<ChainDefinition, DefinitionError>) {
    assert!(
        matches!(result, Err(DefinitionError::Syntax(_))),
        "{result:?}"
    );
}

#[test]
fn a_definition_reads_back_what_it_writes() {
    let definition = ChainDefinition::new(vec![
        SlotDefinition::new(clap_delay())
            .with_names("plughost test delay", "plughost")
            .with_state(SlotState::File(
                Path::new("states").join("delay.plughost-state"),
            ))
            .with_parameter(ParameterSetting::new(
                ParameterAddress::Id(0),
                ParameterValue::Normalized(0.25),
            ))
            .with_parameter(ParameterSetting::new(
                ParameterAddress::Title("Gain".to_owned()),
                ParameterValue::Text("0.5".to_owned()),
            ))
            .with_parameter(ParameterSetting::new(
                ParameterAddress::Id(1),
                ParameterValue::Plain(3.0),
            ))
            .with_host_bypass(true),
        SlotDefinition::new(clap_delay()),
    ])
    .with_layout(ChainLayout::widened(Layout::Mono, 2, 1, Layout::Stereo));
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("chain.json");
    definition.write(&path).unwrap();
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["schema"], CHAIN_DEFINITION_SCHEMA);
    assert_eq!(
        written["slots"][0]["state"]["file"],
        "states/delay.plughost-state"
    );
    // The state file keeps its relative path through a read and a write.
    let read = ChainDefinition::read(&path).unwrap();
    assert_eq!(
        (&read.slots, &read.layout),
        (&definition.slots, &definition.layout)
    );
    read.write(&path).unwrap();
    assert_eq!(ChainDefinition::read(&path).unwrap(), read);

    let unwritable = ChainDefinition::new(vec![SlotDefinition::new(clap_delay()).with_parameter(
        ParameterSetting::new(ParameterAddress::Id(0), ParameterValue::Plain(f64::NAN)),
    )]);
    assert!(matches!(
        unwritable.to_json(),
        Err(DefinitionError::NonFinite { slot: 0 })
    ));
    // A layout that would not read back is not written.
    let unreadable = ChainDefinition::new(vec![SlotDefinition::new(clap_delay())])
        .with_layout(ChainLayout::uniform(Layout::Stereo, 2));
    assert!(matches!(
        unreadable.write(&path),
        Err(DefinitionError::LayoutSlots {
            outputs: 2,
            slots: 1
        })
    ));
}

#[test]
fn a_definition_takes_json5_and_defaults_and_refuses_what_it_does_not_know() {
    let minimal = r#"{
        // A comment, as a file written by hand has.
        schema: 1,
        slots: [{plugin: {format: "clap", class_id: "com.studio.plughost.test-delay.79000001"}}],
    }"#;
    assert_eq!(
        ChainDefinition::parse(minimal, Path::new("")).unwrap(),
        ChainDefinition::new(vec![SlotDefinition::new(clap_delay())])
    );
    let later = r#"{schema: 2, slots: [], routing: "parallel"}"#;
    assert!(matches!(
        ChainDefinition::parse(later, Path::new("")),
        Err(DefinitionError::Schema(2))
    ));
    syntax(ChainDefinition::parse(
        r#"{schema: 1, slots: [], routing: "parallel"}"#,
        Path::new(""),
    ));
    syntax(ChainDefinition::parse("{slots: []}", Path::new("")));
    // Nesting deep enough to overflow the stack, were it not bounded.
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    syntax(ChainDefinition::parse(&deep, Path::new("")));
    syntax(ChainDefinition::parse(
        "{schema: 0, slots: []}",
        Path::new(""),
    ));
    syntax(ChainDefinition::parse(
        r#"{schema: 1, slots: [{plugin: {format: "clap", class_id: "x", name: "x"}}]}"#,
        Path::new(""),
    ));
    syntax(ChainDefinition::parse(
        r#"{schema: 1, slots: [], layout: {input: "stereo", outputs: ["stereo"]}}"#,
        Path::new(""),
    ));
    syntax(ChainDefinition::parse(
        r#"{schema: 1, layout: {input: "5.1", outputs: []}}"#,
        Path::new(""),
    ));
    let slot = |parameter: &str| {
        format!(
            r#"{{schema: 1, slots: [{{plugin: {{format: "clap", class_id: "x"}}, parameters: [{parameter}]}}]}}"#
        )
    };
    for parameter in [
        "{normalized: 0.5}",
        r#"{id: 0, title: "Gain", normalized: 0.5}"#,
        "{id: 0}",
        "{id: 0, normalized: 0.5, plain: 1}",
        // JSON5 reads NaN as null, which a present field may not be.
        "{id: 0, normalized: NaN, plain: 1}",
    ] {
        syntax(ChainDefinition::parse(&slot(parameter), Path::new("")));
    }
    assert!(matches!(
        ChainDefinition::parse(
            r#"{schema: 1, slots: [{plugin: {format: "clap", class_id: "x"}, state: "AAAA"}]}"#,
            Path::new("")
        ),
        Err(DefinitionError::State { slot: 0, .. })
    ));
}

#[test]
fn a_state_file_longer_than_any_state_is_refused_as_too_long() {
    let directory = tempfile::tempdir().unwrap();
    // Sparse, so it takes no space. One byte past an identity and a payload of the most bytes
    // each, the 16-byte header and three 12-byte section headers.
    let file = std::fs::File::create(directory.path().join("long.plughost-state")).unwrap();
    file.set_len(2 * MAX_STATE_BYTES as u64 + 16 + 3 * 12 + 1)
        .unwrap();
    let definition = ChainDefinition::parse(
        r#"{schema: 1, slots: [{plugin: {format: "clap", class_id: "x"}, state: {file: "long.plughost-state"}}]}"#,
        directory.path(),
    )
    .unwrap();
    let result = definition.open(
        Path::new("no helper"),
        |id| Some(PluginRef::clap("x.clap", id.class_id().as_str())),
        &SpawnOptions::default(),
    );
    assert!(
        matches!(
            result,
            Err(DefinitionError::StateFile { slot: 0, ref error })
                if error.kind() == std::io::ErrorKind::FileTooLarge
        ),
        "{result:?}"
    );
}

#[test]
#[ignore = "needs helper and test plugins"]
fn a_definition_opens_its_slots_with_state_then_values_then_host_bypass() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let plugin = delay(format);
        let resolve = |id: &PluginId| (id == plugin.id()).then(|| plugin.clone());
        let mut chain = Chain::spawn(
            &helper(),
            &[plugin.clone().into()],
            &SpawnOptions::default(),
        )
        .unwrap();
        chain.set_parameter(0, 0, 0.25).unwrap();
        let state = chain.save_state(0, StatePurpose::Project).unwrap();
        let text = chain.parameter_text(0, 0, 0.5).unwrap();
        let plain = chain.parameter_to_plain(0, 0, 0.75).unwrap();
        drop(chain);

        let directory = tempfile::tempdir().unwrap();
        std::fs::create_dir(directory.path().join("states")).unwrap();
        std::fs::write(
            directory.path().join("states").join("delay"),
            state.to_bytes(),
        )
        .unwrap();
        let path = directory.path().join("chain.json");
        ChainDefinition::new(vec![
            // The value given after the state replaces the state's.
            SlotDefinition::new(plugin.id().clone())
                .with_state(SlotState::File(Path::new("states").join("delay")))
                .with_parameter(ParameterSetting::new(
                    ParameterAddress::Title("Gain".to_owned()),
                    ParameterValue::Text(text),
                )),
            SlotDefinition::new(plugin.id().clone())
                .with_state(SlotState::Inline(state))
                .with_parameter(ParameterSetting::new(
                    ParameterAddress::Id(0),
                    ParameterValue::Plain(plain),
                ))
                .with_host_bypass(true),
        ])
        .write(&path)
        .unwrap();
        // The state file is found from the definition's directory, wherever the process runs.
        let mut chain = ChainDefinition::read(&path)
            .unwrap()
            .open(&helper(), resolve, &SpawnOptions::default())
            .unwrap();
        let gain = |chain: &mut Chain, slot| {
            chain
                .parameters(slot)
                .unwrap()
                .into_iter()
                .find(|(info, _)| info.id == 0)
                .and_then(|(_, value)| value)
        };
        assert_eq!(gain(&mut chain, 0), Some(0.5), "{format:?}");
        assert_eq!(gain(&mut chain, 1), Some(0.75), "{format:?}");
        assert_eq!(
            (chain.host_bypass(0).unwrap(), chain.host_bypass(1).unwrap()),
            (false, true)
        );

        let unknown = ChainDefinition::new(vec![SlotDefinition::new(clap_delay()).with_parameter(
            ParameterSetting::new(
                ParameterAddress::Title("gain".to_owned()),
                ParameterValue::Normalized(0.5),
            ),
        )]);
        let resolve_clap = |_: &PluginId| -> Option<PluginRef> { Some(delay(PluginFormat::Clap)) };
        assert!(matches!(
            unknown.open(&helper(), resolve_clap, &SpawnOptions::default()),
            Err(DefinitionError::Parameter {
                slot: 0,
                error: ParameterTitleError::NotFound,
                ..
            })
        ));
        assert!(matches!(
            unknown.open(&helper(), |_| None, &SpawnOptions::default()),
            Err(DefinitionError::Plugin { slot: 0, .. })
        ));
    }
}
