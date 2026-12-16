# Read one macOS deployment target per slice in vtool -show-build output.
# LC_BUILD_VERSION also lists version fields for tools such as the linker.
$1 == "cmd" { command = $2 }
(command == "LC_BUILD_VERSION" && $1 == "minos") ||
(command == "LC_VERSION_MIN_MACOSX" && $1 == "version") {
    if ($2 !~ /^[0-9]+[.][0-9]+([.][0-9]+)?$/) exit 1
    split($2, component, /[.]/)
    key = (component[1] + 0) * 65536 + (component[2] + 0) * 256 + (component[3] + 0)
    if (key > maximum) {
        maximum = key
        value = $2
    }
    count++
    command = ""
}
END {
    if (!value || count != expected) exit 1
    print value
}
