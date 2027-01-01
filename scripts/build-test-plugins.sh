#!/bin/sh
# Builds the test plugins, VST3 SDK examples and Audio Unit test bundles the integration tests
# load into target/test-plugins. The delay and Audio Unit variants are copies of one binary that
# picks its behavior from its bundle name. With --no-sdk-samples it leaves out the VST3 SDK examples,
# which take the SDK to build. For macOS and Linux, which has no Audio Unit bundles; use
# build-test-plugins.ps1 on Windows.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
# rustup takes the toolchain from the working directory, so cargo runs from the repository.
cd "$root"
# The release profile strips debug information with rust-objcopy, which drops the padding that
# keeps the symbol string table 8-byte aligned, and dyld on macOS 27 refuses to load a binary
# whose string table is not aligned; the plugins are built unstripped instead.
export CARGO_PROFILE_RELEASE_STRIP=none
out="$root/target/test-plugins"
mkdir -p "$out"
system=$(uname)
if [ "$system" = Linux ]; then
    library=so
else
    library=dylib
fi

# package <binary> <name> <extension>: wraps a built library as a signed <name>.<extension> bundle
# on macOS. On Linux a .vst3 is a folder holding Contents/<machine>-linux/<name>.so and a .clap is
# the library itself.
package() {
    path="$out/$2.$3"
    rm -rf "$path"
    if [ "$system" = Linux ]; then
        if [ "$3" = vst3 ]; then
            mkdir -p "$path/Contents/$(uname -m)-linux"
            cp "$1" "$path/Contents/$(uname -m)-linux/$2.so"
        else
            cp "$1" "$path"
        fi
        return
    fi
    mkdir -p "$path/Contents/MacOS"
    cp "$1" "$path/Contents/MacOS/$2"
    cat > "$path/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>$2</string>
    <key>CFBundleIdentifier</key>
    <string>com.studio.plughost.$2.$3</string>
    <key>CFBundlePackageType</key>
    <string>BNDL</string>
</dict>
</plist>
PLIST
    codesign --force --sign - "$path"
}

cargo build --release --locked -p plughost-test-delay --manifest-path "$root/Cargo.toml" --target-dir "$root/target"
# The variants are the module names of the table in the fixture's variants.rs, each in the
# formats its row names.
awk '/^ *"plughost-test-[a-z0-9-]*",$/ { module = $1; gsub(/[",]/, "", module) }
    /^ *Bundles::Vst3AndClap,$/ { print module, "vst3 clap" }
    /^ *Bundles::Clap,$/ { print module, "clap" }' "$root/test-plugins/delay/variants.rs" |
    while read -r module extensions; do
        for extension in $extensions; do
            package "$root/target/release/libplughost_test_delay.$library" "$module" "$extension"
        done
    done
# component <name> <type> <subtype> <unit name>: wraps the AU test unit as a signed
# <name>.component bundle whose Info.plist registers it as a <type> unit under <subtype>
component() {
    path="$out/$1.component"
    rm -rf "$path"
    mkdir -p "$path/Contents/MacOS"
    cp "$root/target/release/libplughost_test_au.$library" "$path/Contents/MacOS/$1"
    cat > "$path/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>$1</string>
    <key>CFBundleIdentifier</key>
    <string>com.studio.plughost.$1.component</string>
    <key>CFBundlePackageType</key>
    <string>BNDL</string>
    <key>CFBundleVersion</key>
    <string>1.0.0</string>
    <key>AudioComponents</key>
    <array>
        <dict>
            <key>type</key>
            <string>$2</string>
            <key>subtype</key>
            <string>$3</string>
            <key>manufacturer</key>
            <string>Plgh</string>
            <key>name</key>
            <string>$4</string>
            <key>version</key>
            <integer>65536</integer>
            <key>factoryFunction</key>
            <string>PlughostTestAUFactory</string>
            <key>sandboxSafe</key>
            <true/>
        </dict>
    </array>
</dict>
</plist>
PLIST
    codesign --force --sign - "$path"
}

if [ "$system" != Linux ]; then
    cargo build --release --locked -p plughost-test-au --manifest-path "$root/Cargo.toml" --target-dir "$root/target"
    component plughost-test-au aufx ptau "plughost: test AU"
    component plughost-test-au-crash aufx ptcr "plughost: test AU crash"
    component plughost-test-au-hang aufx pthg "plughost: test AU hang"
    component plughost-test-au-midi aumi ptmi "plughost: test AU MIDI"
    component plughost-test-au-music aumf ptmf "plughost: test AU music"
    component plughost-test-au-instrument aumu ptin "plughost: test AU instrument"
    component plughost-test-au-instrument-no-bypass aumu ptnb "plughost: test AU instrument no bypass"
    component plughost-test-au-no-view aufx ptnv "plughost: test AU no view"
    component plughost-test-au-growing-view aufx ptgr "plughost: test AU growing view"
    component plughost-test-au-workgroup aufx ptwg "plughost: test AU workgroup"
    component plughost-test-au-render-quality aufx ptrq "plughost: test AU render quality"
fi

cargo build --release --locked -p plughost-test-synth --manifest-path "$root/Cargo.toml" --target-dir "$root/target"
for extension in vst3 clap; do
    package "$root/target/release/libplughost_test_synth.$library" plughost-test-synth "$extension"
done

cargo build --release --locked -p plughost-test-presets --manifest-path "$root/Cargo.toml" --target-dir "$root/target"
package "$root/target/release/libplughost_test_presets.$library" plughost-test-presets clap

cargo build --release --locked -p plughost-test-routing --manifest-path "$root/Cargo.toml" --target-dir "$root/target"
for extension in vst3 clap; do
    package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing "$extension"
done

package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-faults clap
package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-fixed-ports clap
package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-untyped clap
package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-counts clap
package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-restart-on-activate clap
package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-note-effect clap
package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-latency clap
package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-mpe clap
package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-strict vst3
package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-no-controller vst3
package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-ramps vst3
package "$root/target/release/libplughost_test_routing.$library" plughost-test-routing-key vst3

if [ "${1:-}" = --no-sdk-samples ]; then
    echo "$out"
    exit 0
fi
vst3sdk="$root/.vst3sdk"
samples="again again-simple adelay note-expression-synth host-checker utf16-name"
# The sample plugins built from the pinned SDK are kept here and reused while every one is present;
# an SDK that VST3_SDK_DIR names is always built. The number after -r is raised with every change to
# what this script patches in the SDK, here, in build-test-plugins.ps1 and in the CI workflow, so
# that plugins built without the change are not reused.
built="$vst3sdk/plugins-3.8.1-build-84-r2"
missing=
for plugin in $samples; do
    [ -d "$built/$plugin.vst3" ] || missing=1
done
if [ -n "${VST3_SDK_DIR:-}" ] || [ -n "$missing" ]; then
    sdk="${VST3_SDK_DIR:-$vst3sdk/VST_SDK/vst3sdk}"
    if [ -z "${VST3_SDK_DIR:-}" ] && [ ! -f "$sdk/CMakeLists.txt" ]; then
        # A cached archive is reused only while it matches the pinned hash; anything else, such as
        # an interrupted download, is replaced.
        mkdir -p "$vst3sdk"
        archive="$vst3sdk/vst-sdk.zip"
        sha256=64965f1b74e08a6d4087a35af7a716f4dcff5852c66ad7ee13f1c47e79c1ab77
        if [ ! -f "$archive" ] || [ "$(shasum -a 256 "$archive" | cut -d ' ' -f 1)" != "$sha256" ]; then
            curl --fail --location --output "$archive.part" https://download.steinberg.net/sdk_downloads/vst-sdk_3.8.1_build-84_2026-08-11.zip
            if [ "$(shasum -a 256 "$archive.part" | cut -d ' ' -f 1)" != "$sha256" ]; then
                rm -f "$archive.part"
                echo 'The downloaded VST3 SDK archive does not match the pinned SHA256.' >&2
                exit 1
            fi
            mv "$archive.part" "$archive"
        fi
        if [ "$system" = Linux ]; then
            unzip -q "$archive" -d "$vst3sdk"
        else
            ditto -x -k "$archive" "$vst3sdk"
        fi
    fi
    if [ "$system" = Linux ]; then
        # The archive keeps no Unix permissions, and VSTGUI runs one of its scripts to configure.
        chmod +x "$sdk/vstgui4/vstgui/uidescription/editing/createuidescdata.sh"
        # VSTGUI closes its X11 connection without finishing Cairo's device for it, so an editor opened
        # again ends the process when its connection gets the old one's address
        # (https://github.com/steinbergmedia/vstgui/issues/377). An SDK that VST3_SDK_DIR names is
        # left as it is.
        device="$sdk/vstgui4/vstgui/lib/platform/linux/cairographicscontext.cpp"
        if [ -z "${VST3_SDK_DIR:-}" ] && ! grep -q cairo_device_finish "$device"; then
            perl -0pi -e 's/^(\s*)(cairo_device_destroy \(impl->device\);)/$1cairo_device_finish (impl->device);\n$1$2/m
                or die "VSTGUI no longer destroys the Cairo device where it is to be finished\n"' "$device"
        fi
        build="$vst3sdk/build-linux"
        cmake -S "$sdk" -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DSMTG_CREATE_PLUGIN_LINK=OFF \
            -DSMTG_RUN_VST_VALIDATOR=OFF > /dev/null
        # shellcheck disable=SC2086 # $samples is a list of target names.
        cmake --build "$build" --target $samples > /dev/null
    else
        # moduleinfotool opens the moduleinfo.json it writes, then loads the plugin around it. macOS 27
        # closes files open for writing in a bundle as it first loads it, which left every moduleinfo.json
        # empty, so the tool loads the plugin once before it opens the file. Plugins built whole without
        # this are the same, so it takes no new number after -r. An SDK that VST3_SDK_DIR names is left as
        # it is.
        tool="$sdk/public.sdk/samples/vst-utilities/moduleinfotool/source/main.cpp"
        if [ -z "${VST3_SDK_DIR:-}" ] && ! grep -q loadError "$tool"; then
            perl -0pi -e 's/^(\s*)(auto ostream = new std::ofstream \(outputFile\);)/$1std::string loadError;\n$1VST3::Hosting::Module::create (modulePath, loadError);\n$1$2/m
                or die "moduleinfotool no longer opens its output where the plugin is to be loaded first\n"' "$tool"
        fi
        build="$vst3sdk/build-macos"
        # Xcode 27 refuses the SDK's own deployment target, 10.13; 12.0 is the oldest it builds for.
        cmake -S "$sdk" -B "$build" -G Xcode -DCMAKE_OSX_DEPLOYMENT_TARGET=12.0 \
            -DSMTG_CREATE_PLUGIN_LINK=OFF -DSMTG_RUN_VST_VALIDATOR=OFF > /dev/null
        xcodebuild -project "$build/vstsdk.xcodeproj" -configuration Release -target again \
            -target again-simple -target adelay -target note-expression-synth -target host-checker \
            -target utf16-name -quiet
    fi
    if [ -n "${VST3_SDK_DIR:-}" ]; then
        built="$build/VST3/Release"
    else
        # Kept only once complete, so an interrupted copy is built again.
        rm -rf "$built" "$built.part"
        mkdir -p "$built.part"
        for plugin in $samples; do
            cp -R "$build/VST3/Release/$plugin.vst3" "$built.part/$plugin.vst3"
        done
        mv "$built.part" "$built"
    fi
fi
for plugin in $samples; do
    rm -rf "$out/$plugin.vst3"
    cp -R "$built/$plugin.vst3" "$out/$plugin.vst3"
    if [ "$system" != Linux ]; then
        codesign --force --sign - "$out/$plugin.vst3"
    fi
done
echo "$out"
