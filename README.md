# vfs

A Rust implementation of [usvfs](https://github.com/ModOrganizer2/usvfs)
for mod overlays. It provides a drop-in DLL and proxy for Mod Organizer 2
on Windows and a native OverlayFS launcher on Linux.

| Platform | Build, install and test |
| --- | --- |
| Windows x86 and x86-64 | [Windows guide](docs/dev/win.md) · [DLL architecture](docs/architecture.md) |
| Linux x86, x86-64, ARMv7 and AArch64 | [Linux and WSL 2 guide](docs/dev/linux.md) |
| macOS x86-64 and AArch64 | CI builds portable crates only. The runtime is planned. |

## Workspace

All packages live under [crates/](crates/).

| Area | Packages |
| --- | --- |
| [Cross-platform controller](crates/vfs/src/session.rs) and [platform implementations](crates/vfs/src/pal/) | `vfs` |
| Link requests, flags, CPU and OS definitions | `vfs_api` |
| Snapshots and UTF-16 path handling | `vfs_core`, `vfs_path` |
| Windows DLL, cross-bitness proxy and hooks | `usvfs_compat`, `usvfs_proxy`, `vfs_win`, `vfs_hook` |
| Native launcher | `usvfs` |
| Tests, benchmarks and builds | `vfs_probe`, `vfs_harness`, `xtask` |

Licensed under [GPL-3.0-or-later](LICENSE).
