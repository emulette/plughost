//! What `plughost run` measures from the host's side, alike for any plugin: how long the helper
//! took to complete each quantum, the helper's CPU time, and on macOS with `--frames`, how often
//! the editor's window changed.

use std::time::{Duration, Instant};

use plughost::{Chain, RealtimeStatus};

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
        #[cfg(target_os = "macos")]
        let frames = frames
            .then(|| frames::Frames::start(chain))
            .and_then(|started| started.map_err(|error| notes.push(error)).ok());
        #[cfg(not(target_os = "macos"))]
        let _ = (frames, notes);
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

    /// Follows the chain a recovery moved the endpoint to: its helper is a new one, with a new
    /// editor window.
    pub fn recovered(&mut self, chain: &mut Chain, notes: &mut Vec<String>) {
        self.replaced_cpu += self.helper_cpu;
        self.helper_cpu = Duration::ZERO;
        #[cfg(target_os = "macos")]
        if let Some(counting) = &mut self.frames
            && let Err(error) = counting.restart(chain)
        {
            notes.push(error);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (chain, notes);
    }

    /// What the run measured since the last report.
    pub fn report(&mut self, chain: &Chain, status: &RealtimeStatus) -> String {
        let now = self.sample(chain, status);
        let line = self.line(&self.last, &now, status);
        self.last = now;
        line
    }

    /// What the run measured from the start of playing.
    pub fn summary(&mut self, chain: &Chain, status: &RealtimeStatus) -> String {
        let now = self.sample(chain, status);
        format!(
            "over {:.1} s: {}",
            (now.at - self.first.at).as_secs_f64(),
            self.line(&self.first, &now, status)
        )
    }

    /// The measurements between `from` and `to`: the mean completion time between them, the
    /// longest and the counts so far, the helper's share of a core between them, and how often
    /// the editor's window changed.
    fn line(&self, from: &Sample, to: &Sample, status: &RealtimeStatus) -> String {
        let quantum = self.quantum.as_secs_f64();
        let seconds = (to.at - from.at).as_secs_f64();
        let completions = to.completions - from.completions;
        let mean = match completions {
            0 => String::from("no quanta completed"),
            _ => {
                let mean =
                    (to.completion_time - from.completion_time).as_secs_f64() / completions as f64;
                format!(
                    "mean {:.2} ms ({:.0}% of a quantum)",
                    mean * 1000.0,
                    100.0 * mean / quantum
                )
            }
        };
        let longest = status.longest_completion.as_secs_f64();
        format!(
            "processing {mean}, longest {:.2} ms ({:.0}%), late {}, missed {}, overflows {}; helper CPU {:.1}%{}",
            longest * 1000.0,
            100.0 * longest / quantum,
            status.late,
            status.missed,
            status.overflows,
            100.0 * (to.cpu - from.cpu).as_secs_f64() / seconds,
            self.frame_rate(from, to, seconds),
        )
    }

    /// How often the editor's window changed between `from` and `to`, when counted.
    #[cfg(target_os = "macos")]
    fn frame_rate(&self, from: &Sample, to: &Sample, seconds: f64) -> String {
        let Some(counting) = &self.frames else {
            return String::new();
        };
        match counting.stopped() {
            Some(reason) => format!("; editor frames stopped: {reason}"),
            None => format!(
                "; editor {:.1} frames/s",
                (to.frames - from.frames) as f64 / seconds
            ),
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn frame_rate(&self, _from: &Sample, _to: &Sample, _seconds: f64) -> String {
        String::new()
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

        /// Captures the window of the chain's editor instead, going on counting.
        pub fn restart(&mut self, chain: &mut Chain) -> Result<(), String> {
            *self.stopped.lock().unwrap_or_else(PoisonError::into_inner) = None;
            self._capture = capture(chain, &self.count, &self.stopped)?;
            Ok(())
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
