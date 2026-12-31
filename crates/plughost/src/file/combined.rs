//! An audio file, a Standard MIDI File and automation rendered through a chain together:
//! [`render`] feeds the audio as it reads it, and each piece takes the song's messages, transport
//! and the automation points that fall within it.

use std::cell::RefCell;
use std::path::Path;

use super::errors::{EventsOverOutput, MidiProblem};
use super::midi::{EventFile, Message, Recorder, Song, one_file};
use super::resample::Resample;
use super::{
    BLOCK, FileError, FileInputs, FileOptions, MidiPorts, Sink, WavFormat, WavRendered, adapt,
    complete, fits_channels, output_layout, wav, whole_rate,
};
use crate::write::Beside;
use crate::{
    AutomationEvent, Delivery, Error, Event, Events, InputError, Process, RenderInput,
    RenderSchedule, RenderSession, TransportChange,
};

/// The most microseconds per quarter note a Standard MIDI File's tempo, 24 bits, counts.
const MAX_TEMPO: f64 = 16_777_215.0;

fn write_error(error: std::io::Error) -> FileError {
    FileError::Write(Box::new(error))
}

/// `tempo` quarter notes a minute as whole microseconds per quarter note, as a Standard MIDI File
/// holds it.
pub(super) fn quarter_length(tempo: f64) -> Result<u32, FileError> {
    let micros = (60e6 / tempo).round();
    if tempo.is_finite() && tempo > 0.0 && (1.0..=MAX_TEMPO).contains(&micros) {
        Ok(micros as u32)
    } else {
        Err(FileError::Tempo(tempo))
    }
}

/// [`render_files`](super::render_files) for any processor with plughost's error, writing the
/// output events `events` names too. With `event_inputs`, the event input ports the processor
/// has, a message or input event on another port fails before anything renders.
pub(super) fn render<P: Process<f32, Error = Error>>(
    processor: &mut P,
    inputs: &FileInputs<'_>,
    output: &Path,
    events: Option<&EventFile<'_>>,
    options: &FileOptions,
    event_inputs: Option<usize>,
) -> Result<WavRendered, FileError> {
    processor.begin_render().map_err(FileError::Render)?;
    processor
        .set_mpe(options.render.mpe)
        .map_err(FileError::Render)?;
    let outputs = processor.output_channels();
    if outputs == 0 {
        return Err(FileError::NoOutput);
    }
    output_layout(options.layout, outputs)?;
    let recorder = RefCell::new(events.map(Recorder::new).transpose()?);
    let record = |start: u64, delivery: &Delivery<'_, f32>| {
        if let Some(recorder) = recorder.borrow_mut().as_mut() {
            recorder.record(start, delivery);
        }
    };
    let chain_rate = whole_rate(processor.sample_rate())?;
    let tempo = quarter_length(options.tempo)?;
    let inputs_channels = processor.input_channels();
    let reader = inputs
        .audio
        .map(|path| {
            let reader = wav::Reader::open(path)?;
            fits_channels(options.channels, reader.channels(), inputs_channels)?;
            Ok::<_, FileError>(reader)
        })
        .transpose()?;
    // Made now, so a file at a rate of zero fails before its frames are counted at the chain's.
    let mut to_chain = reader
        .as_ref()
        .map(|reader| Resample::new(reader.sample_rate(), chain_rate, inputs_channels))
        .transpose()?;
    let song = match inputs.midi {
        Some(path) => {
            let bytes = crate::read::within(path, super::MAX_MIDI_FILE_BYTES)
                .map_err(|error| FileError::Midi(Box::new(error)))?;
            Song::read(&bytes, chain_rate, tempo)?
        }
        None => Song::fixed(chain_rate, tempo)?,
    };
    let audio_frames = reader.as_ref().map_or(0, |reader| {
        // The frames the resampler gives at the chain's rate.
        (u128::from(reader.frames()) * u128::from(chain_rate))
            .div_ceil(u128::from(reader.sample_rate()))
    });
    let sample_rate = options
        .sample_rate
        .or(reader.as_ref().map(wav::Reader::sample_rate))
        .unwrap_or(chain_rate);
    let format = options
        .format
        .or(reader.as_ref().map(wav::Reader::format))
        .unwrap_or(WavFormat::Int24);
    let played = inputs.events;
    if !played
        .windows(2)
        .all(|pair| pair[0].offset <= pair[1].offset)
    {
        return Err(FileError::Render(Error::Input {
            slot: None,
            error: InputError::Events,
        }));
    }
    if let Some(ports) = event_inputs {
        let song_ports: Box<dyn Iterator<Item = usize>> = match options.midi_ports {
            MidiPorts::First => Box::new(song.events.first().map(|_| 0).into_iter()),
            MidiPorts::Tracks => Box::new(song.tracks.iter().copied()),
        };
        let past = played
            .iter()
            .map(|event| event.port)
            .chain(song_ports)
            .filter(|&port| port >= ports)
            .min();
        if let Some(port) = past {
            return Err(FileError::Render(Error::Input {
                slot: None,
                error: InputError::EventPort { port },
            }));
        }
    }
    // The song and the input events after the audio play over silence.
    let silent_end = played
        .last()
        // Saturating, so that an event at the last sample is a render too long to write.
        .map_or(0, |event| (event.offset as u64).saturating_add(1))
        .max(song.frames);
    let at_output = u128::from(silent_end) * u128::from(sample_rate) / u128::from(chain_rate);
    if !u64::try_from(at_output).is_ok_and(|frames| format.holds(outputs, frames)) {
        return Err(MidiProblem::WavLength.into());
    }
    let length = audio_frames.max(u128::from(silent_end));
    // The song's transport counts its quarter notes and bars to the song's end; the input may
    // go on past it.
    if let Some((sample, transport)) = song.transport.last() {
        usize::try_from(length - u128::from(*sample))
            .map_err(|_| InputError::Transport)
            .and_then(|frames| transport.advanced(frames, f64::from(chain_rate)))
            .map_err(|error| FileError::Render(Error::Input { slot: None, error }))?;
    }
    let automation = inputs.automation;
    let ordered = automation
        .windows(2)
        .all(|pair| pair[0].change.offset <= pair[1].change.offset);
    if !ordered
        || automation
            .last()
            .is_some_and(|point| point.change.offset as u128 >= length)
    {
        return Err(FileError::Render(Error::Input {
            slot: None,
            error: InputError::Automation,
        }));
    }
    processor
        .validate_automation(automation)
        .map_err(FileError::Render)?;

    let beside = |path| Beside::new(path).map_err(write_error);
    let temporary = beside(output)?;
    let sink = RefCell::new(Sink {
        resample: Resample::new(chain_rate, sample_rate, outputs)?,
        writer: wav::Writer::new(
            temporary.file(),
            outputs,
            options.layout,
            sample_rate,
            format,
        )?,
        failure: None,
    });
    // Made now, so an events path that cannot be written fails before the chain renders.
    let events_temporary = events.map(|file| beside(file.path)).transpose()?;
    // Both directories exist now that each has a temporary file.
    if (events_temporary.as_ref()).is_some_and(|events| one_file(events.path(), temporary.path())) {
        return Err(FileError::Write(Box::new(EventsOverOutput)));
    }

    let mut session = RenderSession::new(processor).map_err(FileError::Render)?;
    let mut input_events = Events::new();
    let mut changes = Vec::new();
    let mut points = Vec::new();
    let (mut next_event, mut next_played, mut next_change, mut next_point) = (0, 0, 0, 0);
    // The latency a push reports, and the output events it put at the output's start.
    let (mut latency, mut early) = (0u64, 0usize);
    // Pushes `frames` of `audio` from sample `start` with what of the song, the input events and
    // the automation falls within them; a transport change at their end goes with the next piece.
    let mut feed = |audio: &[&[f32]], frames: usize, start: u64| -> Result<(), FileError> {
        let end = start + frames as u64;
        input_events.clear();
        loop {
            let song_sample = song
                .events
                .get(next_event)
                .map(|(sample, _)| *sample)
                .filter(|sample| *sample < end);
            let played_sample = played
                .get(next_played)
                .map(|event| event.offset as u64)
                .filter(|sample| *sample < end);
            // At one sample the song's messages come first.
            let event = match (song_sample, played_sample) {
                (Some(sample), played) if played.is_none_or(|played| sample <= played) => {
                    // Within the piece, so a usize.
                    let offset = (sample - start) as usize;
                    let event = match &song.events[next_event].1 {
                        Message::Midi(bytes) => Event::midi(offset, *bytes),
                        Message::SysEx(bytes) => Event::sysex(offset, bytes),
                    };
                    let event = match options.midi_ports {
                        MidiPorts::First => event,
                        MidiPorts::Tracks => event.on_port(song.tracks[next_event]),
                    };
                    next_event += 1;
                    event
                }
                (_, Some(sample)) => {
                    let event = played[next_played].at((sample - start) as usize);
                    next_played += 1;
                    event
                }
                // The guard holds for a song message with no input event to play first.
                (_, None) => break,
            };
            input_events
                .push(event)
                .map_err(|error| FileError::Render(Error::Input { slot: None, error }))?;
        }
        changes.clear();
        while let Some((sample, transport)) = song.transport.get(next_change)
            && (*sample < end || frames == 0 && *sample == end)
        {
            changes.push(TransportChange::new(
                (sample - start) as usize,
                Some(*transport),
            ));
            next_change += 1;
        }
        points.clear();
        while let Some(point) = automation.get(next_point)
            && (point.change.offset as u64) < end
        {
            let mut change = point.change;
            change.offset -= start as usize;
            points.push(AutomationEvent::new(point.slot, change));
            next_point += 1;
        }
        let schedule = RenderSchedule::default()
            .with_transport(&changes)
            .with_automation(&points);
        // A delivery's events count from the output frame of the piece's start, or from the
        // output's start while the latency is trimmed; no piece reaches past it before the first
        // has reported the latency.
        let at = start.saturating_sub(latency);
        let progress = session
            .push(
                RenderInput::new(audio, frames, &input_events).with_schedule(schedule),
                |delivery| {
                    sink.borrow_mut().accept(delivery.audio);
                    record(at, &delivery);
                },
                || sink.borrow().failure.is_some(),
            )
            .map_err(FileError::Render)?;
        latency = u64::from(progress.latency);
        early += progress.early_events;
        sink.borrow_mut().check()
    };
    let mut start = 0;
    if let (Some(mut reader), Some(to_chain)) = (reader, to_chain.as_mut()) {
        let mut block = vec![Vec::new(); reader.channels()];
        let mut adapted = vec![Vec::new(); inputs_channels];
        let mut piece = |audio: &[&[f32]]| {
            let frames = audio.first().map_or(0, |channel| channel.len());
            feed(audio, frames, start)?;
            start += frames as u64;
            Ok(())
        };
        while reader.read(BLOCK, &mut block)? > 0 {
            adapt(options.channels, &block, &mut adapted);
            let slices: Vec<&[f32]> = adapted.iter().map(Vec::as_slice).collect();
            to_chain.push(&slices, &mut piece)?;
        }
        to_chain.finish(&mut piece)?;
        // Windows replaces no file another handle has open, and `output` may be the audio input.
        drop(reader);
    }
    // After the audio, or without it, the song goes on over silence.
    let silence = vec![0.0; BLOCK];
    while start < silent_end {
        // At most BLOCK, so a usize.
        let frames = (silent_end - start).min(BLOCK as u64) as usize;
        let audio = vec![&silence[..frames]; inputs_channels];
        feed(&audio, frames, start)?;
        start += frames as u64;
    }
    // A change at the end of the input, which no piece took, is the tail's transport.
    if song
        .transport
        .last()
        .is_some_and(|(sample, _)| *sample == start)
    {
        let audio = vec![&silence[..0]; inputs_channels];
        feed(&audio, 0, start)?;
    }
    // The flush after the input counts its offsets from the output frame of the input's end.
    let end = start.saturating_sub(latency);
    let (frames, tail, progress) = complete(session, sink, &options.render, |delivery| {
        record(end, delivery);
    })?;
    early += progress.early_events;
    // Both files are complete before either replaces its path.
    let recorder = recorder.into_inner();
    let events_left_out = recorder.as_ref().map_or(0, Recorder::left_out);
    let written = match (recorder, events_temporary) {
        (Some(recorder), Some(events_temporary)) => {
            recorder.write(&song.map, events_temporary.file())?;
            Some(events_temporary)
        }
        _ => None,
    };
    temporary.finish().map_err(write_error)?;
    if let Some(events_temporary) = written {
        events_temporary.finish().map_err(write_error)?;
    }
    Ok(WavRendered {
        frames,
        tail,
        sample_rate,
        format,
        latency: progress.latency,
        chain_rate,
        status: progress.status,
        early_events: early,
        events_left_out,
    })
}

#[cfg(test)]
mod tests;
