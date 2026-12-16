#!/usr/bin/env bash
# Install one pinned Cargo verification tool for the x86-64 Linux runner.
set -euo pipefail

if [[ $# != 2 || $(uname -s) != Linux || $(uname -m) != x86_64 ]]; then
    printf 'Usage on Linux x86_64: %s <cargo-nextest|cargo-deny|cargo-llvm-cov> <bin-directory>\n' "$0" >&2
    exit 2
fi
tool=$1
case "$tool" in
    cargo-nextest)
        url=https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-0.9.154/cargo-nextest-0.9.154-x86_64-unknown-linux-musl.tar.gz
        digest=20e8811cceb5e48aadaec635b5f8429933d358ab701891f2eebb31a8e1c080a1
        member=cargo-nextest
        ;;
    cargo-deny)
        url=https://github.com/EmbarkStudios/cargo-deny/releases/download/0.22.3/cargo-deny-0.22.3-x86_64-unknown-linux-musl.tar.gz
        digest=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c
        member=cargo-deny-0.22.3-x86_64-unknown-linux-musl/cargo-deny
        ;;
    cargo-llvm-cov)
        url=https://github.com/taiki-e/cargo-llvm-cov/releases/download/v0.9.4/cargo-llvm-cov-x86_64-unknown-linux-musl.tar.gz
        digest=bbb821cd0a04d712d80a667724b86139373fdf534e51cdbf158ece6d90613267
        member=cargo-llvm-cov
        ;;
    *)
        printf 'Unknown Cargo tool\n' >&2
        exit 2
        ;;
esac

stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
curl --fail --silent --show-error --location --proto '=https' --retry 2 -o "$stage/tool.tgz" "$url"
printf '%s  %s\n' "$digest" "$stage/tool.tgz" | sha256sum --check
tar -xzOf "$stage/tool.tgz" "$member" > "$stage/$tool"
install -Dm755 "$stage/$tool" "$2/$tool"
