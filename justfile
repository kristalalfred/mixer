default: check

# Format check, lint, unit tests and every scenario
check: lint test scenarios

lint:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy -p mixer-desk --no-default-features --target wasm32-unknown-unknown -- -D warnings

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

devices:
    cargo run --quiet --release --bin mixer -- devices

install:
    cargo install --quiet --locked --path bins/mixer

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
