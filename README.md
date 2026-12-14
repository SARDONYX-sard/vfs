# vfs

A fast, drop-in replacement for [usvfs](https://github.com/ModOrganizer2/usvfs),
the virtual file system used by Mod Organizer 2, written in Rust.

On Windows it exports the same `usvfs*` API (compatible with usvfs 0.5.7.x), so MO2 uses
it without changes. Internally every hooked file operation is a single hash
lookup in an immutable, shared-memory snapshot of the mod overlay: no locks,
no allocations, and no per-mod cost.

How it works: [docs/architecture.md](docs/architecture.md).

## Linux and WSL 2

The native Linux launcher gives a command and its children a merged view of
existing directories using OverlayFS in a private mount namespace. It runs
as your user. The Windows DLL ABI and injection into running processes are
Windows-only.

Use Rust stable, x86_64 GNU/Linux, a kernel with OverlayFS `lowerdir+`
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
* Paths follow Linux case and symlink rules. This is a filesystem view,
  not a sandbox. Paths outside the roots remain accessible. Use a foreground
  command that waits for its children. Temporary layers are cleaned up when
  that command exits. A failed mount aborts launch.
* Rust callers can use `usvfs_x64::linux::{Usvfs, Link}` from
  `usvfs_compat` and pass a `std::process::Command` to `Usvfs::run`.

## Windows benchmark

50 mods × 200 files, release build, per operation:

| operation | vfs | usvfs 0.5.7.2 | no VFS |
| --- | --- | --- | --- |
| metadata | 56.8 µs | 131.5 µs | 54.6 µs |
| missing file | 31.2 µs | 84.9 µs | 34.5 µs |
| open + read | 87.4 µs | 168.3 µs | 121.0 µs |
| enumerate directory | 3.6 ms | 32.3 ms | 3.3 ms |
| link all mods | 27 ms | 84 ms | – |

Run it yourself with `cargo run --release -p vfs_harness --bin vfs_bench`.

## Windows requirements

* Windows 10 or 11 (x64). No optional Windows feature is needed.
* Mod Organizer 2 built against usvfs 0.5.x.

The binaries link the MSVC runtime statically, so no Visual C++
redistributable is required.

## Windows install

1. Download `vfs-<version>.zip` from the releases page.
2. Close MO2 and back up these files in the MO2 directory:
   `usvfs_x64.dll`, `usvfs_x86.dll`, `usvfs_proxy_x64.exe`,
   `usvfs_proxy_x86.exe`.
3. Copy the four files from the zip over them.

To uninstall, restore the backup.

All four files are needed: the proxies inject the DLL of the other bitness
when a 64-bit process starts a 32-bit one or vice versa.

## Windows build

```sh
cargo xtask dist
```

This builds both architectures in release mode (the targets come from
`rust-toolchain.toml`) and collects `usvfs_x64.dll`, `usvfs_x86.dll`,
`usvfs_proxy_x64.exe` and `usvfs_proxy_x86.exe` in `target/dist` (PDBs in
`target/dist/pdb`). `--target <triple>` builds a single architecture.

### Releasing

```sh
cargo xtask release patch          # or minor, major, or an exact 0.2.0
git push --atomic origin HEAD 0.1.1
```

`release` sets the workspace version, refreshes `Cargo.lock`, commits
`chore(release): X.Y.Z` and creates the tag `X.Y.Z`; pushing the tag runs the
release workflow. Pass `--push` to push right away, or `--dry-run` to only
print the new version. Releasing the current version (e.g. the first `0.1.0`)
only creates the tag.

### Features

| feature | default | description |
| --- | --- | --- |
| `log` | yes | Log through the `log` crate into the shared ring that MO2 reads with `usvfsGetLogMessages`. Build with `--no-default-features` to compile every log statement away. |

## Test

```sh
cargo test --workspace
```

This includes an end-to-end test that hooks a real process.

## Limitations

No ProjFS backend (the hook backend implements the whole usvfs API), and the
C++-only exports of the stock DLL are not provided (MO2 does not use them).
See [docs/architecture.md](docs/architecture.md#10-not-implemented) for the
remaining edge cases.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
