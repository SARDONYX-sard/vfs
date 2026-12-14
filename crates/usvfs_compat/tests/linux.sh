#!/usr/bin/env bash
# Run from the workspace root after cargo xtask dist.
set -euo pipefail
cpu=${1:?expected x64, x86, arm or aarch64}
dist=$(realpath "${CARGO_TARGET_DIR:-target}/dist")
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export LC_ALL=C
grep -oE '(InitHooks|usvfs[A-Za-z0-9_]+)\(' include/usvfs.h | tr -d '(' | sort > "$tmp/expected"
test "$(wc -l < "$tmp/expected")" -eq 38
nm -D --defined-only "$dist/usvfs_$cpu.so" | awk '{print $NF}' | sort > "$tmp/actual"
diff -u "$tmp/expected" "$tmp/actual"
test -x "$dist/usvfs_proxy_$cpu"
case "$cpu" in
    x64) cc=(gcc) ;;
    x86) cc=(gcc -m32) ;;
    arm|aarch64) exit 0 ;;
esac
"${cc[@]}" -std=c11 -Wall -Werror -Iinclude crates/usvfs_compat/tests/linux.c \
    -L"$dist" -l:usvfs_"$cpu".so -Wl,-rpath,"$dist" -o "$tmp/client"
cd "$tmp"
if unshare --map-current-user --mount true; then
    ./client "$dist/usvfs_proxy_$cpu"
else
    echo "Namespaces unavailable, skipping child and proxy launch"
    ./client
fi
