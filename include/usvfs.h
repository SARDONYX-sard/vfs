/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef USVFS_H
#define USVFS_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef _WIN32
#include <windows.h>
#define USVFS_CALL WINAPI
typedef WCHAR usvfs_char16;
typedef PROCESS_INFORMATION usvfs_process_information;
#else
#define USVFS_CALL
typedef uint16_t usvfs_char16;
typedef struct {
    void *hProcess, *hThread;
    uint32_t dwProcessId, dwThreadId;
} usvfs_process_information;
#endif
#ifdef __cplusplus
extern "C" {
#endif

typedef struct usvfsParameters usvfsParameters;
enum {
    LINKFLAG_FAILIFEXISTS = 1, LINKFLAG_MONITORCHANGES = 2,
    LINKFLAG_CREATETARGET = 4, LINKFLAG_RECURSIVE = 8,
    LINKFLAG_FAILIFSKIPPED = 16
};

usvfsParameters *usvfsCreateParameters(void);
usvfsParameters *usvfsDupeParameters(usvfsParameters *);
void usvfsCopyParameters(const usvfsParameters *source, usvfsParameters *dest);
void usvfsFreeParameters(usvfsParameters *);
void usvfsSetInstanceName(usvfsParameters *, const char *);
void usvfsSetDebugMode(usvfsParameters *, int32_t);
void usvfsSetLogLevel(usvfsParameters *, uint8_t);
void usvfsSetCrashDumpType(usvfsParameters *, uint8_t);
void usvfsSetCrashDumpPath(usvfsParameters *, const char *);
void usvfsSetProcessDelay(usvfsParameters *, int32_t);
const char *usvfsLogLevelToString(uint8_t);
const char *usvfsCrashDumpTypeToString(uint8_t);
void InitHooks(const void *, size_t);

const char *USVFS_CALL usvfsVersionString(void);
int32_t USVFS_CALL usvfsConnectVFS(const usvfsParameters *);
int32_t USVFS_CALL usvfsCreateVFS(const usvfsParameters *);
void USVFS_CALL usvfsDisconnectVFS(void);
void USVFS_CALL usvfsGetCurrentVFSName(char *, size_t);
void USVFS_CALL usvfsUpdateParameters(usvfsParameters *);
void USVFS_CALL usvfsClearVirtualMappings(void);
int32_t USVFS_CALL usvfsVirtualLinkFile(const usvfs_char16 *, const usvfs_char16 *, uint32_t);
int32_t USVFS_CALL usvfsVirtualLinkDirectoryStatic(const usvfs_char16 *, const usvfs_char16 *, uint32_t);
int32_t USVFS_CALL usvfsCreateVFSDump(char *, size_t *);
void USVFS_CALL usvfsBlacklistExecutable(const usvfs_char16 *);
void USVFS_CALL usvfsClearExecutableBlacklist(void);
void USVFS_CALL usvfsAddSkipFileSuffix(const usvfs_char16 *);
void USVFS_CALL usvfsClearSkipFileSuffixes(void);
void USVFS_CALL usvfsAddSkipDirectory(const usvfs_char16 *);
void USVFS_CALL usvfsClearSkipDirectories(void);
void USVFS_CALL usvfsForceLoadLibrary(const usvfs_char16 *, const usvfs_char16 *);
void USVFS_CALL usvfsClearLibraryForceLoads(void);
int32_t USVFS_CALL usvfsGetVFSProcessList(size_t *, uint32_t *);
int32_t USVFS_CALL usvfsGetVFSProcessList2(size_t *, uint32_t **);
int32_t USVFS_CALL usvfsCreateProcessHooked(
    const usvfs_char16 *application, usvfs_char16 *command_line,
    const void *process_attributes, const void *thread_attributes,
    int32_t inherit_handles, uint32_t flags, const void *environment,
    const usvfs_char16 *cwd, const void *startup_info, usvfs_process_information *out);
void USVFS_CALL usvfsInitLogging(bool);
bool USVFS_CALL usvfsGetLogMessages(char *, size_t, bool);
void USVFS_CALL usvfsPrintDebugInfo(void);
int32_t USVFS_CALL usvfsCreateMiniDump(void *, uint8_t, const usvfs_char16 *);

#ifdef __cplusplus
}
#endif
#endif
