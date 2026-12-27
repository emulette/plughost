//! The `Contents/Resources/moduleinfo.json` fast path: class information without loading the
//! binary. The SDK reads these files as JSON5, and so does this. A file that does not parse is
//! ignored during discovery, leaving native inspection to an explicit scan.

use std::path::Path;

use plughost_core::{PluginFormat, PluginId, PluginInfo, PluginKind};

const AUDIO_MODULE_CLASS: &str = "Audio Module Class";
/// The longest module info read: SDK-generated files take a few kilobytes.
const MAX_MODULE_INFO_BYTES: usize = 16 << 20;

pub(super) fn read(bundle: &Path) -> Option<Vec<PluginInfo>> {
    parse(&text(bundle)?)
}

/// The text of a `.vst3` bundle's module info, when it has one.
fn text(bundle: &Path) -> Option<String> {
    if !bundle.extension()?.eq_ignore_ascii_case("vst3") {
        return None;
    }
    let path = bundle
        .join("Contents")
        .join("Resources")
        .join("moduleinfo.json");
    crate::read::text_within(&path, MAX_MODULE_INFO_BYTES).ok()
}

/// Gives each of `classes` the classes it replaces: from the bundle's module info when it has
/// one that parses, which the SDK has a host read in place of the factory's compatibility class,
/// and otherwise from `factory`, the JSON that class gave. The helper asks no factory of a bundle
/// with module info, so module info that does not parse gives none.
pub(super) fn apply_bundle_compatibility(
    bundle: &Path,
    factory: Option<&str>,
    classes: &mut [PluginInfo],
) {
    let module_info =
        text(bundle).and_then(|text| json5::from_str::<crate::document::Document>(&text).ok());
    match (module_info, factory) {
        (Some(document), _) => apply(&document.0["Compatibility"], classes),
        (None, Some(factory)) => apply_compatibility(factory, classes),
        (None, None) => {}
    }
}

pub(super) fn parse(text: &str) -> Option<Vec<PluginInfo>> {
    let root = json5::from_str::<crate::document::Document>(text).ok()?.0;
    let mut classes = classes(&root)?;
    apply(&root["Compatibility"], &mut classes);
    Some(classes)
}

/// Gives each of `classes` the classes it replaces, as `IPluginCompatibility`'s JSON lists them,
/// in the form of module info's `Compatibility`: `[{ "New": <class ID>, "Old": [<class IDs>] }]`.
/// JSON that does not parse, and entries without a class ID, are left out.
pub(super) fn apply_compatibility(text: &str, classes: &mut [PluginInfo]) {
    if let Ok(document) = json5::from_str::<crate::document::Document>(text) {
        apply(&document.0, classes);
    }
}

fn apply(compatibility: &serde_json::Value, classes: &mut [PluginInfo]) {
    let Some(entries) = compatibility.as_array() else {
        return;
    };
    let id = |value: &serde_json::Value| {
        value
            .as_str()
            .filter(|id| is_class_id(id))
            .map(|id| PluginId::new(PluginFormat::Vst3, id))
    };
    for entry in entries {
        let Some(new) = id(&entry["New"]) else {
            continue;
        };
        let Some(class) = classes.iter_mut().find(|class| class.id == new) else {
            continue;
        };
        // A set, as the JSON comes from the plugin and may list one class many times.
        let mut listed: std::collections::HashSet<PluginId> =
            class.replaces.iter().cloned().collect();
        for old in entry["Old"].as_array().into_iter().flatten().filter_map(id) {
            if old != new && listed.insert(old.clone()) {
                class.replaces.push(old);
            }
        }
    }
}

fn is_class_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn classes(root: &serde_json::Value) -> Option<Vec<PluginInfo>> {
    let factory = |key: &str| {
        root["Factory Info"][key]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    root["Classes"]
        .as_array()?
        .iter()
        .filter(|class| class["Category"] == AUDIO_MODULE_CLASS)
        .map(|class| {
            let text = |key: &str| class[key].as_str().map(str::to_owned);
            let categories: Vec<String> = class["Sub Categories"]
                .as_array()
                .map(|all| {
                    all.iter()
                        .filter_map(|c| c.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let class_id = text("CID")?;
            if !is_class_id(&class_id) {
                return None;
            }
            Some({
                let mut plugin_info = PluginInfo::new(
                    PluginId::new(PluginFormat::Vst3, class_id),
                    text("Name")?,
                    if categories.iter().any(|c| c == "Instrument") {
                        PluginKind::Instrument
                    } else {
                        PluginKind::Effect
                    },
                );
                plugin_info.vendor = text("Vendor")
                    .filter(|vendor| !vendor.is_empty())
                    .unwrap_or_else(|| factory("Vendor"));
                plugin_info.metadata.url = factory("URL");
                plugin_info.metadata.email = factory("E-Mail");
                plugin_info.version = text("Version").unwrap_or_default();
                plugin_info.sdk_version = text("SDKVersion").unwrap_or_default();
                plugin_info.categories = categories;
                plugin_info
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDK_STYLE: &str = r#"{
      "Name": "dxLevel",
      // written by the SDK's moduleinfotool
      "Factory Info": { "Vendor": "accentize", "URL": "a, b // not a comment", "E-Mail": "sdk@example.org", },
      "Classes": [
        {
          "CID": "abcdef019182faeb4163747a44784c76",
          "Category": "Audio Module Class",
          "Name": "dxLevel",
          "Vendor": "",
          "Version": "1.0.1",
          "SDKVersion": "VST 3.7.8",
          "Sub Categories": [ "Fx", "RoomFx", ],
        },
        { "CID": "ABCDEF011234ABCD4163747A44784C76", "Category": "Component Controller Class", "Name": "x", },
      ],
    }"#;

    #[test]
    fn sdk_style_files_parse_to_audio_classes() {
        let classes = parse(SDK_STYLE).unwrap();
        assert_eq!(classes.len(), 1);
        let class = &classes[0];
        assert_eq!(
            class.id.class_id().as_str(),
            "ABCDEF019182FAEB4163747A44784C76"
        );
        assert_eq!(class.name, "dxLevel");
        assert_eq!(class.vendor, "accentize");
        assert_eq!(class.metadata.url, "a, b // not a comment");
        assert_eq!(class.metadata.email, "sdk@example.org");
        assert_eq!(class.categories, ["Fx", "RoomFx"]);
        assert_eq!(class.kind, PluginKind::Effect);
    }

    #[test]
    fn json5_syntax_beyond_comments_and_trailing_commas_is_accepted() {
        let classes = parse(
            r#"{ Classes: [{
                CID: 'abcdef019182faeb4163747a44784c76',
                Category: 'Audio Module Class',
                Name: 'x',
            }] }"#,
        )
        .unwrap();
        assert_eq!(
            classes[0].id.class_id().as_str(),
            "ABCDEF019182FAEB4163747A44784C76"
        );
    }

    #[test]
    fn unreadable_files_are_not_used() {
        assert_eq!(parse("{ Classes: [ }"), None);
        assert_eq!(
            parse(
                r#"{"Classes": [{"CID": "short", "Category": "Audio Module Class", "Name": "x"}]}"#
            ),
            None
        );
    }

    #[test]
    fn compatibility_gives_a_class_the_classes_it_replaces() {
        const NEW: &str = "ABCDEF019182FAEB4163747A44784C76";
        const OLD: &str = "565354327061726B7370616365000000";
        let text = format!(
            r#"{{
              Classes: [{{ CID: '{NEW}', Category: 'Audio Module Class', Name: 'x' }}],
              Compatibility: [
                {{ New: '{}', Old: ['{OLD}', 'short', '{}', '{NEW}'] }},
                {{ New: '00000000000000000000000000000001', Old: ['{OLD}'] }},
              ],
            }}"#,
            NEW.to_ascii_lowercase(),
            OLD.to_ascii_lowercase()
        );
        let classes = parse(&text).unwrap();
        assert_eq!(
            classes[0].replaces,
            [PluginId::new(PluginFormat::Vst3, OLD)]
        );
        // A factory's JSON is the array alone; JSON that does not parse changes nothing.
        let mut classes = classes;
        apply_compatibility("[{", &mut classes);
        apply_compatibility(
            &format!(r#"[{{"New": "{NEW}", "Old": ["00000000000000000000000000000002"]}}]"#),
            &mut classes,
        );
        assert_eq!(classes[0].replaces.len(), 2);
    }
}
