# Benchmarks

Build the fixtures and helper first:

```sh
scripts/build-test-plugins.sh      # Windows: pwsh -NoProfile -File scripts/build-test-plugins.ps1
scripts/build-helper.sh            # Windows: pwsh -NoProfile -File scripts/build-helper.ps1
```

Each benchmark lists its options with `--help`. Relative paths resolve against `crates/plughost/`.

## Offline

```sh
cargo bench -p plughost --bench offline --locked
```

Renders the VST3 routing fixture directly through `plughost-formats` and through an isolated
`Chain`, over 192 cases (routing, automation, instance count, sample rate, block size). Each case
appends its timings and allocations to `results.jsonl` and is checked against the expected output.
`--write-pcm` also saves each render as headerless f32 so two checkouts can be compared with `cmp`.

## Timeline

```sh
cargo bench -p plughost-core --bench timeline --locked
```

Renders long automation timelines through `plughost-core`'s scheduler without a plugin or helper,
checks each against its expected fingerprints and prints the time each took.

## Soak

```sh
cargo bench -p plughost --bench soak -- --plugin BUNDLE [--plugin BUNDLE ...]
```

Renders a chain of installed effects repeatedly, restoring state and resetting each round, and
reports reproducibility, render time and helper memory.

## Comparison with Pedalboard

```sh
cargo bench -p plughost --bench compare -- --plugin BUNDLE
python crates/plughost/benches/compare/with_pedalboard.py BUNDLE
```

Measures one installed plugin in plughost (direct and isolated) and in
[Pedalboard](https://github.com/spotify/pedalboard) with the same input, block sizes and trials.
The direct/isolated difference per block is the IPC cost. Name an Audio Unit `au:CLASS_ID` in the
compare benchmark and by its `.component` bundle in the Python script.

## Realtime

```sh
cargo bench -p plughost --bench realtime --locked -- --quantum 128
```

Drives a realtime endpoint from a synthetic realtime audio thread and reports how long the
callbacks took, how late the helper completed quanta, how often the endpoint fell back or
resynchronized, and the CPU and memory of the application and the helper. The timings depend on
the machine, its power settings and what else runs on it, so the benchmark reports them and does
not judge them: to see what a change costs, run the same options on a checkout before it and one
after it, alternately, on the same otherwise idle machine.

`--load`, `--automation`, `--control` and `--stall` add load. `--crash`, `--hang`, `--overflow`
and `--rate-change` inject faults that the control thread recovers from, and `--reconfigure`
replaces the plugin under the running endpoint; these runs report how long each recovery took and
how long dropping the chain it replaced held up the control thread, and fail when a fault is not
recovered from or none was injected.

`--events N` runs a chain of the Audio Unit MIDI processor (macOS), then the routing fixture as
VST3 and as CLAP, and gives each callback N events, notes on and off in pairs (an odd N rounds
down), up to a block's budget less any `--automation` points (`--events max`). Every slot sends
the notes on to the next, the earlier slots' outputs reach the application too, and the run fails
when no slot produces events. It goes with `--load` and `--automation` only. The callback's work
on the events, validating them, following the notes and reading the slots' outputs, grows with
their number.

The remote sender's preview plays a file through a realtime endpoint one quantum ahead, at the
audio rate, as a session does. Its tests compare what plays with an offline render, and a machine
too loaded to keep up changes what plays, so they run by hand on an otherwise idle machine, not in
CI:

```sh
cargo test -p plughost-remote-sender --locked -- --ignored real_chain
```

## Realtime audit

`scripts/build-helper.sh --audit` (Windows: `build-helper.ps1 -Audit`) builds a helper that
counts allocations on its processing thread and, on macOS, reports allocations, locks and system
calls through RealtimeSanitizer. Run a workload against it, then rebuild the usual helper:

```sh
scripts/build-helper.sh --audit
RTSAN_OPTIONS=halt_on_error=false cargo test --workspace --locked -- --include-ignored 2> audit.log
scripts/build-helper.sh
```

The application side is audited by its own test, which CI runs:

```sh
RTSAN_ENABLE=1 cargo test -p plughost --locked --features realtime-audit --test realtime_audit -- --include-ignored
```
