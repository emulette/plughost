//! The example's side of the sender: plugins' states kept as files of a saved chain, and a preview of the WAV files in
//! the example's folder.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use plughost::PluginState;
use plughost_remote_sender::{
    App, OpenedPreview, PreviewAudio, Problem, ProblemKind, RemoteSession,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::errors;
use crate::folder::{self, Folder, told};

/// The room after a file for the plugins' tail, in seconds.
const TAIL_SECONDS: usize = 2;
/// The sample rates the preview plays files at, which also keeps a file's tail to a sane length.
const PREVIEW_RATES: std::ops::RangeInclusive<u32> = 8_000..=384_000;

/// Where a slot's state is kept: the slot `slot` of the chain saved as `chain`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StateReference {
    chain: String,
    slot: usize,
}

/// What a session's preview opens with: the name of the file it plays first.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewRequest {
    file: String,
}

/// The files a session's preview may play, as they were when it opened.
struct Previewed {
    files: Vec<PathBuf>,
}

pub(crate) struct FolderApp {
    pub folder: Folder,
}

fn invalid(message: &str) -> Problem {
    Problem::new(ProblemKind::Invalid, message.to_owned())
}

impl FolderApp {
    /// The file a state reference names.
    fn state_path(&self, reference: &Value) -> Result<PathBuf, Problem> {
        let reference = StateReference::deserialize(reference).map_err(|error| {
            invalid(&told(
                "a state is named as {\"chain\": <name>, \"slot\": <number>}",
                &error,
            ))
        })?;
        if !folder::is_name(&reference.chain) {
            return Err(invalid(errors::NOT_A_NAME));
        }
        Ok(state_file(
            &self.folder.chain(&reference.chain),
            reference.slot,
        ))
    }
}

/// The file the state of slot `slot` of the chain saved in `chain` is kept in.
pub(crate) fn state_file(chain: &Path, slot: usize) -> PathBuf {
    chain.join(format!("{slot}.state"))
}

/// The WAV file at `path` as the preview plays it, at its own rate, with room for the tail after it.
pub(crate) fn preview_audio(path: &Path, id: String) -> Result<PreviewAudio, String> {
    let mut reader =
        hound::WavReader::open(path).map_err(|error| told(errors::NOT_READ, &error))?;
    let spec = reader.spec();
    let channels = usize::from(spec.channels);
    if !(1..=2).contains(&channels) {
        return Err("the preview plays files of one or two channels".to_owned());
    }
    if !PREVIEW_RATES.contains(&spec.sample_rate) {
        return Err("the preview plays files at 8 to 384 kHz".to_owned());
    }
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / f32::powi(2.0, i32::from(spec.bits_per_sample) - 1);
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|sample| sample as f32 * scale))
                .collect::<Result<_, _>>()
        }
    }
    .map_err(|error| told(errors::NOT_READ, &error))?;
    let end = samples.len() / channels;
    let tail = spec.sample_rate as usize * TAIL_SECONDS;
    let planar = (0..channels)
        .map(|channel| {
            let mut planar: Vec<f32> = samples
                .iter()
                .skip(channel)
                .step_by(channels)
                .copied()
                .collect();
            planar.resize(end + tail, 0.0);
            planar
        })
        .collect();
    PreviewAudio::new(id, spec.sample_rate, planar, end)
        .map_err(|error| told(errors::NOT_READ, &error))
}

/// The WAV files in `files_folder`, starting at `first`, and `first` as the preview plays it.
fn open_files(files_folder: &Path, first: String) -> Result<(PreviewAudio, Vec<PathBuf>), Problem> {
    let mut names = folder::wav_names(files_folder)
        .map_err(|error| Problem::new(ProblemKind::Internal, told(errors::NOT_LISTED, &error)))?;
    let index = names
        .iter()
        .position(|name| *name == first)
        .ok_or_else(|| Problem::new(ProblemKind::Missing, errors::NO_FILE.to_owned()))?;
    // A preview starts at its first file, so the session's files start at the one asked for.
    names.rotate_left(index);
    let audio = preview_audio(&files_folder.join(&first), first)
        .map_err(|message| Problem::new(ProblemKind::Unprocessable, message))?;
    Ok((
        audio,
        names.iter().map(|name| files_folder.join(name)).collect(),
    ))
}

/// Reads the preview's file on a blocking thread.
async fn read_preview(path: PathBuf, id: String) -> Result<PreviewAudio, String> {
    tokio::task::spawn_blocking(move || preview_audio(&path, id))
        .await
        .map_err(|error| told(errors::NOT_READ, &error))?
}

#[async_trait::async_trait]
impl App for FolderApp {
    async fn load_state(&self, reference: &Value) -> Result<PluginState, Problem> {
        let path = self.state_path(reference)?;
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|_| Problem::new(ProblemKind::Missing, errors::NO_STATE.to_owned()))?;
        PluginState::from_bytes(&bytes).map_err(|error| {
            Problem::new(ProblemKind::Unprocessable, told(errors::BAD_STATE, &error))
        })
    }

    async fn store_state(&self, reference: &Value, state: &[u8]) -> Result<(), Problem> {
        let path = self.state_path(reference)?;
        let not_written = |error: std::io::Error| {
            Problem::new(ProblemKind::Internal, told(errors::NOT_WRITTEN, &error))
        };
        if let Some(chain) = path.parent() {
            tokio::fs::create_dir_all(chain)
                .await
                .map_err(not_written)?;
        }
        tokio::fs::write(&path, state).await.map_err(not_written)
    }

    async fn open_preview(&self, request: &Map<String, Value>) -> Result<OpenedPreview, Problem> {
        let request =
            PreviewRequest::deserialize(Value::Object(request.clone())).map_err(|error| {
                invalid(&told(
                    "a preview names its first file as {\"file\": <name>}",
                    &error,
                ))
            })?;
        let files_folder = self.folder.files();
        let (audio, files) =
            tokio::task::spawn_blocking(move || open_files(&files_folder, request.file))
                .await
                .map_err(|error| {
                    Problem::new(ProblemKind::Internal, told(errors::NOT_READ, &error))
                })??;
        Ok(OpenedPreview::new(
            audio,
            files.len(),
            Box::new(Previewed { files }),
        ))
    }

    async fn choose_file(&self, session: Arc<RemoteSession>, index: usize) -> Result<(), String> {
        let previewed = session
            .app_state::<Previewed>()
            .ok_or_else(|| errors::NO_FILE.to_owned())?;
        let path = previewed
            .files
            .get(index)
            .cloned()
            .ok_or_else(|| errors::NO_FILE.to_owned())?;
        let files = previewed.files.len();
        let id = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let audio = read_preview(path, id).await?;
        session
            .listen(audio, index, files)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}
