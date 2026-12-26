# vfs

A fast, drop-in replacement for [usvfs](https://github.com/ModOrganizer2/usvfs),
the virtual file system used by Mod Organizer 2, written in Rust.

It exports the same `usvfs*` API (compatible with usvfs 0.5.7.x), so MO2 uses
it without changes. Internally every hooked file operation is a single hash
lookup in an immutable, shared-memory snapshot of the mod overlay: no locks,
no allocations, and no per-mod cost.

How it works: [docs/architecture.md](docs/architecture.md).

## Benchmark

50 mods × 200 files, release build, per operation:

| operation | vfs | usvfs 0.5.7.2 | no VFS |
| --- | --- | --- | --- |
| metadata | 56.8 µs | 131.5 µs | 54.6 µs |
| missing file | 31.2 µs | 84.9 µs | 34.5 µs |
| open + read | 87.4 µs | 168.3 µs | 121.0 µs |
| enumerate directory | 3.6 ms | 32.3 ms | 3.3 ms |
| link all mods | 27 ms | 84 ms | – |

Run it yourself with `cargo run --release -p vfs_harness --bin vfs_bench`.

## Requirements

* Windows 10 or 11 (x64). No optional Windows feature is needed.
* Mod Organizer 2 built against usvfs 0.5.x.

The binaries link the MSVC runtime statically, so no Visual C++
redistributable is required.

## Install

1. Download `vfs-<version>.zip` from the releases page.
2. Close MO2 and back up these files in the MO2 directory:
   `usvfs_x64.dll`, `usvfs_x86.dll`, `usvfs_proxy_x64.exe`,
   `usvfs_proxy_x86.exe`.
3. Copy the four files from the zip over them.

To uninstall, restore the backup.

All four files are needed: the proxies inject the DLL of the other bitness
when a 64-bit process starts a 32-bit one or vice versa.

## Build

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

### More than usvfs

`LINKFLAG_COPYONWRITE` (`0x10000000`) on the create target keeps the files of
the mods as they are: a program that changes one changes a copy in the create
target. Copies that nobody changed are removed when the session ends.
`vfsSupportedLinkFlags()` tells a mod manager whether the DLL has it.
MO2 does not use it. See
[docs/architecture.md](docs/architecture.md#78-copy-on-write).

## Test

```sh
cargo test --workspace
```

This includes end-to-end tests that hook a real process. One of them compares
some hundred Win32 calls below a virtual directory with the same calls below a
real one. `VFS_E2E_DLL=<path of a usvfs_x64.dll>` runs it with another DLL, such as
the one of usvfs.

## Limitations

No ProjFS backend (the hook backend implements the whole usvfs API), and the
C++-only exports of the stock DLL are not provided (MO2 does not use them),
but for `usvfs::hook_GetModuleFileNameW`, which Skyrim Together hooks.
See [docs/architecture.md](docs/architecture.md#10-not-implemented) for the
remaining edge cases.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
