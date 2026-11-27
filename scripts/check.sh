#!/usr/bin/env bash
# The gate every commit has to pass: formatting, lints, then all tests.
set -euo pipefail
exec "$(dirname "$0")/dev.sh" sh -ec '
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    # A hung test must fail the gate, not stall it.
    timeout 600 cargo test
'
