/* Build with the target's C compiler and link the distributed ELF library. */
#include "usvfs.h"
#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

static void wait_success(pid_t pid) {
    int status;
    assert(pid > 0 && waitpid(pid, &status, 0) == pid);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

int main(int argc, char **argv) {
    char name[64], buffer[1024];
    snprintf(name, sizeof name, "abi-%d", getpid());
    assert(!strcmp(usvfsVersionString(), "0.5.7.2"));
    assert(!strcmp(usvfsLogLevelToString(1), "info"));
    assert(!strcmp(usvfsCrashDumpTypeToString(0), "none"));
    assert(usvfsCreateMiniDump(NULL, 1, NULL) == ENOTSUP);
    usvfsInitLogging(false);
    usvfsParameters *p = usvfsCreateParameters();
    usvfsSetInstanceName(p, name);
    usvfsSetDebugMode(p, 1);
    usvfsSetLogLevel(p, 0);
    usvfsSetProcessDelay(p, 0);
    usvfsSetCrashDumpType(p, 0);
    usvfsSetCrashDumpPath(p, ".");
    assert(usvfsCreateVFS(p));
    usvfsUpdateParameters(p);
    InitHooks(p, 464);
    usvfsParameters *copy = usvfsDupeParameters(p);
    usvfsCopyParameters(p, copy);
    assert(usvfsConnectVFS(copy));
    usvfsFreeParameters(copy);
    usvfsFreeParameters(p);
    usvfsGetCurrentVFSName(buffer, sizeof buffer);
    assert(!strcmp(name, buffer));
    assert(usvfsGetLogMessages(buffer, sizeof buffer, false));
    assert(!mkdir("mod", 0700) && !mkdir("data", 0700));
    FILE *f = fopen("mod/item", "w");
    assert(f && fputs("virtual", f) >= 0 && !fclose(f));
    assert(!mkdir("mod/skip", 0700));
    usvfsBlacklistExecutable(u"sh");
    usvfsClearExecutableBlacklist();
    usvfsForceLoadLibrary(u"sh", u"absent");
    usvfsClearLibraryForceLoads();
    usvfsAddSkipFileSuffix(u"tem");
    assert(!usvfsVirtualLinkFile(u"mod/item", u"data/alias", LINKFLAG_FAILIFSKIPPED));
    usvfsClearSkipFileSuffixes();
    usvfsAddSkipDirectory(u"skip");
    assert(usvfsVirtualLinkDirectoryStatic(u"mod", u"data", LINKFLAG_RECURSIVE));
    assert(usvfsVirtualLinkFile(u"mod/item", u"data/alias", 0));
    usvfsClearSkipDirectories();
    usvfsPrintDebugInfo();
    size_t n = sizeof buffer;
    assert(usvfsCreateVFSDump(buffer, &n) && strstr(buffer, "alias"));
    usvfs_process_information pi;
    usvfs_char16 line[] = u"sh -c \"for i in 1 2 3 4 5 6 7 8 9 10; do test -d ../ready && break; sleep 0.1; done; test $(cat alias) = virtual && test ! -d skip\"";
    assert(!usvfsCreateProcessHooked(u"/bin/sh", line, NULL, NULL, 0, 4, NULL, u"data", NULL, &pi));
    assert(errno == ENOTSUP);
    if (argc == 2) {
        if (!usvfsCreateProcessHooked(u"/bin/sh", line, NULL, NULL, 0, 0, NULL, u"data", NULL, &pi)) {
            perror("usvfsCreateProcessHooked");
            return 1;
        }
        uint32_t *ids = NULL;
        assert(usvfsGetVFSProcessList2(&n, &ids) && n == 1 && *ids == pi.dwProcessId);
        free(ids);
        assert(!mkdir("ready", 0700));
        wait_success(pi.dwProcessId);
        assert(usvfsGetVFSProcessList(&n, NULL) && !n);
        pid_t pid = fork();
        if (!pid) {
            execl(argv[1], argv[1], "--instance", name, "--executable", "/bin/sh", "-c",
                  "test $(cat data/item) = virtual && test -f data/alias && test ! -d data/skip", (char *)NULL);
            _exit(127);
        }
        wait_success(pid);
        assert(access("data/item", F_OK) != 0);
    }
    usvfsClearVirtualMappings();
    n = sizeof buffer;
    assert(usvfsCreateVFSDump(buffer, &n) && !strstr(buffer, "alias"));
    usvfsDisconnectVFS();
    puts("usvfs C ABI passed");
}
