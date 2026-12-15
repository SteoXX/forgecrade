#!/usr/bin/env bash
# Run with xvfb-run on a build host with the package dependencies installed.
set -euo pipefail
if [[ $# != 1 ]]; then
    printf 'Usage: %s <forgecrade.deb>\n' "$0" >&2
    exit 2
fi

test_root=$(mktemp -d)
app_pid=
trap '
    if [[ -n $app_pid ]]; then
        kill "$app_pid" 2>/dev/null || true
        wait "$app_pid" 2>/dev/null || true
    fi
    rm -rf -- "$test_root"
' EXIT
dpkg-deb --extract "$1" "$test_root/pkg"
export XDG_DATA_HOME=$test_root/data
export XDG_CONFIG_HOME=$test_root/config
export XDG_CACHE_HOME=$test_root/cache
export GDK_BACKEND=x11
install -dm700 "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME"
cd -- "$test_root"
./pkg/usr/bin/forgecrade > forgecrade.log 2>&1 &
app_pid=$!

# Observe a mapped native window owned by the process. This tests startup only.
for ((attempt = 0; attempt < 120; attempt++)); do
    if ! kill -0 "$app_pid" 2>/dev/null; then
        printf 'ForgeCrade exited before its desktop window opened\n' >&2
        cat -- forgecrade.log >&2
        exit 1
    fi
    # In xdotool --all combines title and process predicates with AND.
    if xdotool search --all --onlyvisible --pid "$app_pid" --name '^Forge[Cc]rade$' >/dev/null 2>&1; then
        printf 'ForgeCrade native X11 window mapped from the package\n'
        exit 0
    fi
    sleep 0.25
done

printf 'Timed out waiting for the ForgeCrade desktop window\n' >&2
cat -- forgecrade.log >&2
exit 1
