#!/usr/bin/env bash
# Bundle native executables and licenses in an app bundle and a compressed disk image.
set -euo pipefail

if [[ $# != 4 || ! $2 =~ ^([0-9]+\.[0-9]+\.[0-9]+)(-[0-9A-Za-z]+([.-][0-9A-Za-z]+)*)?$ ]]; then
    printf 'Usage: %s <forgecrade-binary> <version> <arm64|x86_64|universal> <output-directory>\n' "$0" >&2
    exit 2
fi
version=$2
marketing_version=${BASH_REMATCH[1]}
arch=$3
root=$(cd -- "$(dirname -- "$0")/../.." && pwd)
binary=$(cd -- "$(dirname -- "$1")" && pwd)/$(basename -- "$1")
binary_directory=$(dirname -- "$binary")
preview=$binary_directory/forgecrade-preview
maintenance=$binary_directory/forgecrade-maintenance
mkdir -p -- "$4"
output=$(cd -- "$4" && pwd)
[[ -x $binary && -x $preview && -x $maintenance ]]

for executable in "$binary" "$preview" "$maintenance"; do
    case "$arch" in
        arm64|x86_64) [[ $(lipo -archs "$executable") == "$arch" ]] ;;
        universal) lipo -verify_arch x86_64 arm64 "$executable" ;;
        *) printf 'Unsupported macOS architecture\n' >&2; exit 2 ;;
    esac
done

stage=$(mktemp -d)
mountpoint=$stage/mounted
attached=no
cleanup() {
    if [[ $attached == yes ]] && ! hdiutil detach "$mountpoint" -quiet; then
        return 1
    fi
    rm -rf -- "$stage"
}
trap cleanup EXIT
volume=$stage/volume
bundle=$volume/ForgeCrade.app
resources=$bundle/Contents/Resources
install -d "$bundle/Contents/MacOS" "$resources/licenses/legacy" "$mountpoint"
install -m755 "$binary" "$bundle/Contents/MacOS/forgecrade"
install -m755 "$preview" "$bundle/Contents/MacOS/forgecrade-preview"
install -m755 "$maintenance" "$bundle/Contents/MacOS/forgecrade-maintenance"
install -m644 "$root/packaging/macos/ForgeCrade.icns" "$resources/ForgeCrade.icns"
cp -R "$root/assets/licenses/." "$resources/licenses/legacy/"
if [[ -d $root/apps/desktop/assets/licenses ]]; then
    install -d "$resources/licenses/desktop"
    cp -R "$root/apps/desktop/assets/licenses/." "$resources/licenses/desktop/"
fi

# Keep the minimum OS aligned with the actual deployment target. For a merged
# bundle, record the largest minimum across the three executables and slices.
minimum_os=$(
    {
        xcrun vtool -show-build "$binary" &&
        xcrun vtool -show-build "$preview" &&
        xcrun vtool -show-build "$maintenance"
    } |
        awk '
            $1 == "minos" || $1 == "version" {
                if ($2 !~ /^[0-9]+(\.[0-9]+)+$/) next
                split($2, component, ".")
                key = (component[1] + 0) * 1000000 + (component[2] + 0) * 1000 + (component[3] + 0)
                if (key > maximum) {
                    maximum = key
                    value = $2
                }
            }
            END {
                if (value) print value
                else exit 1
            }'
)
cat > "$bundle/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>it</string>
  <key>CFBundleDisplayName</key><string>ForgeCrade</string>
  <key>CFBundleExecutable</key><string>forgecrade</string>
  <key>CFBundleIconFile</key><string>ForgeCrade.icns</string>
  <key>CFBundleIdentifier</key><string>io.forgecrade.desktop</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>ForgeCrade</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$marketing_version</string>
  <key>CFBundleVersion</key><string>$marketing_version</string>
  <key>ForgeCradeVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>$minimum_os</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
plutil -lint "$bundle/Contents/Info.plist"

base=forgecrade-$version-macos-$arch
zip=$output/$base.app.zip
image=$output/$base.dmg
ditto -c -k --sequesterRsrc --keepParent "$bundle" "$zip"
ditto -x -k "$zip" "$stage/zip-check"
verify_bundle() {
    local installed=$1
    diff -r -- "$bundle" "$installed"
    [[ -x $installed/Contents/MacOS/forgecrade && -x $installed/Contents/MacOS/forgecrade-preview &&
        -x $installed/Contents/MacOS/forgecrade-maintenance ]]
}
verify_bundle "$stage/zip-check/ForgeCrade.app"
ln -s /Applications "$volume/Applications"
hdiutil create -quiet -ov -format UDZO -fs HFS+ -volname ForgeCrade -srcfolder "$volume" "$image"
hdiutil verify -quiet "$image"
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mountpoint" "$image"
attached=yes
verify_bundle "$mountpoint/ForgeCrade.app"
hdiutil detach -quiet "$mountpoint"
attached=no
(
    cd -- "$output"
    shasum -a 256 "$(basename -- "$zip")" "$(basename -- "$image")" > "$base.sha256"
)
