#!/usr/bin/env bash
# Runs the cgroup v2 tests, which need root and a writable cgroup hierarchy.
# Uses a privileged container on the VM's cgroup namespace; don't run this
# on a machine you care about without reading tests/cgroup.rs first.
set -euo pipefail
LPM_PRIVILEGED=1 exec "$(dirname "$0")/dev.sh" env LPM_CGROUP_TESTS=1 cargo test --test cgroup --test cli "$@"
