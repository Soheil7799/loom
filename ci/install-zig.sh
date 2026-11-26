#!/usr/bin/env bash
# Zig 0.17.1 into $1 (default /opt/zig): loom-gpui's terminal engine, libghostty-vt, is built
# with it (Ubuntu has no 0.17). The official tarball, checked against its published sha256.
# Used by the release workflow and by ci-check.sh, so both build with the same Zig.
set -euo pipefail
dir=${1:-/opt/zig}
version=0.17.1
sha256=3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a
if [ -x "$dir/zig" ] && [ "$("$dir/zig" version)" = "$version" ]; then
    exit 0
fi
tarball=$(mktemp)
curl -sSfL "https://ziglang.org/download/$version/zig-x86_64-linux-$version.tar.xz" -o "$tarball"
echo "$sha256  $tarball" | sha256sum -c --quiet -
mkdir -p "$dir"
tar -xJf "$tarball" -C "$dir" --strip-components=1
rm -f "$tarball"
"$dir/zig" version
