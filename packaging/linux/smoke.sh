#!/usr/bin/env bash
# Run with xvfb-run on a build host with the package dependencies installed.
set -euo pipefail
if [[ $# != 1 ]]; then
    printf 'Usage: %s <forgecrade.deb>\n' "$0" >&2
    exit 2
fi

test_root=$(mktemp -d)
app_pid=
cleanup() {
    if [[ -n $app_pid ]]; then
        kill "$app_pid" 2>/dev/null || true
        wait "$app_pid" 2>/dev/null || true
    fi
    # WebKit's out-of-process helpers may finish a cache write after the
    # foreground PID exits. Give them a bounded interval to terminate, then
    # require the entire private profile to have been removed.
    cd /
    for ((attempt = 0; attempt < 20; attempt++)); do
        sleep 0.1
        if rm -rf -- "$test_root" 2>/dev/null; then
            sleep 0.1
            if [[ ! -e $test_root ]]; then
                return 0
            fi
        fi
    done
    printf 'Failed to remove the isolated desktop profile after shutdown\n' >&2
    return 1
}
trap cleanup EXIT
dpkg-deb --extract "$1" "$test_root/pkg"
unset FORGECRADE_DATA_DIR
export HOME=$test_root/home
export XDG_DATA_HOME=$test_root/data
export XDG_CONFIG_HOME=$test_root/config
export XDG_CACHE_HOME=$test_root/cache
export GDK_BACKEND=x11
install -dm700 "$HOME" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME"
cd -- "$test_root"
./pkg/usr/bin/forgecrade > forgecrade.log 2>&1 &
app_pid=$!

# A mapped shell alone may still display an error. Require a private journal too.
for ((attempt = 0; attempt < 120; attempt++)); do
    if ! kill -0 "$app_pid" 2>/dev/null; then
        printf 'ForgeCrade exited before its desktop window opened\n' >&2
        exit 1
    fi
    # In xdotool --all combines title and process predicates with AND.
    if [[ -s "$XDG_DATA_HOME/forgecrade/state/forgecrade.sqlite" ]] &&
       xdotool search --all --onlyvisible --pid "$app_pid" --name '^Forge[Cc]rade$' >/dev/null 2>&1; then
        printf 'ForgeCrade opened the private journal and mapped the packaged X11 window\n'
        exit 0
    fi
    sleep 0.25
done

printf 'Timed out waiting for the ForgeCrade desktop window\n' >&2
exit 1
