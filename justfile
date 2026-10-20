default: check

# Format check, lint and test the whole workspace
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace

# Run tests, optionally filtered: just test mix_minus
test *filter:
    cargo test --workspace {{filter}}

fmt:
    cargo fmt --all

# Render a scenario to WAV files: just render scenarios/demo.mix out
render scenario="scenarios/demo.mix" out="out":
    cargo run --bin mixer-render -- {{scenario}} {{out}}
