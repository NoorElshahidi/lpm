#!/usr/bin/env bash
# Captures real LPM output for the report into docs/report-assets/.
# Runs a small scenario inside the dev container: a zombie, a process that
# ignores SIGTERM, a busy loop, a fork storm.
set -euo pipefail
cd "$(dirname "$0")/.."
scripts/dev.sh cargo build --release -q
LPM_PRIVILEGED=1 scripts/dev.sh sh /work/scripts/report-scenario.sh
ls -l docs/report-assets
