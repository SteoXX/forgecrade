#!/usr/bin/env bash
# Package the native build and its maintenance tools using the host's Debian metadata.
set -euo pipefail
export LC_ALL=C

if [[ $# != 3 || ! $2 =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z]+([.-][0-9A-Za-z]+)*)?$ ]]; then
    printf 'Usage: %s <forgecrade-binary> <version> <output-directory>\n' "$0" >&2
    exit 2
fi
root=$(cd -- "$(dirname -- "$0")/../.." && pwd)
binary=$(realpath -- "$1")
binary_directory=$(dirname -- "$binary")
tool_names=(forgecrade-preview forgecrade-maintenance forgecrade-t3-sidecar forgecrade-t3-check forgecrade-coda forgecrade-pilot forgecrade-observer)
version=$2
output=$(realpath -m -- "$3")
# Debian sorts a tilde before the corresponding final release.
debian_version=${version/-/\~}

stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
pkg=$stage/forgecrade
doc=$pkg/usr/share/doc/forgecrade
stage_executable() {
    local source=$1 name=$2
    if [[ ! -x $source ]]; then
        printf 'Missing executable %s in the release build directory\n' "$name" >&2
        exit 1
    fi
    if ! readelf -h "$source" | awk '/Machine:.*X86-64/ { found = 1 } END { exit !found }'; then
        printf 'Expected a native x86-64 executable for %s\n' "$name" >&2
        exit 1
    fi
    install -Dm755 "$source" "$pkg/usr/bin/$name"
}

stage_executable "$binary" forgecrade
for tool in "${tool_names[@]}"; do
    stage_executable "$binary_directory/$tool" "$tool"
done
package_files=( "$pkg/usr/bin/forgecrade" )
for tool in "${tool_names[@]}"; do
    package_files+=( "$pkg/usr/bin/$tool" )
done
install -Dm644 "$root/assets/mark.svg" "$pkg/usr/share/icons/hicolor/scalable/apps/forgecrade.svg"
install -Dm644 "$root/packaging/linux/forgecrade.desktop" "$pkg/usr/share/applications/forgecrade.desktop"
desktop-file-validate "$pkg/usr/share/applications/forgecrade.desktop"
install -d "$doc/licenses/legacy" "$pkg/DEBIAN"
cp -R "$root/assets/licenses/." "$doc/licenses/legacy/"
if [[ -d $root/apps/desktop/assets/licenses ]]; then
    install -d "$doc/licenses/desktop"
    cp -R "$root/apps/desktop/assets/licenses/." "$doc/licenses/desktop/"
fi

# dpkg-shlibdeps reads the host's symbols files to preserve the minimum native
# library versions required by the actual binaries.
mkdir -p "$stage/debian"
cat > "$stage/debian/control" <<'CONTROL'
Source: forgecrade
Section: devel
Priority: optional
Maintainer: ForgeCrade contributors

Package: forgecrade
Architecture: amd64
Description: Desktop console for local software workflows
CONTROL
dependency_record=$(cd -- "$stage" &&
    dpkg-shlibdeps -O "${package_files[@]}")
dependencies=${dependency_record#shlibs:Depends=}
if [[ $dependencies == "$dependency_record" || -z $dependencies || $dependencies == *$'\n'* ]]; then
    printf 'Failed to resolve native package dependencies\n' >&2
    exit 1
fi

cat > "$pkg/DEBIAN/control" <<CONTROL
Package: forgecrade
Version: $debian_version
Architecture: amd64
Section: devel
Priority: optional
Maintainer: ForgeCrade contributors
Homepage: https://github.com/SteoXX/forgecrade
Depends: $dependencies
Recommends: git
Suggests: bubblewrap, nodejs
Description: Desktop console for local software workflows
 Native desktop application, preview maintenance, and offline fixture tools.
CONTROL
install -d "$output"
artifact=$output/forgecrade-$version-linux-x86_64.deb
dpkg-deb --build --root-owner-group "$pkg" "$artifact"
dpkg-deb --control "$artifact" "$stage/check-control"
dpkg-deb --extract "$artifact" "$stage/check"
[[ $(dpkg-deb --field "$artifact" Architecture) == amd64 ]]
cmp -- "$binary" "$stage/check/usr/bin/forgecrade"
for tool in "${tool_names[@]}"; do
    cmp -- "$binary_directory/$tool" "$stage/check/usr/bin/$tool"
done
cmp -- "$root/assets/mark.svg" "$stage/check/usr/share/icons/hicolor/scalable/apps/forgecrade.svg"
diff -r -- "$doc/licenses" "$stage/check/usr/share/doc/forgecrade/licenses"
(cd -- "$output" && sha256sum -- "$(basename -- "$artifact")" > "$(basename -- "$artifact").sha256")
