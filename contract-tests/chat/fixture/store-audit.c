/* Linux has no unprivileged PID attribution for inotify. Trace only our daemon's
 * process tree, using the kernel's resolved descriptors, not store file names.
 * PTRACE_GET_SYSCALL_INFO works equally on x86 and ARM. */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ptrace.h>
#include <linux/ptrace.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <unistd.h>

static char store[PATH_MAX];
static FILE *log_file;
static pid_t daemon_pid;

static void fail(const char *context) { perror(context); exit(EXIT_FAILURE); }

static void record(pid_t tid, const char *path) {
    size_t size = strlen(store);
    if (strncmp(path, store, size) != 0 || (path[size] != '\0' && path[size] != '/'))
        return;
    char status[64], line[128];
    snprintf(status, sizeof status, "/proc/%d/status", tid);
    FILE *identity = fopen(status, "r");
    if (!identity) {
        if (errno == ENOENT || errno == ESRCH) return; /* killed during the stop */
        fail("tracee identity");
    }
    pid_t group = 0;
    while (fgets(line, sizeof line, identity))
        if (sscanf(line, "Tgid: %d", &group) == 1) break;
    fclose(identity);
    if (group == 0) fail("missing tracee thread-group identity");
    fprintf(log_file, "%s %d %s\n", group == daemon_pid ? "daemon" : "peer", group, path);
}

static int kernel_path(const char *link, char *path) {
    ssize_t size = readlink(link, path, PATH_MAX - 1);
    if (size < 0) return 0;
    path[size] = '\0';
    return 1;
}

static void descriptor(pid_t tid, int fd) {
    char link[64], path[PATH_MAX];
    snprintf(link, sizeof link, "/proc/%d/fd/%d", tid, fd);
    if (kernel_path(link, path)) record(tid, path);
}

static void descriptors(pid_t tid) {
    char link[64];
    snprintf(link, sizeof link, "/proc/%d/fd", tid);
    DIR *dir = opendir(link);
    if (!dir) {
        if (errno == ENOENT || errno == ESRCH) return;
        fail("tracee descriptors");
    }
    for (struct dirent *entry; (entry = readdir(dir)); )
        if (entry->d_name[0] != '.') descriptor(tid, atoi(entry->d_name));
    closedir(dir);
}

/* Mutations without a file descriptor (e.g. unlinkat) are resolved as pathname
 * lookups in the tracee's cwd or directory descriptor. The last component may
 * not exist yet, or may be a symlink that is itself the object being removed. */
static void pathname(pid_t tid, int dir, uint64_t address) {
    char name[PATH_MAX], link[64], base[PATH_MAX], combined[2 * PATH_MAX], parent[PATH_MAX];
    struct iovec dst = {name, sizeof name}, src = {(void *)(uintptr_t)address, sizeof name};
    ssize_t len = process_vm_readv(tid, &dst, 1, &src, 1, 0);
    if (len <= 0 || !memchr(name, '\0', len) || !name[0]) return;
    if (name[0] == '/') {
        snprintf(combined, sizeof combined, "%s", name);
    } else {
        if (dir == AT_FDCWD) snprintf(link, sizeof link, "/proc/%d/cwd", tid);
        else snprintf(link, sizeof link, "/proc/%d/fd/%d", tid, dir);
        if (!kernel_path(link, base)) return;
        snprintf(combined, sizeof combined, "%s/%s", base, name);
    }
    char *last = strrchr(combined, '/');
    *last = '\0';
    if (realpath(*combined ? combined : "/", parent)) {
        snprintf(combined, sizeof combined, "%s/%s", parent, strrchr(name, '/') ? strrchr(name, '/') + 1 : name);
        record(tid, combined);
    }
}

struct tracee { pid_t tid; long syscall; struct tracee *next; };
static struct tracee *tasks;

static struct tracee **find(pid_t tid) {
    struct tracee **at = &tasks;
    while (*at && (*at)->tid != tid) at = &(*at)->next;
    return at;
}

static void syscall_stop(pid_t tid) {
    struct ptrace_syscall_info info;
    if (ptrace(PTRACE_GET_SYSCALL_INFO, tid, sizeof info, &info) < 0) {
        if (errno == ESRCH) return;
        fail("PTRACE_GET_SYSCALL_INFO");
    }
    struct tracee **at = find(tid);
    if (!*at) {
        *at = calloc(1, sizeof **at);
        if (!*at) fail("allocate tracee");
        (*at)->tid = tid;
        (*at)->syscall = -1;
    }
    if (info.op == PTRACE_SYSCALL_INFO_ENTRY) {
        (*at)->syscall = info.entry.nr;
        uint64_t a = info.entry.args[0], b = info.entry.args[1];
        switch (info.entry.nr) {
#ifdef SYS_unlink
        case SYS_unlink: case SYS_mkdir: case SYS_rmdir: pathname(tid, AT_FDCWD, a); break;
        case SYS_rename: case SYS_link:
            pathname(tid, AT_FDCWD, a); pathname(tid, AT_FDCWD, b); break;
        case SYS_symlink: pathname(tid, AT_FDCWD, b); break;
#endif
        case SYS_unlinkat: case SYS_mkdirat: pathname(tid, a, b); break;
        case SYS_renameat2: case SYS_linkat:
#ifdef SYS_renameat
        case SYS_renameat:
#endif
            pathname(tid, a, b); pathname(tid, info.entry.args[2], info.entry.args[3]); break;
        case SYS_symlinkat: pathname(tid, b, info.entry.args[2]); break;
        case SYS_truncate: pathname(tid, AT_FDCWD, a); break;
        case SYS_read: case SYS_write: case SYS_readv: case SYS_writev:
        case SYS_pread64: case SYS_pwrite64: case SYS_ftruncate: case SYS_getdents64:
            descriptor(tid, a); break;
        default: break;
        }
    } else if (info.op == PTRACE_SYSCALL_INFO_EXIT && !info.exit.is_error) {
        switch ((*at)->syscall) {
#ifdef SYS_open
        case SYS_open: case SYS_creat:
#endif
        case SYS_openat: case SYS_openat2: descriptor(tid, info.exit.rval); break;
        case SYS_recvmsg: case SYS_recvmmsg: descriptors(tid); break;
        default: break;
        }
    }
}

static void forward_stop(int signal) { kill(daemon_pid, signal); }

int main(int argc, char **argv) {
    if (argc < 4) return EXIT_FAILURE;
    snprintf(store, sizeof store, "%s", argv[1]);
    log_file = fopen(argv[2], "we");
    if (!log_file || setvbuf(log_file, NULL, _IOLBF, 0) != 0) fail("open trace log");
    daemon_pid = fork();
    if (daemon_pid < 0) fail("fork traced daemon");
    if (daemon_pid == 0) {
        if (ptrace(PTRACE_TRACEME, 0, NULL, NULL) < 0) fail("PTRACE_TRACEME");
        raise(SIGSTOP);
        execv(argv[3], argv + 3);
        fail("exec daemon");
    }
    struct sigaction stop = {.sa_handler = forward_stop};
    if (sigemptyset(&stop.sa_mask) < 0 || sigaction(SIGTERM, &stop, NULL) < 0) fail("forward fixture stop");
    int status;
    if (waitpid(daemon_pid, &status, 0) != daemon_pid || !WIFSTOPPED(status)) fail("wait for daemon trace stop");
    if (ptrace(PTRACE_SETOPTIONS, daemon_pid, NULL, PTRACE_O_EXITKILL | PTRACE_O_TRACESYSGOOD |
            PTRACE_O_TRACECLONE | PTRACE_O_TRACEFORK | PTRACE_O_TRACEVFORK | PTRACE_O_TRACEEXEC) < 0 ||
        ptrace(PTRACE_SYSCALL, daemon_pid, NULL, NULL) < 0) fail("start daemon trace");
    for (;;) {
        pid_t tid = waitpid(-1, &status, __WALL);
        if (tid < 0) {
            if (errno == EINTR) continue;
            if (errno == ECHILD) return 0;
            fail("wait for tracee");
        }
        if (!WIFSTOPPED(status)) {
            struct tracee **at = find(tid);
            if (*at) { struct tracee *dead = *at; *at = dead->next; free(dead); }
            continue;
        }
        int signal = WSTOPSIG(status), event = (unsigned int)status >> 16;
        if (signal == (SIGTRAP | 0x80)) syscall_stop(tid);
        if (event == PTRACE_EVENT_EXEC) {
            fprintf(log_file, "exec %d\n", tid);
            descriptors(tid);
        }
        /* SIGSTOP at auto-attach and SIGTRAP ptrace notifications are synthetic. */
        if (event || signal == SIGSTOP || signal == (SIGTRAP | 0x80)) signal = 0;
        if (ptrace(PTRACE_SYSCALL, tid, NULL, signal) < 0 && errno != ESRCH) fail("resume tracee");
    }
}
