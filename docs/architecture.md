# How vfs works

This document explains the runtime logic of vfs: what happens between MO2
calling `usvfsVirtualLinkDirectoryStatic` and a game reading a mod file.

## 1. Big picture

```text
 MO2 (controller process)                       hooked processes (game, tools, ...)
 ───────────────────────                        ───────────────────────────────────
 usvfs_x64.dll                                  usvfs_x64.dll / usvfs_x86.dll
   usvfsVirtualLink*  ─► OverlayBuilder           InitHooks ─► install detours
   (debounced 50 ms)  ─► build snapshot                         map control block
                      ─► publish generation N                   map snapshot gen N
                                                               ▲
          Local\vfs_<instance>      (control block: generation, params, pids)
          Local\vfs_<instance>_gN   (immutable snapshot of generation N)
          Local\vfs_log             (log ring, `log` feature only)
```

The controller owns the mutable state (the list of links). Everything a
hooked process sees is an **immutable snapshot**: a single flat blob in shared
memory that is built once and never changed. A file operation in a hooked
process does one hash lookup in that blob and either passes the call through
untouched or rewrites the path and calls the original NT function.

There are no locks and no allocations on the hot path, and the cost of a
lookup does not grow with the number of mods.

## 2. Crates

| crate          | role                                                                                                                                      |
| -------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| `vfs_path`     | UTF-16 path primitives: DOS/NT normalization, case folding (`fold_unit`, BMP upcase table), `PathHasher`, wildcard matching (`*?<>"`).    |
| `vfs_core`     | The overlay tree: `OverlayBuilder` (mutable, controller side) and `Snapshot` (read-only view over the serialized format). OS independent. |
| `vfs_hook`     | Inline hooking for x86/x64: 5-byte `jmp` + relocated prologue (iced-x86).                                                                 |
| `vfs_win`      | Thin, sound Windows wrappers: NT strings/attributes with lifetimes, shared memory mappings, process helpers, code injection.              |
| `usvfs_compat` | The usvfs-compatible DLL (`usvfs_x64.dll` / `usvfs_x86.dll`): exported API, controller, shared state, hooks.                              |
| `usvfs_proxy`  | `usvfs_proxy_x64.exe` / `usvfs_proxy_x86.exe`: injects into a process of the other bitness.                                               |
| `tools/*`      | `vfs_probe` (test client), `vfs_harness` (E2E tests and `vfs_bench`).                                                                     |

## 3. Paths

Every path is handled as UTF-16 (`u16` slices); no conversion to UTF-8 ever
happens on the hot path.

1. **Normalize.** NT paths from `OBJECT_ATTRIBUTES` (`\??\C:\x`,
   `\??\UNC\srv\share`, handle-relative names) and DOS paths are turned into a
   canonical form: drive letter or UNC root, `\` separators, `.`/`..`
   resolved, no trailing separator. A relative `RootDirectory` handle that is
   the process current directory is resolved from the PEB without a syscall.
2. **Fold.** Each code unit is upper-cased with a table equivalent to the NTFS
   upcase table for the BMP, so `Data\Textures` and `DATA\textures` are the
   same key.
3. **Hash.** `PathHasher` (FNV-1a over folded units, finished with `fmix64`)
   produces the 64-bit key used by the snapshot hash table.

Scratch buffers for these steps are thread-local and reused, so a lookup
allocates nothing.

## 4. The overlay tree

### 4.1 Building (controller)

`OverlayBuilder` is an ordinary tree of virtual nodes:

- `link_file(src, dst)` creates the nodes along `dst` and points the leaf at
  `src`.
- `link_dir(src, dst, flags)` walks `src` recursively (when
  `LINKFLAG_RECURSIVE`) and links every entry below `dst`.
- **Priority:** MO2 links mods from lowest to highest priority. A later link to
  the same virtual path replaces the source, so the last (highest priority) mod
  wins. The display casing of a name is the one of the _first_ link, which
  keeps names stable while priorities change.
- `LINKFLAG_CREATETARGET` marks a directory as the place where newly created
  files go (MO2's overwrite folder); see section 7.
- `LINKFLAG_FAILIFEXISTS`, `LINKFLAG_FAILIFSKIPPED` and the skip rules
  (`usvfsAddSkipFileSuffix`, `usvfsAddSkipDirectory`) are applied while
  linking, never on the hot path.

`usvfsVirtualLink*` only mutate the builder. A publisher thread waits until
there were no changes for 50 ms (MO2 issues thousands of link calls in a row)
and then builds and publishes one snapshot.

### 4.2 Snapshot format (`vfs_core::format`)

One contiguous blob:

```text
Header (72 B)  magic, version, counts, offsets
RawNode[]      88 B each, breadth-first order
buckets[]      open-addressing hash table: path hash -> node index
inverse[]      source path hash -> node index (for .exe/.dll only)
strings        interned UTF-16 names and source paths
```

Each `RawNode` stores the path hash, its name and source (`StrRef` into the
string table), parent, first child and child count, flags, the create target,
and cached metadata (attributes, size, timestamps).

- **Children are contiguous and sorted** by folded name because nodes are laid
  out breadth-first. A directory listing is a slice; finding a child is a
  binary search.
- **Source compression:** when a node's source is its parent's source plus its
  own name (the normal case inside a linked mod directory), the source is not
  stored (`SOURCE_DERIVED`) and is rebuilt on demand. This keeps snapshots of
  large setups small.
- **Validation once:** `Snapshot::from_bytes` checks every offset and index a
  single time when a process maps a new generation. Lookups afterwards use
  `from_validated` and do no bounds checks against untrusted data.

### 4.3 Lookup

`Snapshot::lookup(folded_path)` hashes the path, probes the bucket table and
compares the stored path by walking parent links. `deepest(path)` returns the
deepest existing virtual ancestor of a path; it is used for creates and for
paths below a virtual directory that do not exist themselves.

## 5. Shared state and generations

`Local\vfs_<instance>` (control block):

- `generation: AtomicU64`: the current snapshot generation.
- the usvfs parameters (log level, debug mode, crash dump settings, process
  delay) behind a seqlock,
- the shared configuration (executable blacklist, forced libraries),
- the list of hooked process ids (`usvfsGetVFSProcessList`).

Publishing generation `N`:

1. build the blob and copy it into a new section `Local\vfs_<instance>_gN`,
2. store `N` into `generation` (release).

A hooked process checks `generation` (one acquire load) on every hooked call.
When it changed, it maps the new section and swaps it into an `ArcSwap`. The
previous mapping stays alive while any thread still uses it, so a snapshot can
never be torn or freed under a reader. A generation section disappears once
the controller and every process that mapped it have dropped it.

## 6. Getting into a process

### 6.1 Same bitness

`usvfsCreateProcessHooked` and the hooked `CreateProcessInternalW` create the
child suspended and inject before it runs:

1. Allocate memory in the child, write the DLL path, the `usvfsParameters`
   and a small stub (assembled with iced-x86).
2. Point the suspended main thread's instruction pointer at the stub.
3. The stub saves all registers, calls `LoadLibraryW(dll)`,
   `GetProcAddress("InitHooks")`, `InitHooks(params, size)`, restores the
   registers and jumps back to the original entry point.
4. Resume the thread (unless the caller asked for `CREATE_SUSPENDED`).

`InitHooks` maps the shared state, installs the detours, registers the pid and
loads the libraries configured with `usvfsForceLoadLibrary`.

Blacklisted executables (`usvfsBlacklistExecutable`) are started without
injection.

### 6.2 Other bitness

A 64-bit process cannot run a 32-bit stub. It starts
`usvfs_proxy_x86.exe --instance <name> --pid <pid> --tid <tid>`, which does the
same injection with `usvfs_x86.dll`. The x86 build uses
`usvfs_proxy_x64.exe` for the opposite direction. That is why a release ships
all four binaries.

## 7. Hooks

Installed with `vfs_hook::InlineHook` into `ntdll.dll` and `kernelbase.dll`:

| function                                                                         | what the detour does                                                                                        |
| -------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| `NtCreateFile`, `NtOpenFile`                                                     | redirect the path to its source; redirect creates to the create target; register opened virtual directories |
| `NtQueryAttributesFile`, `NtQueryFullAttributesFile`, `NtQueryInformationByName` | redirect the path                                                                                           |
| `NtQueryDirectoryFile`, `NtQueryDirectoryFileEx`                                 | answer from the merged listing for registered directory handles                                             |
| `NtClose`                                                                        | forget a registered directory handle                                                                        |
| `CreateProcessInternalW`                                                         | inject into the child (section 6)                                                                           |
| `GetModuleFileNameW`                                                             | map a module loaded from a mod back to its virtual path (inverse table)                                     |

Every detour has the same shape:

```text
guard = HookGuard::enter()   nested call from our own code -> call original
catch_unwind(implementation) panic -> call original
```

The reentrancy guard is thread-local: when vfs itself opens a file (for
example while building a directory listing) the call goes straight to the
original function.

### 7.1 Opening a file

1. Normalize, fold and hash the requested path.
2. `lookup` in the snapshot:
   - **hit with a source**: build the NT path of the source and call the
     original function with a temporary `OBJECT_ATTRIBUTES` pointing at it.
   - **hit on a directory**: open the real directory first; if it does not
     exist physically (a directory that only some mod provides), open the
     directory's source instead and mark it _virtual only_. Either way the
     handle is registered for merged enumeration (7.3). A `FILE_CREATE` on an
     existing virtual directory fails with a collision instead of creating a
     physical twin.
   - **miss**: check the process-local dynamic overlay (7.2), otherwise pass
     the call through unchanged.
3. If the call creates a file (`FILE_CREATE`, `FILE_OPEN_IF`, `FILE_OVERWRITE_IF`,
   `FILE_SUPERSEDE`) and the path does not exist physically, see 7.2.

### 7.2 Creating files (create target)

`create_redirect` looks for the deepest virtual ancestor of the new path:

- if that directory (or one of its ancestors) has a create target (MO2's
  overwrite folder), the file is created below the target with the remaining
  relative path, creating missing parent directories;
- if the directory only exists virtually, the file is created inside its
  source directory;
- if the path exists physically it is never redirected.

The new file is recorded in a **process-local dynamic overlay** so that the
same process sees it immediately (open, query, enumerate) without waiting for
the controller to publish a new snapshot.

### 7.3 Enumerating directories (`runtime::dir`)

When a virtual directory is opened, its handle is registered. On the first
`NtQueryDirectoryFile(Ex)` for that handle, one merged listing is built:

1. the snapshot children (already sorted, with cached metadata),
2. files from the dynamic overlay,
3. the physical directory's own entries, read once in bulk through the
   original function (skipped when the directory is virtual only).

Virtual entries shadow physical entries with the same folded name. The listing
is then served from memory for every following query on that handle, honouring
the information class, `RestartScan`, `ReturnSingleEntry` and the wildcard
pattern. Queries that use an APC are passed to the original function.

### 7.4 Process creation and modules

`CreateProcessInternalW` creates the child suspended, then injects unless the
executable or command line matches the blacklist, and finally resumes it
(unless the caller asked for `CREATE_SUSPENDED`). `GetModuleFileNameW` uses the inverse table so a
DLL loaded from a mod reports its virtual location, which is what games and
script extenders expect.

## 8. Logging

With the default `log` feature, the crate logs through the `log` crate into a
`RingLogger`. The logger writes `[L] <pid> message` lines into
`Local\vfs_log`, a lock-free bounded MPMC queue (Vyukov) in shared memory
that every hooked process writes to and `usvfsGetLogMessages` reads from.
`usvfsSetLogLevel` and the parameters' log level map onto
`log::set_max_level`, so a disabled log statement costs one atomic load.

Built with `--no-default-features`, every log statement compiles to nothing
and the ring is not created; `usvfsGetLogMessages` always returns `false`.

## 9. Not implemented yet

- Deletes and renames of virtual files are passed through to the source;
  there is no whiteout (hiding a file that is deleted from a mod).
- Path translation in `NtQueryInformationFile` / `NtQueryObject` results (the
  real source path is returned).
- `SetCurrentDirectory` into a directory that exists only virtually.
- Crash dumps (`usvfsCreateMiniDump` returns 0).
- The legacy (non-`usvfs` prefixed) exports.
- The ProjFS backend described in the design document.
