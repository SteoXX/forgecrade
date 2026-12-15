#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "$0")" && pwd)
minimum_os() {
    awk -v expected="$1" -f "$root/minimum-os.awk"
}

# Native arm64 and Intel outputs exercise different Mach-O load commands.
modern='Load command 9
      cmd LC_BUILD_VERSION
  cmdsize 32
 platform MACOS
    minos 11.0
      sdk 15.5
   ntools 1
     tool LD
  version 1167.5'
legacy='Load command 9
      cmd LC_VERSION_MIN_MACOSX
  cmdsize 16
  version 10.12
      sdk 15.5'
[[ $(minimum_os 1 <<<"$modern") == 11.0 ]]
[[ $(minimum_os 1 <<<"$legacy") == 10.12 ]]
[[ $(printf '%s\n' "$modern" "$legacy" "${modern/11.0/11.0.1}" | minimum_os 3) == 11.0.1 ]]
[[ $(printf '%s\n' "$legacy" "${legacy/10.12/10.9}" | minimum_os 2) == 10.12 ]]
if minimum_os 2 <<<"$modern" || minimum_os 1 <<<"${modern/minos/other}" ||
    minimum_os 1 <<<"${legacy/10.12/bad}"; then
    printf 'Accepted missing or invalid macOS deployment target\n' >&2
    exit 1
fi
