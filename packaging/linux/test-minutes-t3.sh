#!/usr/bin/env bash
# Separate, operator-provisioned offline qualification. No credentials or downloads.
set -euo pipefail
if [[ $# != 1 || ! -d "$1" || ! -x "$1/t3" ]]; then
    echo 'Minutes requires a staged Linux T3 0.1.16 bundle.' >&2
    exit 2
fi
bundle=$(realpath -e -- "$1")
cargo build --locked -p forgecrade-t3 --bin forgecrade-t3-sidecar
target=$(cargo metadata --locked --no-deps --format-version 1 | jq -er .target_directory)
install -m755 "$target/debug/forgecrade-t3-sidecar" "$target/debug/deps/forgecrade-t3-sidecar"
# OfflineCheck verifies the complete pinned digest before launching any process.
FORGECRADE_TEST_T3_BUNDLE="$bundle" cargo test --locked -p forgecrade-minutes --lib -- --ignored --test-threads=1
