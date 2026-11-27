# Dev image for LPM: stable Rust plus the lint tools and the musl target
# used for the static release binary.
FROM rust:1-bookworm
RUN rustup component add rustfmt clippy \
 && rustup target add "$(uname -m)-unknown-linux-musl" \
 && apt-get update && apt-get install -y --no-install-recommends musl-tools procps strace \
 && rm -rf /var/lib/apt/lists/*
# Line coverage for the report (scripts/coverage.sh).
RUN rustup component add llvm-tools-preview && cargo install cargo-llvm-cov --locked
