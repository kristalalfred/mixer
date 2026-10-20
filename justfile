default: check

# Format check, lint, unit tests and every scenario
check: lint test scenarios

lint:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings

# Run tests, optionally filtered: just test mix_minus
test *filter:
    cargo test --workspace {{filter}}

fmt:
    cargo fmt --all

# Run a mixer script, or `-` to type commands
run script="scenarios/demo.mix":
    cargo run --quiet --bin mixer -- {{script}}

# Run every scenario and fail if any expectation fails
scenarios:
    #!/usr/bin/env bash
    set -uo pipefail
    cargo build --quiet --bin mixer || exit 1
    failed=0
    for script in scenarios/*.mix; do
        if result=$(target/debug/mixer "$script" 2>&1); then
            echo "ok    $script: $(echo "$result" | tail -1)"
        else
            echo "FAIL  $script"
            echo "$result" | grep -vE '^(ok |t=|wrote )|^  '
            failed=1
        fi
    done
    exit $failed
