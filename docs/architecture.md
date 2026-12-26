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
          Local\vfs_<instance>_dE   (delta log of epoch E: runtime changes)
          Local\vfs_log             (log ring, `log` feature only)
```

The controller owns the mutable state (the list of links). Everything a
hooked process sees is an **immutable snapshot**: a single flat blob in shared
memory that is built once and never changed. A file operation in a hooked
process does one hash lookup in that blob and either passes the call through
untouched or rewrites the path and calls the original NT function.

What hooked processes change at runtime (create, delete, rename) is appended
to a shared **delta log** that every hooked process replays on top of the
snapshot (section 5.1).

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
- `LINKFLAG_COPYONWRITE` (`0x10000000`, not in usvfs), together with
  `LINKFLAG_CREATETARGET`: files of the other links are copied into this
  directory before a program changes them; see 7.8. usvfs ignores flags it does
  not know, so a manager calls the export `vfsSupportedLinkFlags` (`u32 (void)`,
  every flag the DLL understands) before it relies on this one.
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
- `delta_epoch: AtomicU64`: the current delta log (5.1).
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

### 5.1 Delta log (runtime changes)

Only the controller builds snapshots, but hooked processes change the overlay
too: a game writes a new file into `Data`, a tool deletes or renames a mod
file. These changes go into `Local\vfs_<instance>_dE` (`crate::delta`), an
append-only log of records:

```text
ADD    virtual path -> physical path   (file or directory)
REMOVE virtual path                    (the virtual mapping is gone)
HANDLE virtual path, target process, handle value, physical path, flags
                                       (a tracked handle duplicated into another process, 7.5)
```

- **Append** is lock free: a writer reserves space with one `fetch_add` on the
  header, writes the record and publishes it by storing `READY` into the
  record's state word (release).
- **Replay**: every hooked call first compares the log's reserved size with
  what the process has replayed (two atomic loads). If it grew, the new
  records are applied in order to a process-local map
  (`runtime::changes`); readers stop at a record that is not published yet.
- **Lookup**: the change map is consulted before the snapshot. An exact entry
  wins; otherwise the nearest changed ancestor directory applies (an added
  directory redirects everything below it, a removed one hides its virtual
  subtree). `REMOVE` means "use the real path": a deleted mod file uncovers
  the game's own file of the same name, as in usvfs.
- **Epochs**: `usvfsClearVirtualMappings` starts a new epoch with an empty
  log, because MO2 relinks everything afterwards, including the overwrite
  folder that now contains the files created in the last session. Processes
  notice the new epoch and drop their replayed state.
- A full log (4 MiB per epoch) or a missing one degrades to process-local
  changes; nothing is lost for the process that made the change.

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
| `NtSetInformationFile`                                                           | translate rename / hard link destinations and move the virtual mappings (7.5)                               |
| `NtQueryInformationFile`, `NtQueryObject`                                        | report the virtual name of a redirected handle (7.6)                                                        |
| `NtClose`                                                                        | forget tracked handles; notice deleted virtual files (7.5)                                                  |
| `NtDuplicateObject`                                                              | track duplicates of tracked handles (7.5)                                                                   |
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
2. Runtime changes (5.1): an added path is redirected to its physical
   location; a removed path skips the snapshot (step 3) and is only
   redirected if it is created again.
3. `lookup` in the snapshot:
   - **hit with a source**: build the NT path of the source and call the
     original function with a temporary `OBJECT_ATTRIBUTES` pointing at it.
   - **hit on a directory**: open the real directory first; if it does not
     exist physically (a directory that only some mod provides), open the
     directory's source instead and mark it _virtual only_. Either way the
     handle is registered for merged enumeration (7.3). A `FILE_CREATE` on an
     existing virtual directory fails with a collision instead of creating a
     physical twin.
   - **miss**: pass the call through unchanged. If the file system misses the
     parent directory, but a mod has it, only the file is reported missing.
4. If the call creates a file (`FILE_CREATE`, `FILE_OPEN_IF`, `FILE_OVERWRITE_IF`,
   `FILE_SUPERSEDE`) and the path does not exist physically, see 7.2.

Every handle opened through a redirect is remembered in a sharded handle table
(`runtime::handles`) with its virtual path, its physical path and whether it
was opened with `DELETE` access or `FILE_DELETE_ON_CLOSE`. Sections 7.5 and
7.6 need it.

### 7.2 Creating files (create target)

`create_redirect` looks for the deepest virtual ancestor of the new path:

- if that directory (or one of its ancestors) has a create target (MO2's
  overwrite folder), the file is created below the target with the remaining
  relative path, creating missing parent directories;
- if the directory only exists virtually, the file is created inside its
  source directory;
- if the path exists physically it is never redirected.

The new file or directory is recorded as `ADD` in the delta log (5.1), so this
and every other hooked process sees it immediately (open, query, enumerate)
without waiting for the controller to publish a new snapshot. Files created
below an added directory need no record of their own: the directory entry
redirects its whole subtree.

### 7.3 Enumerating directories (`runtime::dir`)

When a virtual directory is opened, its handle is registered. On the first
`NtQueryDirectoryFile(Ex)` for that handle, one merged listing is built:

1. the snapshot children (already sorted, with cached metadata),
2. runtime changes for the directory's children: added entries are inserted,
   removed ones are dropped (a physical entry they shadowed reappears),
3. the physical directory's own entries, read once in bulk through the
   original function (skipped when the directory is virtual only).

Virtual entries shadow physical entries with the same folded name. The listing
is then served from memory for every following query on that handle, honouring
the information class, `RestartScan`, `ReturnSingleEntry` and the wildcard
pattern.

Asynchronous callers are supported: the result is written synchronously, the
event is signalled and an APC routine, if given, is queued to the calling
thread with `NtQueueApcThread`, as the I/O manager would. Only a query on an
asynchronous handle that may complete through an I/O completion port (APC
context without APC routine) goes to the original function, because vfs cannot
post the completion packet.

### 7.4 Process creation and modules

`CreateProcessInternalW` creates the child suspended, then injects unless the
executable or command line matches the blacklist, and finally resumes it
(unless the caller asked for `CREATE_SUSPENDED`). The kernel opens the program
file itself, where no hook sees it, so a program that a mod provides is passed
by its physical path; the command line keeps the virtual one. The call runs
outside the reentrancy guard: Windows checks the directory that the child
starts in, which may be virtual too. `GetModuleFileNameW` uses
the inverse table so a DLL loaded from a mod reports its virtual location,
which is what games and script extenders expect.

### 7.5 Deleting and renaming

**Delete.** `DeleteFileW`, `RemoveDirectoryW` and friends open the file with
`DELETE` access through the redirect, set the delete disposition (or use
`FILE_DELETE_ON_CLOSE`) and close the handle. The physical file in the mod is
deleted, as with usvfs. When a tracked handle with delete intent is closed,
`NtClose` checks whether the physical file still exists; if not, it records
`REMOVE` for the virtual path. A directory is only removed from the overlay
when no other mod still provides content for it.

Handles duplicated inside the process (`DuplicateHandle`) inherit the
tracking of their source, so a delete through a duplicate is noticed when the
last tracked handle is closed. A tracked handle duplicated into another
process is handed over through a `HANDLE` record in the delta log: it names
the target by process id and creation time (so a later process reusing the
id ignores it), the handle value there, the virtual and physical paths and
whether the handle has delete intent or a merged directory listing. The
duplicating process publishes it before it can pass the handle value on, and
the target adopts it during the replay at the start of its next hooked call
(`NtClose` and `NtDuplicateObject` replay too), so the duplicate reports its
virtual name and a delete through it leaves the overlay. This adds nothing to
the hot path: the replay check is the same two atomic loads. A directory reopened relative to a redirected
handle (`remove_dir_all` opens each directory again, by an empty name
relative to itself, to delete it) is tracked with its physical location, so
`std::fs::remove_dir_all` removes a directory merged from several mods
completely. Restarting a directory scan rebuilds the merged listing, so a
re-enumeration after deletes sees the current state.

**Rename / hard link.** `NtSetInformationFile` with
`FileRenameInformation(Ex)` or `FileLinkInformation(Ex)`:

1. The destination name is resolved to a virtual path (absolute, relative to
   a `RootDirectory` handle, or a plain name in the source's directory).
2. It is translated like a create: an existing virtual file is replaced in its
   mod, a new name goes to the create target (7.2).
3. The call is made with a rewritten information buffer (absolute NT
   destination, no root handle).
   A new name that is the old one, maybe in another case, is applied where
   the file is and leaves the mappings.
4. On success: `REMOVE` for the old virtual path (rename only), `ADD` for the
   new one, and the handle table is updated so later queries and the final
   close see the new name.

When the virtual source and destination are on one drive but the physical
ones are not (a mod file renamed into the overwrite folder on another disk),
the file system answers `STATUS_NOT_SAME_DEVICE` although the caller expects
a plain rename to work. vfs then moves by copy + delete: files and whole
directory trees are copied (shared read, modification times kept), the
source is emptied and deleted through the caller's own handle (it has
`DELETE` access), and the mappings move as for a normal rename. usvfs does
the same with `SHFileOperation`.

### 7.6 Names of redirected handles

A handle opened through a redirect points at the mod file, so the file system
would report the mod's path. For tracked handles the detours rewrite:

- `NtQueryInformationFile` with `FileNameInformation`,
  `FileNormalizedNameInformation` and `FileAllInformation`: the virtual path
  without its drive (`\Game\Data\x.esp`), honouring `STATUS_BUFFER_OVERFLOW`
  with partial names like NTFS.
- `NtQueryObject(ObjectNameInformation)`: the NT device path of the virtual
  path (`\Device\HarddiskVolume3\Game\Data\x.esp`, the device of the
  drive letter is cached).

Windows opens names of that form again: `ReplaceFileW` looks for the parent of a
handle to compute the permissions that the file inherits, and a file whose parent
is missing ends without any. So `\Device\HarddiskVolume3\...` and
`\Device\Mup\...` are resolved like DOS paths.

Together these make `GetFinalPathNameByHandleW` (and so
`std::fs::canonicalize`, `realpath` and similar) return the virtual path.

### 7.7 Current directory

`SetCurrentDirectoryW` opens the directory with `NtOpenFile`, so a directory
that exists only in a mod is opened through its source (7.1) and registered
under its virtual path. The PEB keeps the virtual DOS path, so
`GetCurrentDirectoryW` reports it, and relative opens (which `ntdll` turns into
opens relative to the current directory handle) resolve against the virtual
path.

### 7.8 Copy on write

As usvfs does, a write to an existing virtual file goes to the mod that
provides it, also when new files go to a create target. A patcher that writes
over the files of three mods changes those mods for good. With
`LINKFLAG_COPYONWRITE` on the create target the mods below it keep their files
(`hooks::copy_on_write`):

| the program | what happens |
| --- | --- |
| opens a file to read it | the file of the winning link is opened, no copy |
| opens it with write access, or truncates it | it is copied into the create target first and the copy is opened; `ADD` makes every hooked process see the copy from then on |
| deletes it | the same copy is deleted, `REMOVE` hides the virtual path |
| renames it | the copy is renamed; for a directory, everything it shows is copied first |
| makes a hard link to it | `STATUS_NOT_SAME_DEVICE`, so programs copy instead: a write through the new name would reach the mod |

A copy gets its final name when it is complete. If it cannot be made, the open
fails; it never falls back to the mod's file.

Many programs open a file for writing and only read it: C++'s `std::fstream`
asks for both. Their copies would cover the files of the mods in the next
session, also when a mod has a newer one by then. So `usvfsDisconnectVFS` and
`usvfsClearVirtualMappings` remove every copy of the session that still has
the size, the time and the bytes of the mod's file, with the directories made
for it (`controller::copies`). They remove nothing while a hooked process runs.

A name relative to a directory handle needs care: the handle is the mod's real
directory, so passing the caller's arguments on would reach files there that
the overlay has already deleted. Such calls are made with the absolute virtual
path (`resolve::call_past_overlay`).

Limits:

- the game directory's own files are not in the overlay and are written in
  place;
- a deleted or renamed file is back at its old name when the mods are linked
  again, because the mod still has it;
- changes of attributes or times alone still reach the mod's file.

## 8. Logging

With the default `log` feature, the crate logs through the `log` crate into a
`RingLogger`. The logger writes `[L] <pid> message` lines into
`Local\vfs_log`, a lock-free bounded MPMC queue (Vyukov) in shared memory
that every hooked process writes to and `usvfsGetLogMessages` reads from.
`usvfsSetLogLevel` and the parameters' log level map onto
`log::set_max_level`, so a disabled log statement costs one atomic load.

Built with `--no-default-features`, every log statement compiles to nothing
and the ring is not created; `usvfsGetLogMessages` always returns `false`.

## 9. Crash dumps

`usvfsCreateMiniDump(exception, type, dir)` writes
`<dir>\<exe>-<pid>.dmp` (`_NN` suffix if taken) with `MiniDumpWriteDump`;
`Data` and `Full` add data segments or full memory, and the return codes match
usvfs. `dbghelp.dll` is loaded only while writing a dump.

When the parameters ask for crash dumps, the controller and every hooked
process install a vectored exception handler. It writes a dump only for
faults whose address lies inside the vfs DLL (not for C++ or Rust unwinding,
and not for the host program's own first-chance exceptions), then lets the
exception continue.

## 10. Not implemented

- Renaming a directory whose files are in several places (the game directory and
  a mod, or several mods): only the first of them moves, the files of the others
  are not shown until the next start. usvfs splits the directory in this case.
- As in usvfs, a file or directory is created in the create target even if its
  parent directory does not exist.
- The ProjFS backend described in the design notes. The hook backend covers
  the whole usvfs API.
- The C++ exports of the stock DLL (`usvfs::SharedParameters`,
  `CreateHookContext`): they are internal to usvfs and its own proxy, and MO2
  does not import them. Only `usvfs::hook_GetModuleFileNameW` is there (x64):
  Skyrim Together looks it up if a `usvfs_x64.dll` is loaded, and hooks it.
- Handles pulled out of another process (`DuplicateHandle` whose source
  process is not the caller) are not tracked: only the process that owns the
  tracked handle can hand it over. Neither are duplicates into a process
  whose handle lacks `PROCESS_QUERY_LIMITED_INFORMATION`.
