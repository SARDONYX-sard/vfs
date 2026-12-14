# Linux and WSL 2

The native Linux launcher gives a command and its children a merged view of
existing directories using OverlayFS in a private mount namespace. It runs
as your user. GNU/Linux builds include the CLI, a native shared library and
a proxy for launching commands in a named session.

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

## Native C ABI

[usvfs.h](../../include/usvfs.h) declares the 38 exports. Use the target's
C calling convention, 32-bit BOOL results and NUL-terminated UTF-16 paths
(`uint16_t`, including on hosts with 32-bit `wchar_t`). Instance names are
UTF-8. Allocate parameters with `usvfsCreateParameters` and release them
with `usvfsFreeParameters`. See the [C integration test](../../crates/usvfs_compat/tests/linux.c)
for a complete example.

1. Set a nonempty instance name (up to 64 bytes) and call `usvfsCreateVFS`.
   Use `usvfsConnectVFS` in other clients. Processes of either bitness can
   share a session under the same UID and /tmp. Keep a controller connected.
2. Link existing directories and files. Each launch applies the current
   mappings. Keep source files available to the proxy. Skip filters on
   recursive read-only directories require a staged copy. Writable upper
   layers remain live. Changes to the link list apply to future launches.
3. Call `usvfsCreateProcessHooked` or run
   `usvfs_proxy_x64 --instance NAME --executable PATH [args...]`.
   The C command line includes argv[0]. Pass null security attributes,
   startup info and environment, zero inheritance and zero flags. For a
   custom environment pass a double-NUL UTF-16 block with flag 0x400.
4. Wait using `waitpid(info.dwProcessId, ...)`. The two handle fields are null.
   The process list tracks launched children. Free the list from
   `usvfsGetVFSProcessList2` with `free`. Disconnect after waiting so the
   library can remove temporary layers.

The ELF library is for native callers. Windows applications under Wine
still need PE DLLs. Linux uses namespaces at launch. `InitHooks` connects
a parameter block to a session. Attaching to an existing PID, suspended
launch, Win32 handles and minidumps are unavailable. Unsupported process
options and launches matching forced library rules fail with `ENOTSUP`.
Use `errno` for errors. Logs are process-local. Windows crash settings and
process delay have no Linux runtime effect.

## Cross-compilation

CI builds the CLI, proxy and library for each GNU target and compares
dynamic exports with the header. The x86 jobs also compile and run a C
client. Launch tests require user namespaces.

| CPU | Rust target | Debian/Ubuntu build package | Library |
| --- | --- | --- | --- |
| x86-64 | `x86_64-unknown-linux-gnu` | gcc | `usvfs_x64.so` |
| x86 | `i686-unknown-linux-gnu` | gcc-multilib | `usvfs_x86.so` |
| ARMv7 | `armv7-unknown-linux-gnueabihf` | gcc-arm-linux-gnueabihf | `usvfs_arm.so` |
| AArch64 | `aarch64-unknown-linux-gnu` | gcc-aarch64-linux-gnu | `usvfs_aarch64.so` |

On x86-64 with multilib installed and IA32 emulation enabled, run

```sh
rustup target add --toolchain stable i686-unknown-linux-gnu
cargo +stable xtask dist --target x86_64-unknown-linux-gnu --target i686-unknown-linux-gnu
bash crates/usvfs_compat/tests/linux.sh x64
bash crates/usvfs_compat/tests/linux.sh x86
```

This puts `usvfs_proxy_x64`, `usvfs_x64.so`, `usvfs_proxy_x86` and
`usvfs_x86.so` together in `target/dist/`. With multiple targets the CLI
goes in `target/dist/<triple>/usvfs`. Static musl builds produce only the CLI.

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
