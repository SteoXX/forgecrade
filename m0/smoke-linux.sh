#!/bin/sh
set -eu

case "${2:-}" in
  ''|--labs|--extended|--contract) ;;
  *) echo 'Expected --labs, --extended or --contract' >&2; exit 2 ;;
esac
if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  echo 'Usage: sh m0/smoke-linux.sh /absolute/path/to/t3-0.1.16-linux-x64.tar.gz [--labs|--extended|--contract]' >&2
  exit 2
fi
# Only these system directories are mounted in the sandbox. Check the same tools
# here so a host-only Node installation cannot mask a missing runtime.
export PATH=/usr/bin:/usr/sbin
for tool in node ip unshare bwrap git curl; do
  command -v "$tool" >/dev/null || {
    echo "Missing $tool in $PATH for the Linux fixture" >&2
    exit 1
  }
done
if [ -n "${2:-}" ]; then
  command -v jq >/dev/null || { echo "Missing jq in $PATH" >&2; exit 1; }
fi
node -e 'const [major, minor] = process.versions.node.split(".").map(Number)
  if (major < 22 || (major === 22 && minor < 12)) throw Error("Node >=22.12 required")'
ip -V >/dev/null
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
if [ "${2:-}" = '--contract' ]; then
  test -f "$root/apps/local/dist/verify-t3.js" || { echo 'Run pnpm compile:node first' >&2; exit 1; }
fi
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
artifact_sha=f1ba7ef3a640126cfdffd328e2ddbc3d634aa251189889f10b2242a481d413ca
cp -- "$1" "$tmp/release.tar.gz"
test "$(sha256sum < "$tmp/release.tar.gz" | cut -d ' ' -f1)" = "$artifact_sha"
echo 'T3 release archive digest verified (v0.1.16 Linux x64)'

mkdir -p "$tmp/runtime" "$tmp/fixture/bin" "$tmp/scripts"
tar -xzf "$tmp/release.tar.gz" -C "$tmp/runtime" --strip-components=1 --no-same-owner --no-same-permissions
"$root/node_modules/.bin/tsc" -p "$root/m0/tsconfig.json" --noEmit false --outDir "$tmp/scripts"
cp "$root/m0/smoke-session.sh" "$root/m0/smoke-extended.sh" "$root/m0/fixture-workflow.ts" "$tmp/scripts/"
chmod +x "$tmp/scripts/fixture-codex.mjs"
ln -s /m0/fixture-codex.mjs "$tmp/fixture/bin/codex"
timeout 100 unshare --user --map-root-user --net sh -c '
  set -eu
  ip link set lo up
  # The outer namespace has only loopback. A private mount tree hides host data.
  exec bwrap --share-net --unshare-pid --die-with-parent --cap-drop ALL \
    --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/bin /bin \
    --ro-bind "$1/runtime" /runtime --bind "$1/fixture" /fixture \
    --ro-bind "$1/scripts" /m0 \
    --tmpfs /tmp --dev /dev --proc /proc --clearenv \
    --setenv HOME /fixture --setenv PATH /fixture/bin:/usr/bin:/usr/sbin \
    --setenv XDG_RUNTIME_DIR /fixture/xdg --chdir /fixture /bin/sh /m0/smoke-session.sh "${2:-}"
' sh "$tmp" "${2:-}"

if [ "${2:-}" = '--contract' ]; then
  node "$root/apps/local/dist/verify-t3.js" "$tmp/fixture"
fi
