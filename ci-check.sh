#!/usr/bin/env bash
# Runs the release workflow's build and tests (.github/workflows/release.yml) as GitHub will:
# in an Ubuntu 24.04 container, with only the packages the workflow installs. A release is
# tagged only once this passes (release.sh runs it), so a pushed tag's build doesn't fail.
# Then ci.yml's lints: clippy and cargo-deny.
#
# Needs podman. The cargo and rustup caches are kept in podman volumes and the build in
# target/ci, so only the first run builds everything. CI_JOBS sets the build jobs (default 4:
# a whole build from scratch is long and heavy).
set -euo pipefail
cd "$(dirname "$0")"

workflow=.github/workflows/release.yml
packages=$(sed -n 's/.*apt-get install -y --no-install-recommends //p' "$workflow")
if [[ -z $packages ]]; then
    echo "No apt-get line found in $workflow: ci-check.sh needs updating." >&2
    exit 1
fi

podman run --rm \
    -v "$PWD":/src:Z \
    -v loom-ci-cargo:/root/.cargo \
    -v loom-ci-rustup:/root/.rustup \
    -e CARGO_TARGET_DIR=/src/target/ci \
    -e CARGO_BUILD_JOBS="${CI_JOBS:-4}" \
    -w /src \
    docker.io/library/ubuntu:24.04 \
    bash -euo pipefail -c "
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -qq
        # (python3 as GitHub's runner has it: loomd's tests run a fake claude written in it)
        apt-get install -y -qq --no-install-recommends ca-certificates curl unzip xz-utils git build-essential pkg-config python3 $packages >/dev/null
        # As the workflow's Install Zig step (libghostty-vt builds with Zig 0.17).
        ci/install-zig.sh /root/.cargo/zig >/dev/null
        export PATH=/root/.cargo/zig:\$PATH
        [ -x /root/.cargo/bin/cargo ] || curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path
        export PATH=/root/.cargo/bin:\$PATH
        # Pinned: a new Rust release changes nothing here until this line does.
        rustup toolchain install 1.100.1 --profile minimal --component clippy --no-self-update && rustup default 1.100.1
        cargo build --locked --workspace
        cargo test --locked --workspace
        cargo build --release --locked --workspace
        # As ci.yml's Clippy and deny jobs (cargo-deny kept in the cargo volume).
        rustup component add clippy
        cargo clippy --locked --workspace --all-targets -- -D warnings
        [ -x /root/.cargo/bin/cargo-deny ] || cargo install --locked cargo-deny
        cargo deny check
        echo 'ci-check: passed'
    "
