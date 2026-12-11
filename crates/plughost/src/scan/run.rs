//! Parallel native inspections share one serialized cache writer; callbacks run outside its lock.
use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use super::{
    BundleScan, Catalog, ScanControl, ScanEvent, ScanMode, ScanOutcome, ScanTarget, Scanner,
    bundle, cache,
};
use crate::errors::Error;

struct State {
    writer: Option<cache::Writer>,
    results: Vec<Option<BundleScan>>,
    audio_units: Option<ScanOutcome>,
    error: Option<io::Error>,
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
        let state = Mutex::new(State {
            writer,
            results: vec![None; paths.len()],
            audio_units: None,
            error: None,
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
                        let cached = state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .writer
                            .as_ref()
                            .and_then(|writer| writer.entry(path))
                            .cloned();
                        let (scan, entry) =
                            self.scan_bundle(path, cached.as_ref(), ScanMode::Native, &work);
                        {
                            let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                            if state.error.is_some() {
                                break;
                            }
                            let updated = match &mut state.writer {
                                Some(writer) => writer.update(path, entry),
                                None => Ok(()),
                            };
                            if let Err(error) = updated {
                                state.error = Some(error);
                                aborted.store(true, Ordering::Release);
                                break;
                            }
                            state.results[index] = Some(scan.clone());
                        }
                        events(&ScanEvent::BundleFinished(scan));
                    }
                });
            }
        });
        let state = state.into_inner().unwrap_or_else(|e| e.into_inner());
        let synced = state.writer.map_or(Ok(()), cache::Writer::finish);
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
