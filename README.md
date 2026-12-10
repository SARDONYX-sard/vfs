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
rustup target add x86_64-pc-windows-msvc i686-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc -p usvfs_compat -p usvfs_proxy
cargo build --release --target i686-pc-windows-msvc   -p usvfs_compat -p usvfs_proxy
```

Both targets produce `usvfs_x64.dll` and `usvfs_proxy_x64.exe`; rename the
i686 outputs to `usvfs_x86.dll` and `usvfs_proxy_x86.exe`
(`.github/scripts/stage.sh` does this).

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

Not implemented yet: hiding files deleted from a mod (whiteout), path
translation in `NtQueryInformationFile`/`NtQueryObject`, changing the current
directory into a virtual-only directory, crash dumps, and the legacy
unprefixed exports. See [docs/architecture.md](docs/architecture.md#9-not-implemented-yet).

## License

GPL-3.0-or-later.
