//! What is measured of a chain that plays from the host's side, alike for any plugin: how long the
//! helper spent processing each quantum, and how long it took to complete it from its submission,
//! waking included, the helper's CPU time, and on macOS with `--frames`, how often the editor's
//! window changed.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use plughost::{Chain, RealtimeStatus};
use serde::Serialize;

use super::histogram::{Counts, Histogram};

/// The counts at one moment, from the start of playing on.
#[derive(Clone)]
struct Sample {
    at: Instant,
    completions: u64,
    completion_time: Duration,
    processing_time: Duration,
    /// The processing times of the quanta the device played.
    processed: Counts,
    /// The CPU time of every helper the run has had.
    cpu: Duration,
    /// The changes of the editor's window counted.
    #[cfg(target_os = "macos")]
    frames: u64,
}

/// The measurements of a run, which go on across recoveries.
pub(crate) struct Measure {
    quantum: Duration,
    /// The processing times of the quanta the device played, which the audio callback counts.
    processed: Arc<Histogram>,
    first: Sample,
    last: Sample,
    /// The CPU time of every helper the run has had.
    cpu: HelperCpu,
    /// What the endpoints before the one that plays counted.
    before: Option<RealtimeStatus>,
    #[cfg(target_os = "macos")]
    frames: Option<frames::Frames>,
}

impl Measure {
    /// Starts measuring the chain, which starts playing now, with quanta of `quantum` whose
    /// processing times the audio callback counts in `processed`. With `frames`, it counts the
    /// changes of the window of the editor open in slot 0, or notes why it cannot.
    pub(super) fn start(
        chain: &mut Chain,
        quantum: Duration,
        processed: Arc<Histogram>,
        frames: bool,
        notes: &mut Vec<String>,
    ) -> Measure {
        // The capture starts first, so the time it takes to start counts no frames it missed.
        #[cfg(target_os = "macos")]
        let frames = frames
            .then(|| frames::Frames::start(chain))
            .and_then(|started| started.map_err(|error| notes.push(error)).ok());
        #[cfg(not(target_os = "macos"))]
        let _ = (frames, notes);
        let mut cpu = HelperCpu::default();
        let helper_cpu = cpu.read(chain);
        // The CPU time the helper took to start and load the plugin is left out.
        let first = Sample {
            at: Instant::now(),
            completions: 0,
            completion_time: Duration::ZERO,
            processing_time: Duration::ZERO,
            processed: Counts::zero(),
            cpu: helper_cpu,
            #[cfg(target_os = "macos")]
            frames: 0,
        };
        Measure {
            quantum,
            processed,
            last: first.clone(),
            first,
            cpu,
            before: None,
            #[cfg(target_os = "macos")]
            frames,
        }
    }

    fn sample(&mut self, chain: &Chain, status: &RealtimeStatus) -> Sample {
        Sample {
            at: Instant::now(),
            completions: status.completions,
            completion_time: status.completion_time,
            processing_time: status.processing_time,
            processed: self.processed.counts(),
            cpu: self.cpu.read(chain),
            #[cfg(target_os = "macos")]
            frames: self.frames.as_ref().map_or(0, frames::Frames::count),
        }
    }

    /// Takes the last measurements of the chain's helper before a recovery replaces it: its CPU
    /// time adds to the next helper's, and the editor the recovery closes ends the counting of
    /// its frames.
    pub(super) fn replacing(&mut self, chain: &Chain, notes: &mut Vec<String>) {
        self.cpu.replacing(chain);
        #[cfg(target_os = "macos")]
        if self.frames.take().is_some() {
            notes.push(
                "the editor's frames are no longer counted: a new helper took over".to_owned(),
            );
        }
        #[cfg(not(target_os = "macos"))]
        let _ = notes;
    }

    /// Goes on with another endpoint, whose quanta take `quantum`, after one whose last status was
    /// `status`, or `None` when none ran since the last.
    pub(super) fn moved(&mut self, status: Option<&RealtimeStatus>, quantum: Duration) {
        if let Some(status) = status {
            self.before = Some(self.total(status));
        }
        self.quantum = quantum;
    }

    /// `status` with what the endpoints before counted.
    fn total(&self, status: &RealtimeStatus) -> RealtimeStatus {
        let mut total = *status;
        if let Some(before) = &self.before {
            total.completions += before.completions;
            total.completion_time += before.completion_time;
            total.longest_completion = total.longest_completion.max(before.longest_completion);
            total.processing_time += before.processing_time;
            total.longest_processing = total.longest_processing.max(before.longest_processing);
            total.late += before.late;
            total.missed += before.missed;
            total.overflows += before.overflows;
            total.dropped_events += before.dropped_events;
            total.late_events += before.late_events;
        }
        total
    }

    /// What the run measured since the last report.
    pub(crate) fn report(&mut self, chain: &Chain, status: &RealtimeStatus) -> Measurements {
        let status = &self.total(status);
        let now = self.sample(chain, status);
        let measurements = self.between(&self.last, &now, status);
        self.last = now;
        measurements
    }

    /// What the run measured from the start of playing.
    pub(crate) fn summary(&mut self, chain: &Chain, status: &RealtimeStatus) -> Measurements {
        let status = &self.total(status);
        let now = self.sample(chain, status);
        self.between(&self.first, &now, status)
    }

    /// The measurements between `from` and `to`: the mean processing and completion times
    /// between them, the processing times' percentiles between them, the longest times and the
    /// counts so far, the helper's share of a core between them, and how often the editor's
    /// window changed.
    fn between(&self, from: &Sample, to: &Sample, status: &RealtimeStatus) -> Measurements {
        let quantum = self.quantum;
        let seconds = (to.at - from.at).as_secs_f64();
        let quanta = to.completions - from.completions;
        let mean = |sum: Duration| (quanta > 0).then(|| sum.as_secs_f64() / quanta as f64);
        // A bucket's middle may lie beyond the longest time in it.
        let percentile = |quantile| {
            let time = to.processed.quantile_since(&from.processed, quantile);
            Time::of(
                time.map(|time| time.min(status.longest_processing)),
                quantum,
            )
        };
        let p99 = percentile(0.99);
        let p99_9 = percentile(0.999);
        Measurements {
            seconds,
            quanta,
            processing: Processing {
                times: Times::new(
                    mean(to.processing_time - from.processing_time),
                    status.longest_processing,
                    quantum,
                ),
                p99_ms: p99.map(|time| time.ms),
                p99_percent: p99.map(|time| time.percent),
                p99_9_ms: p99_9.map(|time| time.ms),
                p99_9_percent: p99_9.map(|time| time.percent),
            },
            completion: Times::new(
                mean(to.completion_time - from.completion_time),
                status.longest_completion,
                quantum,
            ),
            late: status.late,
            missed: status.missed,
            overflows: status.overflows,
            dropped_events: status.dropped_events,
            late_events: status.late_events,
            helper_cpu_percent: 100.0 * (to.cpu - from.cpu).as_secs_f64() / seconds,
            editor_frames: self.frame_rate(from, to, seconds),
        }
    }

    /// How often the editor's window changed between `from` and `to`, when counted.
    #[cfg(target_os = "macos")]
    fn frame_rate(&self, from: &Sample, to: &Sample, seconds: f64) -> Option<EditorFrames> {
        let counting = self.frames.as_ref()?;
        Some(match counting.stopped() {
            Some(reason) => EditorFrames {
                per_second: None,
                stopped: Some(reason),
            },
            None => EditorFrames {
                per_second: Some((to.frames - from.frames) as f64 / seconds),
                stopped: None,
            },
        })
    }

    #[cfg(not(target_os = "macos"))]
    fn frame_rate(&self, _from: &Sample, _to: &Sample, _seconds: f64) -> Option<EditorFrames> {
        None
    }
}

/// The CPU time of the helpers a run has had, each counted once.
#[derive(Default)]
struct HelperCpu {
    /// The CPU time of the helpers that recoveries replaced.
    replaced: Duration,
    /// The process ID of the helper last replaced, whose CPU time is in `replaced`. A recovery
    /// that fails leaves the chain with it.
    replaced_helper: Option<u32>,
    /// The current helper's CPU time when last read.
    current: Duration,
}

impl HelperCpu {
    /// The CPU time of the helpers so far, reading the chain's helper's.
    fn read(&mut self, chain: &Chain) -> Duration {
        let monitor = chain.helper_monitor();
        self.read_helper(monitor.process_id(), monitor.cpu_time())
    }

    /// The CPU time of the helpers so far, with `cpu` read from the helper of process ID
    /// `helper`, if the OS could tell.
    fn read_helper(&mut self, helper: u32, cpu: Option<Duration>) -> Duration {
        if self.replaced_helper != Some(helper)
            && let Some(cpu) = cpu
        {
            self.current = cpu;
        }
        self.replaced + self.current
    }

    /// Adds the CPU time of the chain's helper, which a recovery is to replace, to the replaced
    /// helpers'.
    fn replacing(&mut self, chain: &Chain) {
        let monitor = chain.helper_monitor();
        self.replacing_helper(monitor.process_id(), monitor.cpu_time());
    }

    fn replacing_helper(&mut self, helper: u32, cpu: Option<Duration>) {
        self.read_helper(helper, cpu);
        self.replaced += self.current;
        self.replaced_helper = Some(helper);
        self.current = Duration::ZERO;
    }
}

/// What a run measured over a span of its playing, as its reports for people and its JSON
/// output say it. The quanta, their mean times, the processing times' percentiles and the
/// helpers' CPU time cover the span; the longest times and the counts cover the run so far.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Measurements {
    /// How long the span lasted.
    pub seconds: f64,
    /// The quanta the helper completed in the span.
    pub quanta: u64,
    /// How long the helper spent processing a quantum: the plugin's own time.
    pub processing: Processing,
    /// How long the helper took to complete a quantum from its submission: its processing and
    /// the time the helper took to wake.
    pub completion: Times,
    /// Quanta the helper completed later than one quantum after their submission.
    pub late: u64,
    /// Callbacks of the device whose output the helper had not completed in time.
    pub missed: u64,
    /// Callbacks that found the helper a whole ring behind.
    pub overflows: u64,
    /// Events dropped for want of room: the plugin's output, or the events on their way to it
    /// or to the application, as `RealtimeStatus::dropped_events` counts them.
    pub dropped_events: u64,
    /// Output events of missed callbacks that a later callback delivered, a quantum or more late.
    pub late_events: u64,
    /// The helpers' CPU time as a share of one core.
    pub helper_cpu_percent: f64,
    /// How often the editor's window changed, when `--frames` counted it on macOS.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub editor_frames: Option<EditorFrames>,
}

/// Times of the quanta, in milliseconds and in percent of a quantum's duration: the mean, when
/// the helper completed a quantum, and the longest.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Times {
    /// The mean time in milliseconds; absent when no quantum completed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub mean_ms: Option<f64>,
    /// The mean time in percent of the quantum's duration; absent when no quantum completed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub mean_percent: Option<f64>,
    /// The longest time in milliseconds.
    pub longest_ms: f64,
    /// The longest time in percent of the quantum's duration.
    pub longest_percent: f64,
}

impl Times {
    /// The times of a `mean` in seconds, if any, and of the `longest`, in quanta of `quantum`.
    fn new(mean: Option<f64>, longest: Duration, quantum: Duration) -> Times {
        let mean = mean.map(|mean| Time::new(mean, quantum));
        let longest = Time::new(longest.as_secs_f64(), quantum);
        Times {
            mean_ms: mean.map(|time| time.ms),
            mean_percent: mean.map(|time| time.percent),
            longest_ms: longest.ms,
            longest_percent: longest.percent,
        }
    }
}

/// The processing times, with the 99th and 99.9th percentiles of the quanta the device played,
/// when it played one.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Processing {
    #[serde(flatten)]
    pub times: Times,
    /// The 99th percentile in milliseconds; absent when the device played no output.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub p99_ms: Option<f64>,
    /// The 99th percentile in percent of the quantum's duration; absent when the device played
    /// no output.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub p99_percent: Option<f64>,
    /// The 99.9th percentile in milliseconds; absent when the device played no output.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub p99_9_ms: Option<f64>,
    /// The 99.9th percentile in percent of the quantum's duration; absent when the device played
    /// no output.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub p99_9_percent: Option<f64>,
}

/// A time in milliseconds and in percent of a quantum's duration.
#[derive(Clone, Copy)]
struct Time {
    ms: f64,
    percent: f64,
}

impl Time {
    fn new(seconds: f64, quantum: Duration) -> Time {
        Time {
            ms: seconds * 1000.0,
            percent: 100.0 * seconds / quantum.as_secs_f64(),
        }
    }

    fn of(time: Option<Duration>, quantum: Duration) -> Option<Time> {
        time.map(|time| Time::new(time.as_secs_f64(), quantum))
    }
}

/// The changes of the editor's window a second, or why their counting stopped: one of the two.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct EditorFrames {
    /// The changes of the editor's window a second.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub per_second: Option<f64>,
    /// Why their counting stopped, as a text for people.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub stopped: Option<String>,
}

impl Measurements {
    /// The line for people that sums up the whole run.
    pub(crate) fn summary_line(&self) -> String {
        format!("over {:.1} s: {self}", self.seconds)
    }
}

/// Writes `name` and `times`, with the `percentiles` there are before the longest.
fn write_times(
    f: &mut fmt::Formatter<'_>,
    name: &str,
    times: &Times,
    percentiles: &[(&str, Option<f64>, Option<f64>)],
) -> fmt::Result {
    f.write_str(name)?;
    match (times.mean_ms, times.mean_percent) {
        (Some(mean), Some(percent)) => {
            write!(f, " mean {mean:.2} ms ({percent:.0}% of a quantum)")?;
        }
        _ => f.write_str(" no quanta completed")?,
    }
    for (name, ms, percent) in percentiles {
        if let (Some(ms), Some(percent)) = (ms, percent) {
            write!(f, ", {name} {ms:.2} ms ({percent:.0}%)")?;
        }
    }
    write!(
        f,
        ", longest {:.2} ms ({:.0}%)",
        times.longest_ms, times.longest_percent
    )
}

/// The line for people that reports the span.
impl fmt::Display for Measurements {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let processing = &self.processing;
        write_times(
            f,
            "processing",
            &processing.times,
            &[
                ("p99", processing.p99_ms, processing.p99_percent),
                ("p99.9", processing.p99_9_ms, processing.p99_9_percent),
            ],
        )?;
        f.write_str("; ")?;
        write_times(f, "completion", &self.completion, &[])?;
        write!(
            f,
            "; late {}, missed {}, overflows {}; events dropped {}, late {}; helper CPU {:.1}%",
            self.late,
            self.missed,
            self.overflows,
            self.dropped_events,
            self.late_events,
            self.helper_cpu_percent,
        )?;
        match &self.editor_frames {
            Some(EditorFrames {
                stopped: Some(reason),
                ..
            }) => write!(f, "; editor frames stopped: {reason}"),
            Some(EditorFrames {
                per_second: Some(rate),
                ..
            }) => write!(f, "; editor {rate:.1} frames/s"),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_helper_counts_once_when_its_recovery_fails() {
        let mut cpu = HelperCpu::default();
        let second = Duration::from_secs(1);
        assert_eq!(cpu.read_helper(7, Some(second)), second);
        cpu.replacing_helper(7, Some(2 * second));
        // The recovery failed: the chain still has helper 7, which goes on running.
        assert_eq!(cpu.read_helper(7, Some(3 * second)), 2 * second);
        assert_eq!(cpu.read_helper(7, None), 2 * second);
    }

    #[test]
    fn helpers_that_recoveries_replaced_add_up() {
        let mut cpu = HelperCpu::default();
        let second = Duration::from_secs(1);
        cpu.replacing_helper(7, Some(2 * second));
        assert_eq!(cpu.read_helper(8, Some(second)), 3 * second);
        // A helper whose exit is observed has no CPU time: its last reading counts.
        cpu.replacing_helper(8, None);
        assert_eq!(cpu.read_helper(9, Some(second)), 4 * second);
    }

    fn measurements() -> Measurements {
        Measurements {
            seconds: 4.98,
            quanta: 931,
            processing: Processing {
                times: Times {
                    mean_ms: Some(0.5),
                    mean_percent: Some(9.4),
                    longest_ms: 2.25,
                    longest_percent: 42.3,
                },
                p99_ms: Some(0.61),
                p99_percent: Some(11.4),
                p99_9_ms: Some(0.7),
                p99_9_percent: Some(13.1),
            },
            completion: Times {
                mean_ms: Some(0.8),
                mean_percent: Some(15.0),
                longest_ms: 3.1,
                longest_percent: 58.1,
            },
            late: 2,
            missed: 1,
            overflows: 0,
            dropped_events: 5,
            late_events: 3,
            helper_cpu_percent: 3.04,
            editor_frames: Some(EditorFrames {
                per_second: Some(59.94),
                stopped: None,
            }),
        }
    }

    #[test]
    fn the_lines_for_people_round_the_measurements_and_say_when_no_quanta_completed() {
        let measured = measurements();
        assert_eq!(
            measured.summary_line(),
            "over 5.0 s: processing mean 0.50 ms (9% of a quantum), p99 0.61 ms (11%), \
             p99.9 0.70 ms (13%), longest 2.25 ms (42%); completion mean 0.80 ms (15% of a \
             quantum), longest 3.10 ms (58%); late 2, missed 1, overflows 0; events dropped 5, late 3; \
             helper CPU 3.0%; \
             editor 59.9 frames/s"
        );
        let none = Times {
            mean_ms: None,
            mean_percent: None,
            ..measured.completion.clone()
        };
        let idle = Measurements {
            quanta: 0,
            processing: Processing {
                times: Times {
                    longest_ms: 2.25,
                    longest_percent: 42.3,
                    ..none.clone()
                },
                p99_ms: None,
                p99_percent: None,
                p99_9_ms: None,
                p99_9_percent: None,
            },
            completion: none,
            editor_frames: Some(EditorFrames {
                per_second: None,
                stopped: Some("the window closed".to_owned()),
            }),
            ..measured
        };
        assert_eq!(
            idle.to_string(),
            "processing no quanta completed, longest 2.25 ms (42%); completion no quanta \
             completed, longest 3.10 ms (58%); late 2, missed 1, overflows 0; events dropped 5, late 3; \
             helper CPU 3.0%; \
             editor frames stopped: the window closed"
        );
    }
}

#[cfg(target_os = "macos")]
mod frames {
    //! Counting the changes of the editor's window with ScreenCaptureKit, which hands over only
    //! frames whose content changed, so each frame it hands over is one change.

    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use plughost::Chain;
    use plughost_capture::{Capture, CaptureError, CaptureOptions};

    use crate::describe;
    use crate::errors::NO_EDITOR_WINDOW;
    use crate::screenshot::LISTED;

    /// More frames a second than any display shows, so the display's own rate limits them.
    const MAX_FPS: f64 = 1000.0;

    pub(super) struct Frames {
        count: Arc<AtomicU64>,
        stopped: Arc<Mutex<Option<String>>>,
        _capture: Capture,
    }

    impl Frames {
        pub(super) fn start(chain: &mut Chain) -> Result<Frames, String> {
            let count = Arc::new(AtomicU64::new(0));
            let stopped = Arc::new(Mutex::new(None));
            let capture = capture(chain, &count, &stopped)?;
            Ok(Frames {
                count,
                stopped,
                _capture: capture,
            })
        }

        pub(super) fn count(&self) -> u64 {
            self.count.load(Ordering::Relaxed)
        }

        /// Why the capture stopped, when it did.
        pub(super) fn stopped(&self) -> Option<String> {
            self.stopped
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    fn capture(
        chain: &mut Chain,
        count: &Arc<AtomicU64>,
        stopped: &Arc<Mutex<Option<String>>>,
    ) -> Result<Capture, String> {
        let failed = |detail: String| format!("the editor's frames are not counted: {detail}");
        let window = chain
            .editor_window(0)
            .map_err(|error| failed(describe(&error)))?
            .and_then(|window| u32::try_from(window).ok())
            .ok_or_else(|| failed(NO_EDITOR_WINDOW.to_owned()))?;
        let mut options = CaptureOptions::default();
        options.max_fps = MAX_FPS;
        let listed = Instant::now() + LISTED;
        loop {
            let (count, stopped) = (Arc::clone(count), Arc::clone(stopped));
            match Capture::start_window(
                window,
                &options,
                move |_| {
                    count.fetch_add(1, Ordering::Relaxed);
                },
                move |reason| {
                    *stopped.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(reason.to_string());
                },
            ) {
                Ok(capture) => return Ok(capture),
                Err(CaptureError::NoWindow) if Instant::now() < listed => {
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "the window server lists a new window when it does; nothing signals it"
                    )]
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => return Err(failed(describe(&error))),
            }
        }
    }
}
