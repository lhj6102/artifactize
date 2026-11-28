/* Observe listeners even when they close between snapshots. Datagram sockets can
 * receive on bind() alone. Check native address families rather than assuming only
 * IPv4 and IPv6, and exclude local IPC from the SSH network audit. Outbound connect()
 * and implicit ephemeral source ports are not counted. */
#include <dlfcn.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <unistd.h>

static void record(const char *operation, int family) {
    const char *log = getenv("CHAT_FIXTURE_LISTENER_AUDIT");
    if (log == NULL || (family == AF_UNIX && getenv("CHAT_FIXTURE_AUDIT_LOCAL_LISTENERS") == NULL))
        return;
    int marker = open(log, O_WRONLY | O_CREAT | O_APPEND, 0600);
    if (marker < 0) abort();
    char line[64];
    int size = snprintf(line, sizeof line, "%s family %d\n", operation, family);
    if (size < 0 || (size_t)size >= sizeof line || write(marker, line, size) != size) abort();
    close(marker);
}

static int checked_bind(int fd, const struct sockaddr *address, socklen_t size) {
#ifdef __APPLE__
    int result = bind(fd, address, size);
#else
    int (*native_bind)(int, const struct sockaddr *, socklen_t) = dlsym(RTLD_NEXT, "bind");
    if (native_bind == NULL) abort();
    int result = native_bind(fd, address, size);
#endif
    if (result == 0) record("bind", address->sa_family);
    return result;
}

static int checked_listen(int fd, int backlog) {
#ifdef __APPLE__
    int result = listen(fd, backlog);
#else
    int (*native_listen)(int, int) = dlsym(RTLD_NEXT, "listen");
    if (native_listen == NULL) abort();
    int result = native_listen(fd, backlog);
#endif
    struct sockaddr_storage address;
    socklen_t size = sizeof address;
    if (result == 0 && getsockname(fd, (struct sockaddr *)&address, &size) == 0)
        record("listen", address.ss_family);
    return result;
}

#ifdef __APPLE__
__attribute__((used, section("__DATA,__interpose"))) static const struct {
    __typeof__(&bind) replacement;
    __typeof__(&bind) original;
} monitor_bind = {checked_bind, bind};
__attribute__((used, section("__DATA,__interpose"))) static const struct {
    __typeof__(&listen) replacement;
    __typeof__(&listen) original;
} monitor_listen = {checked_listen, listen};
#else
int bind(int fd, const struct sockaddr *address, socklen_t size) { return checked_bind(fd, address, size); }
int listen(int fd, int backlog) { return checked_listen(fd, backlog); }
#endif
