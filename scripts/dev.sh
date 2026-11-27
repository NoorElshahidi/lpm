#!/usr/bin/env bash
# Run a command inside a Linux container that has the Rust toolchain.
# LPM reads /proc, so builds and tests have to run on Linux, not macOS.
#
#   scripts/dev.sh cargo test
#   LPM_PRIVILEGED=1 scripts/dev.sh cargo test   # lets cgroup tests write /sys/fs/cgroup
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
image=lpm-dev
if ! docker image inspect "$image" >/dev/null 2>&1; then
    docker build -q -t "$image" "$repo/scripts/docker" >/dev/null
fi
extra=()
if [[ "${LPM_PRIVILEGED:-0}" == 1 ]]; then
    extra+=(--privileged --cgroupns=private)
fi

# --init gives the container a real PID 1 that reaps orphans, like init does on a host.
# SYS_NICE: root on a real host may lower nice values; Docker drops it by default.
exec docker run --rm -i --init --cap-add SYS_NICE ${extra[@]+"${extra[@]}"} \
    -v "$repo":/work -w /work \
    -v lpm-cargo-registry:/usr/local/cargo/registry \
    -v lpm-target:/target -e CARGO_TARGET_DIR=/target \
    "$image" "$@"
