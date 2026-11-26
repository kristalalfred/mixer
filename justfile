default: check

# Format check, lint, unit tests, browser tests and every scenario
check: lint test web-test scenarios

lint:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy -p mixer-desk -p mixer-web --no-default-features --target wasm32-unknown-unknown -- -D warnings

# Run tests, optionally filtered: just test mix_minus
test *filter:
    cargo test --workspace {{filter}}

fmt:
    cargo fmt --all

# Simulate a mixer script, or `-` to type commands
run script="scenarios/demo.mix":
    cargo run --quiet --bin mixer -- sim {{script}}

# Mix on this Mac's audio devices, optionally starting from a script: just live live/desktop.mix
live *script:
    cargo run --quiet --release --bin mixer -- live {{script}}

# Open the mixer window, optionally starting from a script
ui *script:
    cargo run --quiet --release --bin mixer -- ui {{script}}

# Build the WebAssembly mixer into web/
wasm:
    cargo build --quiet --release -p mixer-web --target wasm32-unknown-unknown
    cp target/wasm32-unknown-unknown/release/mixer_web.wasm web/mixer.wasm

# Run the browser tests in headless Chromium
web-test: wasm
    pnpm --dir web install --frozen-lockfile --silent
    pnpm --dir web exec playwright install chromium-headless-shell
    pnpm --dir web test

# Serve the browser mixer at http://localhost:8030
web port="8030": wasm
    python3 -m http.server {{port}} --bind 127.0.0.1 --directory web

devices:
    cargo run --quiet --release --bin mixer -- devices

# Install the mixer CLI and the GStreamer plugin for this user
install:
    cargo install --quiet --locked --path bins/mixer
    cargo build --quiet --release -p mixer-gst
    mkdir -p ~/.local/share/gstreamer-1.0/plugins
    cp target/release/libgstmixer.dylib ~/.local/share/gstreamer-1.0/plugins/

# Play a GStreamer pipeline through the mixerdesk element, by default two tones on the speakers
gst *pipeline="mixerdesk name=m sink_0::pan=-0.6 sink_1::pan=0.6 ! queue ! audioconvert ! autoaudiosink audiotestsrc is-live=true freq=220 volume=0.2 ! m.sink_0 audiotestsrc is-live=true freq=330 volume=0.2 ! m.sink_1": install
    gst-launch-1.0 {{pipeline}}

# Run every scenario and fail if any expectation fails
scenarios:
    #!/usr/bin/env bash
    set -uo pipefail
    cargo build --quiet --bin mixer || exit 1
    failed=0
    for script in scenarios/*.mix; do
        if result=$(target/debug/mixer sim "$script" 2>&1); then
            echo "ok    $script: $(echo "$result" | tail -1)"
        else
            echo "FAIL  $script"
            echo "$result" | grep -vE '^(ok |t=|wrote )|^  '
            failed=1
        fi
    done
    exit $failed
