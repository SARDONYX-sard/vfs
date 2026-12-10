#!/usr/bin/env bash
# Copy the release outputs of one target into a staging dir under the names
# MO2 expects: usvfs_x64.dll / usvfs_x86.dll, usvfs_proxy_x64.exe / usvfs_proxy_x86.exe.
# The crates always produce the *_x64 names; i686 output is renamed here.
#
# usage: stage.sh <target-triple> <out-dir>
set -euo pipefail
target="$1"
out="$2"
case "$target" in
  x86_64-*) arch=x64 ;;
  i686-*) arch=x86 ;;
  *) echo "unsupported target: $target" >&2; exit 1 ;;
esac
src="target/$target/release"
mkdir -p "$out/bin" "$out/pdb"
cp "$src/usvfs_x64.dll"       "$out/bin/usvfs_$arch.dll"
cp "$src/usvfs_proxy_x64.exe" "$out/bin/usvfs_proxy_$arch.exe"
cp "$src/usvfs_x64.pdb"       "$out/pdb/usvfs_$arch.pdb"
cp "$src/usvfs_proxy_x64.pdb" "$out/pdb/usvfs_proxy_$arch.pdb"
