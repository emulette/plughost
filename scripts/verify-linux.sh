#!/bin/sh
# Linux counterpart of verify-macos.sh: builds the test assets and helper, then runs the tests,
# formatting, Clippy, documentation and dependency checks. Stops at the first failure.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
run() {
    echo "> $*"
    "$@"
}
run scripts/build-test-plugins.sh
run scripts/build-helper.sh
# Tests that need a device this machine may not have, such as a hosted runner or a container, run
# where it has one.
set --
if ! ls /dev/snd/pcmC*D*p > /dev/null 2>&1; then
    echo "skipped: plughost run's tests that play (output_device::): no audio output device"
    set -- "$@" --skip output_device::
fi
if [ -z "${PLUGHOST_TEST_LOOPBACK:-}" ] || [ -z "${PLUGHOST_TEST_LOOPBACK_INPUT:-}" ]; then
    echo "skipped: loopback_device: set both PLUGHOST_TEST_LOOPBACK and PLUGHOST_TEST_LOOPBACK_INPUT"
    set -- "$@" --skip loopback_device::
fi
pipewire_missing=
if ! pw-cli info 0 > /dev/null 2>&1; then
    pipewire_missing="PipeWire does not answer pw-cli"
elif ! pw-cli --version | grep -Eq 'Linked with libpipewire [1-9][0-9]*[.]'; then
    pipewire_missing="needs PipeWire 1.0 or newer"
elif ! pw-cli ls Client | grep -qiF 'application.name = "WirePlumber'; then
    pipewire_missing="WirePlumber is not running"
elif ! command -v pw-loopback > /dev/null 2>&1; then
    pipewire_missing="needs pw-loopback"
fi
if [ -n "$pipewire_missing" ]; then
    echo "skipped: pipewire_device: $pipewire_missing"
    set -- "$@" --skip pipewire_device::
elif ! command -v pw-metadata > /dev/null 2>&1 || ! command -v pw-play > /dev/null 2>&1; then
    muted=a_program_that_comes_while_others_are_muted_is_heard_on_its_device_only_after
    echo "skipped: $muted: needs pw-metadata and pw-play"
    set -- "$@" --skip "$muted"
fi
if [ ! -e /proc/asound/Loopback ]; then
    echo "skipped: aloop_device: the card snd-aloop is not loaded"
    set -- "$@" --skip aloop_device::
fi
if [ ! -c /dev/snd/seq ]; then
    echo "skipped: the tests that make virtual MIDI ports: no ALSA sequencer (/dev/snd/seq)"
    for test in \
        a_port_that_is_not_there_is_an_error_that_lists_those_there_are \
        an_input_connects_again_to_a_port_another_process_brings_back \
        an_interrupted_output_ends_only_its_held_notes_and_pedals_and_forgets_future_messages \
        input_and_output_leave_a_port_that_took_the_place_of_theirs_alone \
        input_takes_a_source_s_messages_with_their_arrival \
        input_tells_when_its_port_leaves_and_comes_back \
        losing_the_keyboard_ends_its_note_while_the_audio_device_plays_on \
        midi_from_an_input_port_plays_the_plugin_and_its_output_goes_to_an_output_port \
        output_sends_each_message_once_it_is_due \
        output_tells_when_its_port_leaves_and_comes_back; do
        set -- "$@" --skip "$test"
    done
fi
# A crash report handler such as Ubuntu's apport holds each crashed helper for about a second, one
# at a time. These scan tests crash helpers within their stall timeout, so they run one after the
# other, while no other test crashes one.
isolation=scanning_reports_classes_and_isolates_crashes_and_hangs
rescan=rescans_use_the_cache_and_exclude_bundles_that_keep_failing
run cargo test --workspace --all-features --locked -- --include-ignored --skip "$isolation" --skip "$rescan" "$@"
run cargo test -p plughost --all-features --locked --test isolation -- --include-ignored --test-threads=1 --exact "$isolation" "$rescan"
run cargo fmt --all -- --check
run cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
export RUSTDOCFLAGS='-D warnings'
run cargo doc --workspace --no-deps --all-features --locked
unset RUSTDOCFLAGS
run cargo deny --locked --all-features check licenses bans sources
