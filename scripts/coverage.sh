#!/usr/bin/env bash
# Line coverage of the library and binary across all test suites, including
# the privileged cgroup tests. Writes docs/bench/coverage.txt.
set -euo pipefail
cd "$(dirname "$0")/.."
LPM_PRIVILEGED=1 scripts/dev.sh env LPM_CGROUP_TESTS=1 \
    cargo llvm-cov --summary-only --ignore-filename-regex 'examples/' 2>/dev/null | tee docs/bench/coverage.txt
