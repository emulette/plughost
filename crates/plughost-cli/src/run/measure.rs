//! What `plughost run` measures from the host's side, alike for any plugin: how long the helper
//! took to complete each quantum, the helper's CPU time, and on macOS with `--frames`, how often
//! the editor's window changed.

use std::fmt;
use std::time::{Duration, Instant};

use plughost::{Chain, RealtimeStatus};
use serde::Serialize;

/// The counts at one moment, from the start of playing on.
#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    completions: u64,
    completion_time: Duration,
    /// The CPU time of every helper the run has had.
    cpu: Duration,
    /// The changes of the editor's window counted.
    #[cfg(target_os = "macos")]
    frames: u64,
}

/// The measurements of a run, which go on across recoveries.
pub struct Measure {
    quantum: Duration,
    first: Sample,
    last: Sample,
    /// The CPU time of the helpers that recoveries replaced.
    replaced_cpu: Duration,
    /// The current helper's CPU time when last read.
    helper_cpu: Duration,
    #[cfg(target_os = "macos")]
    frames: Option<frames::Frames>,
}

impl Measure {
    /// Starts measuring the chain, which starts playing now, with quanta of `quantum`. With
    /// `frames`, it counts the changes of the window of the editor open in slot 0, or notes why
    /// it cannot.
    pub fn start(
        chain: &mut Chain,
        quantum: Duration,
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
        let helper_cpu = chain.helper_monitor().cpu_time().unwrap_or_default();
        // The CPU time the helper took to start and load the plugin is left out.
        let first = Sample {
            at: Instant::now(),
            completions: 0,
            completion_time: Duration::ZERO,
            cpu: helper_cpu,
            #[cfg(target_os = "macos")]
            frames: 0,
        };
        Measure {
            quantum,
            first,
            last: first,
            replaced_cpu: Duration::ZERO,
            helper_cpu,
            #[cfg(target_os = "macos")]
            frames,
        }
    }

    fn sample(&mut self, chain: &Chain, status: &RealtimeStatus) -> Sample {
        if let Some(cpu) = chain.helper_monitor().cpu_time() {
            self.helper_cpu = cpu;
        }
        Sample {
            at: Instant::now(),
            completions: status.completions,
            completion_time: status.completion_time,
            cpu: self.replaced_cpu + self.helper_cpu,
            #[cfg(target_os = "macos")]
            frames: self.frames.as_ref().map_or(0, frames::Frames::count),
        }
    }

    /// Takes the last measurements of the chain's helper before a recovery replaces it: its CPU
    /// time adds to the next helper's, and the editor the recovery closes ends the counting of
    /// its frames.
    pub fn replacing(&mut self, chain: &Chain, notes: &mut Vec<String>) {
        if let Some(cpu) = chain.helper_monitor().cpu_time() {
            self.helper_cpu = cpu;
        }
        self.replaced_cpu += self.helper_cpu;
        self.helper_cpu = Duration::ZERO;
        #[cfg(target_os = "macos")]
        if self.frames.take().is_some() {
            notes.push(crate::errors::FRAMES_RECOVERY.to_owned());
        }
        #[cfg(not(target_os = "macos"))]
        let _ = notes;
    }

    /// What the run measured since the last report.
    pub fn report(&mut self, chain: &Chain, status: &RealtimeStatus) -> Measurements {
        let now = self.sample(chain, status);
        let measurements = self.between(&self.last, &now, status);
        self.last = now;
        measurements
    }

    /// What the run measured from the start of playing.
    pub fn summary(&mut self, chain: &Chain, status: &RealtimeStatus) -> Measurements {
        let now = self.sample(chain, status);
        self.between(&self.first, &now, status)
    }

    /// The measurements between `from` and `to`: the mean completion time between them, the
    /// longest and the counts so far, the helper's share of a core between them, and how often
    /// the editor's window changed.
    fn between(&self, from: &Sample, to: &Sample, status: &RealtimeStatus) -> Measurements {
        let quantum = self.quantum.as_secs_f64();
        let seconds = (to.at - from.at).as_secs_f64();
        let quanta = to.completions - from.completions;
        let mean = (quanta > 0)
            .then(|| (to.completion_time - from.completion_time).as_secs_f64() / quanta as f64);
        let longest = status.longest_completion.as_secs_f64();
        Measurements {
            seconds,
            quanta,
            mean_ms: mean.map(|mean| mean * 1000.0),
            mean_percent: mean.map(|mean| 100.0 * mean / quantum),
            longest_ms: longest * 1000.0,
            longest_percent: 100.0 * longest / quantum,
            late: status.late,
            missed: status.missed,
            overflows: status.overflows,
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

/// What a run measured over a span of its playing, as its reports for people and its JSON
/// output say it. The quanta, their mean completion time and the helpers' CPU time cover the span;
/// the longest completion and the late, missed and overflow counts cover the run so far.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Measurements {
    /// How long the span lasted.
    pub seconds: f64,
    /// The quanta the helper completed in the span.
    pub quanta: u64,
    /// The mean time the helper took to complete a quantum, when it completed one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mean_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mean_percent: Option<f64>,
    pub longest_ms: f64,
    pub longest_percent: f64,
    /// Quanta the helper completed later than one quantum after their submission.
    pub late: u64,
    /// Callbacks of the device whose output the helper had not completed in time.
    pub missed: u64,
    /// Callbacks that found the helper a whole ring behind.
    pub overflows: u64,
    /// The helpers' CPU time as a share of one core.
    pub helper_cpu_percent: f64,
    /// How often the editor's window changed, when counted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor_frames: Option<EditorFrames>,
}

/// The changes of the editor's window a second, or why their counting stopped: one of the two.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EditorFrames {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_second: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
}

impl Measurements {
    /// The line for people that sums up the whole run.
    pub fn summary_line(&self) -> String {
        format!("over {:.1} s: {self}", self.seconds)
    }
}

/// The line for people that reports the span.
impl fmt::Display for Measurements {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("processing ")?;
        match (self.mean_ms, self.mean_percent) {
            (Some(mean), Some(percent)) => {
                write!(f, "mean {mean:.2} ms ({percent:.0}% of a quantum)")?;
            }
            _ => f.write_str("no quanta completed")?,
        }
        write!(
            f,
            ", longest {:.2} ms ({:.0}%), late {}, missed {}, overflows {}; helper CPU {:.1}%",
            self.longest_ms,
            self.longest_percent,
            self.late,
            self.missed,
            self.overflows,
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

    fn measurements() -> Measurements {
        Measurements {
            seconds: 4.98,
            quanta: 931,
            mean_ms: Some(0.5),
            mean_percent: Some(9.4),
            longest_ms: 2.25,
            longest_percent: 42.3,
            late: 2,
            missed: 1,
            overflows: 0,
            helper_cpu_percent: 3.04,
            editor_frames: Some(EditorFrames {
                per_second: Some(59.94),
                stopped: None,
            }),
        }
    }

    #[test]
    fn the_lines_for_people_say_what_the_json_output_says() {
        let measured = measurements();
        assert_eq!(
            measured.summary_line(),
            "over 5.0 s: processing mean 0.50 ms (9% of a quantum), longest 2.25 ms (42%), \
             late 2, missed 1, overflows 0; helper CPU 3.0%; editor 59.9 frames/s"
        );
        assert_eq!(
            serde_json::to_value(&measured).unwrap(),
            serde_json::json!({
                "seconds": 4.98,
                "quanta": 931,
                "mean_ms": 0.5,
                "mean_percent": 9.4,
                "longest_ms": 2.25,
                "longest_percent": 42.3,
                "late": 2,
                "missed": 1,
                "overflows": 0,
                "helper_cpu_percent": 3.04,
                "editor_frames": {"per_second": 59.94},
            })
        );
        let idle = Measurements {
            quanta: 0,
            mean_ms: None,
            mean_percent: None,
            editor_frames: Some(EditorFrames {
                per_second: None,
                stopped: Some("the window closed".to_owned()),
            }),
            ..measured
        };
        assert_eq!(
            idle.to_string(),
            "processing no quanta completed, longest 2.25 ms (42%), late 2, missed 1, \
             overflows 0; helper CPU 3.0%; editor frames stopped: the window closed"
        );
        let idle = serde_json::to_value(Measurements {
            editor_frames: None,
            ..idle
        })
        .unwrap();
        assert_eq!(idle.get("mean_ms"), None);
        assert_eq!(idle.get("mean_percent"), None);
        assert_eq!(idle.get("editor_frames"), None);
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
    use crate::errors::{FRAMES_NOT_COUNTED, NO_EDITOR_WINDOW};

    /// More frames a second than any display shows, so the display's own rate limits them.
    const MAX_FPS: f64 = 1000.0;
    /// How long the window server may take to list a window that just opened.
    const LISTED: Duration = Duration::from_secs(2);

    pub struct Frames {
        count: Arc<AtomicU64>,
        stopped: Arc<Mutex<Option<String>>>,
        _capture: Capture,
    }

    impl Frames {
        pub fn start(chain: &mut Chain) -> Result<Frames, String> {
            let count = Arc::new(AtomicU64::new(0));
            let stopped = Arc::new(Mutex::new(None));
            let capture = capture(chain, &count, &stopped)?;
            Ok(Frames {
                count,
                stopped,
                _capture: capture,
            })
        }

        pub fn count(&self) -> u64 {
            self.count.load(Ordering::Relaxed)
        }

        /// Why the capture stopped, when it did.
        pub fn stopped(&self) -> Option<String> {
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
        let failed = |detail: String| format!("{FRAMES_NOT_COUNTED}: {detail}");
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
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => return Err(failed(describe(&error))),
            }
        }
    }
}
