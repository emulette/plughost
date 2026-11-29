# plughost-cli

The `plughost` command checks VST3, CLAP, and Audio Unit plugins through each format's own API,
with every plugin in a helper process, so a plugin that crashes or hangs fails a check instead of
ending the command. The command is its own helper: install it once with

```sh
cargo install --locked plughost-cli
```

## check

```sh
plughost check <bundle.vst3 | bundle.clap | bundle.component | au:<class ID>> [--class <ID>] [--json] [--timeout <seconds>]
```

For each class of the target: loading, processing at 44.1, 48, 88.2, 96, 176.4, and 192 kHz, the
reported latency and tail and a latency change reported while processing, state saved and restored
into a new instance (project and preset purposes), reset, host bypass, and writing and reading
automatable parameters. A `.component` bundle need not be installed. An item that crashes or hangs
the helper fails, and the next item starts a new helper; `--timeout` sets how long a helper may
take to answer before an item fails.

The exit code is 0 when every item passed, 1 when an item failed, and 2 when the command could not
run (no such bundle or class, or no helper). `--json` prints the report as JSON; its `schema` is 1
and `stable` is `false`: its fields may still change, while the exit codes are stable.

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
