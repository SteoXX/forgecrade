#!/bin/sh
# Stage only compiled fixture modules and their local dependencies.
set -eu
export PATH=/usr/bin:/usr/sbin
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
modules="$stage/node_modules"
mkdir -p "$stage/tests" "$modules/@forgecrade"
for name in contracts domain store runtime; do
  mkdir "$modules/@forgecrade/$name"
  cp -R "$root/packages/$name/dist" "$root/packages/$name/package.json" "$modules/@forgecrade/$name/"
done
cp -RL "$root/apps/local/node_modules/zod" "$modules/zod"
for name in plan task service tests/kill-plan tests/durability.test tests/plan.test; do
  cp "$root/apps/local/dist/$name.js" "$stage/$name.js"
done
printf '%s\n' '{"type":"module"}' > "$stage/package.json"

timeout 180 unshare --user --map-root-user --net \
  bwrap --share-net --unshare-pid --die-with-parent --cap-drop ALL \
    --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/bin /bin \
    --ro-bind "$stage" /fixture --tmpfs /tmp --dev /dev --proc /proc --clearenv \
    --setenv HOME /tmp --setenv PATH /usr/bin:/usr/sbin --chdir /fixture \
    /bin/sh -ec '
      test -z "$(ip -o link show up)"
      test ! -e /home
      test ! -w /fixture
      node --test tests/plan.test.js tests/durability.test.js
    '
