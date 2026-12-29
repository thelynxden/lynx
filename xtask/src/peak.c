/* Runs the program given as arguments and prints its peak memory to standard error, for
 * `cargo xtask bench --profile`. */
#include <stdio.h>
#if defined(_WIN32)
#include <process.h>
#include <windows.h>
#include <psapi.h>
#pragma comment(lib, "psapi.lib")
#else
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>
#endif

int main(int argc, char **argv) {
    if (argc < 2) return 2;
#if defined(_WIN32)
    HANDLE child = (HANDLE)_spawnvp(_P_NOWAIT, argv[1], (const char *const *)argv + 1);
    PROCESS_MEMORY_COUNTERS memory = {sizeof memory};
    if (child == INVALID_HANDLE_VALUE || WaitForSingleObject(child, INFINITE) != WAIT_OBJECT_0 ||
        !GetProcessMemoryInfo(child, &memory, sizeof memory)) {
        return 1;
    }
    unsigned long long peak = memory.PeakWorkingSetSize;
#else
    pid_t child = fork();
    if (child == 0) {
        execvp(argv[1], argv + 1);
        _exit(127);
    }
    int status = 0;
    struct rusage usage;
    if (child < 0 || wait4(child, &status, 0, &usage) < 0 || status != 0) return 1;
    unsigned long long peak = (unsigned long long)usage.ru_maxrss;
#if !defined(__APPLE__)
    peak *= 1024; /* Linux counts in KiB. */
#endif
#endif
    fprintf(stderr, "peak bytes: %llu\n", peak);
    return 0;
}
