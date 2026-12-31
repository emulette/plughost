use super::*;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const CHILD_ROOT: &str = "PLUGHOST_CACHE_INTERRUPTION_TEST";
const READY: &str = "cache serializer paused";

fn entry(name: &str) -> Entry {
    Entry {
        fingerprint: Vec::new(),
        outcome: ScanOutcome::Found(vec![entry_info(name)]),
        failures: 0,
    }
}

#[test]
fn outcomes_read_back_from_the_cache_form() {
    let mut instrument = plughost_core::PluginInfo::new(
        plughost_core::PluginId::new(
            plughost_core::PluginFormat::Vst3,
            "0123456789abcdef0123456789abcdef",
        ),
        "Synth",
        plughost_core::PluginKind::Instrument,
    );
    instrument.vendor = "Vendor".into();
    instrument.metadata.url = "https://example.org".into();
    instrument.metadata.email = "synth@example.org".into();
    instrument.version = "1.2.3".into();
    instrument.sdk_version = "VST 3.7".into();
    instrument.categories = vec!["Instrument".into(), "Synth".into()];
    instrument.replaces = vec![plughost_core::PluginId::new(
        plughost_core::PluginFormat::Vst3,
        "56535432706C676864656C6179000000",
    )];
    let mut midi_effect = entry_info("midi effect");
    midi_effect.kind = plughost_core::PluginKind::MidiEffect;
    midi_effect.metadata.description = "Arpeggiator".into();
    midi_effect.metadata.manual_url = "https://example.org/manual".into();
    midi_effect.metadata.support_url = "https://example.org/support".into();
    let mut music_effect = entry_info("music effect");
    music_effect.kind = plughost_core::PluginKind::MusicEffect;
    for outcome in [
        ScanOutcome::Found(vec![
            instrument,
            entry_info("effect"),
            midi_effect,
            music_effect,
        ]),
        ScanOutcome::Failed(plughost_core::Failure::new(
            plughost_core::FailureKind::TimedOut,
            "stalled",
        )),
        ScanOutcome::Crashed("exit code 3".into()),
        ScanOutcome::UnsupportedArchitecture,
    ] {
        let entry = Entry {
            fingerprint: Vec::new(),
            outcome,
            failures: 1,
        };
        let json = serde_json::to_vec(&entry).unwrap();
        assert!(serde_json::from_slice::<Entry>(&json).unwrap() == entry);
    }
}

fn entry_info(name: &str) -> plughost_core::PluginInfo {
    plughost_core::PluginInfo::new(
        plughost_core::PluginId::new(plughost_core::PluginFormat::Clap, "test-cache"),
        name,
        plughost_core::PluginKind::Effect,
    )
}

/// The real cache model serializes into the real temporary file before this external
/// serialization boundary stops. It never returns, so the buffer cannot flush or rename yet.
struct Paused<'a>(&'a Cache);
impl Serialize for Paused<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let _ = self.0.serialize(serializer)?;
        #[expect(
            clippy::disallowed_methods,
            reason = "the child process tells the test it is ready on its standard output"
        )]
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "{READY}").unwrap();
        stdout.flush().unwrap();
        loop {
            std::thread::park();
        }
    }
}

fn interrupted_writer_child(root: PathBuf) -> ! {
    let path = root.join("cache.json");
    let mut writer = Writer::open(&path).unwrap();
    writer.cache.bundles.insert(
        root.join("second.clap"),
        entry(&"large name ".repeat(4_000)),
    );
    snapshot(&path, &root, &Paused(&writer.cache)).unwrap();
    panic!("the parent must terminate the paused writer");
}

#[test]
fn killing_a_paused_snapshot_writer_preserves_the_previous_cache() {
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        interrupted_writer_child(root.into());
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.json");
    let first = root.path().join("first.clap");
    let second = root.path().join("second.clap");
    fs::write(&first, []).unwrap();
    fs::write(&second, []).unwrap();
    let mut writer = Writer::open(&path).unwrap();
    writer.update(&first, Some(entry("first"))).unwrap();
    writer.finish().unwrap();
    let before = fs::read(&path).unwrap();

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "scan::cache::tests::killing_a_paused_snapshot_writer_preserves_the_previous_cache",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ROOT, root.path())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (ready, entered) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if line.unwrap().ends_with(READY) {
                let _ = ready.send(());
                break;
            }
        }
    });
    let observed = entered.recv_timeout(Duration::from_secs(10));
    // Always reap before asserting, including when the child failed before the barrier.
    let killed = child.kill();
    child.wait().unwrap();
    reader.join().unwrap();
    observed.unwrap();
    killed.unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    let temporary = fs::read_dir(root.path())
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".plughost-cache-")
        })
        .unwrap()
        .path();
    let partial = fs::read(&temporary).unwrap();
    assert!(!partial.is_empty());
    assert!(serde_json::from_slice::<Cache>(&partial).is_err());
    assert_eq!(load(&path).bundles.len(), 1);
    // Killing the child released the sidecar lock; an orphan temporary is never a snapshot.
    let mut writer = Writer::open(&path).unwrap();
    writer.update(&second, Some(entry("second"))).unwrap();
    writer.finish().unwrap();
    assert_eq!(load(&path).bundles.len(), 2);
    assert!(temporary.exists());
}

#[test]
fn a_finished_writer_releases_the_lock_while_its_file_is_still_open_elsewhere() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.json");
    let writer = Writer::open(&path).unwrap();
    // Another reference to the same open lock file, like one a process being started shares.
    let shared = writer.lock.try_clone().unwrap();
    writer.finish().unwrap();
    Writer::open(&path).unwrap();
    drop(shared);
}

#[cfg(unix)]
#[test]
fn a_directory_that_cannot_be_synced_keeps_the_finished_cache() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.json");
    let mut writer = Writer::open(&path).unwrap();
    writer
        .update(&root.path().join("a.vst3"), Some(entry("a")))
        .unwrap();
    // Files in it open, but it does not itself, except for root.
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o300)).unwrap();
    let finished = writer.finish();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    finished.unwrap();
    assert_eq!(load(&path).bundles.len(), 1);
}

#[test]
fn a_cache_longer_than_any_read_is_rebuilt() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.json");
    // Sparse, so it takes no space.
    File::create(&path)
        .unwrap()
        .set_len(MAX_CACHE_BYTES as u64 + 1)
        .unwrap();
    assert!(load(&path).bundles.is_empty());
    let mut writer = Writer::open(&path).unwrap();
    writer
        .update(&root.path().join("a.vst3"), Some(entry("a")))
        .unwrap();
    writer.finish().unwrap();
    assert_eq!(load(&path).bundles.len(), 1);
}

#[test]
fn a_cache_of_another_schema_or_architecture_is_read_as_empty() {
    let cache = Cache {
        schema: SCHEMA,
        architecture: std::env::consts::ARCH.to_owned(),
        bundles: BTreeMap::from([(PathBuf::from("a.vst3"), entry("a"))]),
    };
    let current = serde_json::to_value(&cache).unwrap();
    assert_eq!(decode(current.to_string().as_bytes()).bundles.len(), 1);
    let mut missing = current.clone();
    missing.as_object_mut().unwrap().remove("schema");
    let mut earlier = current.clone();
    earlier["schema"] = (SCHEMA - 1).into();
    let mut later = current.clone();
    later["schema"] = (SCHEMA + 1).into();
    let mut other = current;
    other["architecture"] = "other-architecture".into();
    for outdated in [missing, earlier, later, other] {
        assert!(
            decode(outdated.to_string().as_bytes()).bundles.is_empty(),
            "{outdated}"
        );
    }
}
