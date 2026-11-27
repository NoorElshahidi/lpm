#!/usr/bin/env bash
# Builds fully static LPM executables (musl) for x86_64 and aarch64 into dist/.
# They run on any Linux with kernel 3.x or later; nothing else is needed.
set -euo pipefail
cd "$(dirname "$0")/.."
scripts/dev.sh sh -ec '
    rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl >/dev/null 2>&1
    # LPM has no C dependencies, so Rust'"'"'s bundled lld can link the
    # x86_64 binary even when building on an ARM machine.
    export RUSTFLAGS="-C linker=rust-lld"
    for target in x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
        cargo build --release --locked --target "$target"
    done
    mkdir -p dist
    cp /target/x86_64-unknown-linux-musl/release/lpm dist/lpm-linux-x86_64
    cp /target/aarch64-unknown-linux-musl/release/lpm dist/lpm-linux-aarch64
    cd dist && sha256sum lpm-linux-* > SHA256SUMS
'
ls -l dist
