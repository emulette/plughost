//! Parallel native inspections share one cache writer. The results that finish while a snapshot is
//! being written go into the next one together, so that parallel inspections neither write one each
//! nor keep the others from starting; callbacks run outside every lock.
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use super::{
    BundleScan, Catalog, ScanControl, ScanEvent, ScanMode, ScanOutcome, ScanTarget, Scanner,
    bundle, cache,
};
use crate::errors::Error;

struct State {
    results: Vec<Option<BundleScan>>,
    audio_units: Option<ScanOutcome>,
    error: Option<io::Error>,
    /// The cache entries of finished bundles that no snapshot has yet.
    pending: Vec<(PathBuf, Option<cache::Entry>)>,
    /// How many entries were ever pending.
    finished: usize,
}

/// The scan's cache writer, whose lock is held as a snapshot is written. A worker takes the
/// state's lock while it holds this one, and never the other way around.
struct Snapshots {
    writer: cache::Writer,
    /// How many of the finished entries the last snapshot has.
    published: usize,
}

/// Leaves a finished bundle's `entry` for the next snapshot and returns once one that has it is
/// published: written here, with every other entry left by then, unless another worker's has it.
/// False once a snapshot could not be written, which ends the scan with its error.
fn publish(
    snapshots: &Mutex<Snapshots>,
    state: &Mutex<State>,
    path: PathBuf,
    entry: Option<cache::Entry>,
) -> bool {
    let state = || state.lock().unwrap_or_else(|e| e.into_inner());
    let ticket = {
        let mut state = state();
        state.pending.push((path, entry));
        state.finished += 1;
        state.finished
    };
    let mut snapshots = snapshots.lock().unwrap_or_else(|e| e.into_inner());
    if snapshots.published >= ticket {
        return true;
    }
    let (entries, finished) = {
        let mut state = state();
        if state.error.is_some() {
            return false;
        }
        (std::mem::take(&mut state.pending), state.finished)
    };
    match snapshots.writer.update_all(entries) {
        Ok(()) => {
            snapshots.published = finished;
            true
        }
        Err(error) => {
            state().error = Some(error);
            false
        }
    }
}

impl Scanner {
    /// A cancellable native scan. With a cache, changed results are atomically published before
    /// BundleFinished and synced to stable storage once, when the scan ends.
    /// Cancelled/skipped items retain old cache entries/counts; unadmitted items are absent from
    /// the catalog. A cache error stops admissions, reaps active helpers and returns Error::Cache.
    /// One native scan/retry writer may use a cache path at a time; contention returns WouldBlock.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for an invalid host identity, and [`Error::Cache`] when the
    /// scanner's cache cannot be locked, read, published or synced, as when another scan writes
    /// it; each bundle's problems are in its outcome.
    pub fn scan_controlled(
        &self,
        control: &ScanControl,
        events: &(dyn Fn(&ScanEvent) + Sync),
    ) -> Result<Catalog, Error> {
        self.validate_host()?;
        let paths = bundle::find(&self.directories, &|| control.is_cancelled());
        if control.is_cancelled() {
            return Ok(Catalog {
                bundles: Vec::new(),
                audio_units: self.list_audio_units(control, events, None),
            });
        }
        let mut writer = self.open_cache()?;
        if let Some(writer) = &mut writer {
            writer.prune(&self.directories).map_err(Error::Cache)?;
        }
        let cached: Vec<Option<cache::Entry>> = paths
            .iter()
            .map(|path| writer.as_ref()?.entry(path).cloned())
            .collect();
        let snapshots = writer.map(|writer| {
            Mutex::new(Snapshots {
                writer,
                published: 0,
            })
        });
        let state = Mutex::new(State {
            results: vec![None; paths.len()],
            audio_units: None,
            error: None,
            pending: Vec::new(),
            finished: 0,
        });
        let next = AtomicUsize::new(0);
        let aborted = AtomicBool::new(false);
        // The registry uses one of the same worker slots. Start it alongside bundles when
        // parallelism is requested; retain bundle-first ordering for the serial default.
        let registry_index = if self.jobs > 1 { 0 } else { paths.len() };
        thread::scope(|scope| {
            for _ in 0..self.jobs.min(paths.len() + 1) {
                scope.spawn(|| {
                    loop {
                        if aborted.load(Ordering::Acquire) {
                            break;
                        }
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index == registry_index {
                            let outcome = self.list_audio_units(control, events, Some(&aborted));
                            state.lock().unwrap_or_else(|e| e.into_inner()).audio_units =
                                Some(outcome);
                            continue;
                        }
                        let index = index - usize::from(index > registry_index);
                        let Some(path) = paths.get(index) else {
                            break;
                        };
                        let Some(work) = control.begin(ScanTarget::Bundle(path.clone()), events)
                        else {
                            break;
                        };
                        let work = work.abort_on(&aborted);
                        let (scan, entry) =
                            self.scan_bundle(path, cached[index].as_ref(), ScanMode::Native, &work);
                        if let Some(snapshots) = &snapshots
                            && !publish(snapshots, &state, path.clone(), entry)
                        {
                            aborted.store(true, Ordering::Release);
                            break;
                        }
                        state.lock().unwrap_or_else(|e| e.into_inner()).results[index] =
                            Some(scan.clone());
                        events(&ScanEvent::BundleFinished(scan));
                    }
                });
            }
        });
        let state = state.into_inner().unwrap_or_else(|e| e.into_inner());
        let synced = snapshots.map_or(Ok(()), |snapshots| {
            let snapshots = snapshots.into_inner().unwrap_or_else(|e| e.into_inner());
            snapshots.writer.finish()
        });
        if let Some(error) = state.error {
            return Err(Error::Cache(error));
        }
        synced.map_err(Error::Cache)?;
        Ok(Catalog {
            bundles: state.results.into_iter().flatten().collect(),
            // Cancellation may stop admission before the serial registry job is reached.
            audio_units: state
                .audio_units
                .unwrap_or_else(|| self.list_audio_units(control, events, None)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_left_while_a_snapshot_is_written_are_published_together() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cache.json");
        let snapshots = Mutex::new(Snapshots {
            writer: cache::Writer::open(&path).unwrap(),
            published: 0,
        });
        let state = Mutex::new(State {
            results: Vec::new(),
            audio_units: None,
            error: None,
            pending: Vec::new(),
            finished: 0,
        });
        thread::scope(|scope| {
            // Held as a worker that writes a snapshot holds it.
            let writing = snapshots.lock().unwrap();
            for name in ["a.vst3", "b.vst3"] {
                let (snapshots, state, path) = (&snapshots, &state, &path);
                scope.spawn(move || {
                    let entry = cache::Entry {
                        fingerprint: Vec::new(),
                        outcome: ScanOutcome::TimedOut,
                        failures: 0,
                    };
                    assert!(publish(snapshots, state, name.into(), Some(entry)));
                    // Whichever returns first finds the other's result published too.
                    assert_eq!(cache::load(path).bundles.len(), 2);
                });
            }
            while state.lock().unwrap().pending.len() < 2 {
                thread::yield_now();
            }
            drop(writing);
        });
    }
}
