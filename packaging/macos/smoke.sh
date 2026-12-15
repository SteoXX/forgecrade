#!/usr/bin/env bash
# Verify packaged launch on a disposable macOS runner. WKWebView uses its
# own default system data store on this platform.
set -euo pipefail

if [[ $# != 1 || ${RUNNER_ENVIRONMENT:-} != github-hosted ]]; then
    printf 'Usage on a disposable GitHub runner: %s <forgecrade.app.zip>\n' "$0" >&2
    exit 2
fi
root=$(cd -- "$(dirname -- "$0")" && pwd)
scratch=$(mktemp -d)
app_pid=
trap '
    if [[ -n $app_pid ]]; then
        kill "$app_pid" 2>/dev/null || true
        wait "$app_pid" 2>/dev/null || true
    fi
    rm -rf -- "$scratch"
' EXIT

ditto -x -k "$1" "$scratch"
# Executing Contents/MacOS directly bypasses Launch Services' minimum OS check.
minimum=$(plutil -extract LSMinimumSystemVersion raw -o - "$scratch/ForgeCrade.app/Contents/Info.plist")
host=$(sw_vers -productVersion)
if ! awk -v minimum="$minimum" -v host="$host" 'BEGIN {
    split(minimum, required, /[.]/)
    split(host, actual, /[.]/)
    for (i = 1; i <= 3; i++) {
        if (required[i]+0 > actual[i]+0) exit 1
        if (required[i]+0 < actual[i]+0) exit 0
    }
}' </dev/null; then
    printf 'Bundle minimum macOS %s exceeds test host %s\n' "$minimum" "$host" >&2
    exit 1
fi
printf 'Packaged minimum macOS %s verified on %s\n' "$minimum" "$host"
xcrun swiftc -o "$scratch/window" "$root/window.swift"
install -dm700 "$scratch/state" "$scratch/temp"
cd -- "$scratch"
# Strip workflow tokens and user environment from the real packaged process.
env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LANG=en_US.UTF-8 \
    TMPDIR="$scratch/temp" FORGECRADE_DATA_DIR="$scratch/state" \
    "$scratch/ForgeCrade.app/Contents/MacOS/forgecrade" > "$scratch/launch.log" 2>&1 &
app_pid=$!
database=$scratch/state/forgecrade.sqlite
for ((attempt = 0; attempt < 120; attempt++)); do
    if ! kill -0 "$app_pid" 2>/dev/null; then
        printf 'The packaged app exited before initialization\n' >&2
        exit 1
    fi
    if [[ -f $database ]] &&
        [[ $(/usr/bin/sqlite3 -batch -readonly "$database" \
            "SELECT count(*) FROM sqlite_master WHERE name='project_registry' AND type='table';" \
            2>/dev/null) == 1 ]] &&
        "$scratch/window" "$app_pid"; then
        printf 'Read the live project registry in the isolated SQLite journal\n'
        exit 0
    fi
    sleep 0.25
done

printf 'The packaged app did not create an initialized SQLite registry and a visible window within 30 seconds\n' >&2
exit 1
