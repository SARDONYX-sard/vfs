# Linux and WSL 2

The native Linux launcher gives a command and its children a merged view of
existing directories using OverlayFS in a private mount namespace. It runs
as your user. The Windows DLL ABI and injection into running processes are
Windows-only. The Linux distribution contains the `usvfs` executable.
It does not provide usvfs ABI shared libraries or cross-bitness proxies.

Use Rust stable, a kernel with OverlayFS `lowerdir+`
support (Linux 6.8+), and unprivileged user and mount namespaces. In WSL,
keep the game, mods and writable layer on the Linux filesystem (e.g. under
`$HOME`). The upper layer needs extended attributes and a writable parent
on the same filesystem for a temporary work directory.

```sh
cargo +stable xtask dist
cargo +stable test --workspace
target/dist/usvfs --data "$HOME/game/Data" \
  --mod "$HOME/mods/A" --mod "$HOME/mods/B" \
  --overwrite "$HOME/overwrite" -- "$HOME/game/game" --fullscreen
```

* Create all directories first. Later mods take precedence. Use
  `--file SOURCE NAME` to snapshot one file under a single name in the
  current data directory. Repeat `--data` for another disjoint mount.
* The overwrite directory always wins. Changes to existing files copy up
  there and deletions leave OverlayFS whiteouts. Without `--overwrite`,
  changes last for one run. Keep upper directories exclusive to one run
  at a time. Leave the lower layers unchanged while mounted.
* Paths follow Linux case and symlink rules. Paths outside the roots
  remain accessible. Use a foreground
  command that waits for its children. Temporary layers are cleaned up when
  that command exits. A failed mount aborts launch.
* Rust callers import `vfs::{Usvfs, Link, os::linux::UsvfsExt}` and create a session with
  `Usvfs::new()`. Use `link`, `dump` and `run_hooked` for portable code.
  Linux also accepts a native `std::process::Command` through `Usvfs::run`.

## Cross-compilation

CI builds the native x86-64 GNU launcher and three static musl launchers.
The ARM targets are cross-built. Runtime tests cover the x86 family.

| CPU | Rust target | Linker |
| --- | --- | --- |
| x86-64 | `x86_64-unknown-linux-gnu` | System linker |
| x86 | `i686-unknown-linux-musl` | `rust-lld` |
| ARMv7 (32 bit) | `armv7-unknown-linux-musleabihf` | `rust-lld` |
| AArch64 (64 bit) | `aarch64-unknown-linux-musl` | `rust-lld` |

The launcher uses the kernel mount namespace across process architectures.
An x86-64 launcher can start a 32-bit program if the host supports it.
To build and exercise a 32-bit launcher from x86-64 without multilib, use
a kernel with IA32 emulation and the static musl target.

```sh
rustup target add --toolchain stable i686-unknown-linux-musl armv7-unknown-linux-musleabihf aarch64-unknown-linux-musl
export CARGO_TARGET_I686_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_LINKER=rust-lld
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
cargo +stable test -p usvfs --target i686-unknown-linux-musl
cargo +stable xtask dist --target x86_64-unknown-linux-gnu --target i686-unknown-linux-musl \
  --target armv7-unknown-linux-musleabihf --target aarch64-unknown-linux-musl
```

A single target produces `target/dist/usvfs`. When building several targets,
each Linux executable goes into `target/dist/<triple>/usvfs`.

## Implementation

The CLI in `crates/usvfs` parses paths as native OS strings. The Linux
backend in [pal/linux](../../crates/vfs/src/pal/linux/) validates links and stages sparse layers in
`layers.rs`. Before spawning, it allocates mount arguments and temporary
directories in the parent. In `mount.rs` the child enters private user and
mount namespaces, maps the caller's UID and GID and mounts each tree before
exec. Returning to the requested working directory after mounting allows
even a directory supplied only by a mod to be used as the working directory.

The end-to-end tests live in `crates/usvfs/tests/linux.rs`. If launch returns
`EPERM`, check whether the host permits unprivileged namespace creation.
`EINVAL` may indicate an unsupported kernel or upper filesystem.
