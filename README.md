# vfs

A Rust implementation of [usvfs](https://github.com/ModOrganizer2/usvfs)
for mod overlays. It provides a drop-in DLL and proxy for Mod Organizer 2
on Windows and a native OverlayFS launcher on Linux.
Windows and GNU/Linux export the 38 functions in [usvfs.h](include/usvfs.h).
Linux ships native ELF libraries and proxies. See the [Linux ABI notes](docs/dev/linux.md#native-c-abi)
for process handles, flags and Windows-specific limitations.

| Platform | Build, install and test |
| --- | --- |
| Windows x86 and x86-64 | [Windows guide](docs/dev/win.md) · [DLL architecture](docs/architecture.md) |
| Linux x86, x86-64, ARMv7 and AArch64 | [Linux and WSL 2 guide](docs/dev/linux.md) |
| macOS x86-64 and AArch64 | CI builds the portable parts of `vfs`. The runtime is planned. |

## Workspace

The [`vfs` library](crates/vfs/src/) owns the implementation. Applications
use `vfs::Usvfs` for mappings and process launches. The public `arch` and
`os` modules describe the target and expose platform extensions.

| Module | Responsibility |
| --- | --- |
| [session](crates/vfs/src/session.rs) and [link](crates/vfs/src/link.rs) | Shared controller operations and link validation |
| [abi](crates/vfs/src/abi/) | Shared usvfs exports, parameter layout and calling conventions |
| [overlay](crates/vfs/src/overlay/) | Snapshot builder, format and lookups |
| [pal/linux](crates/vfs/src/pal/linux/) | OverlayFS layers and process namespaces |
| [pal/windows](crates/vfs/src/pal/windows/) | Windows client, DLL runtime, hooks and proxy |

The remaining [packages](crates/) provide executable and DLL entry points,
tests, benchmarks and build automation.

Licensed under [GPL-3.0-or-later](LICENSE).
