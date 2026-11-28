/* Record a TCP listener even if it closes between snapshots. A daemon may still use
 * outbound sockets for providers; connect() and source-port binds are not counted. */
#include <dlfcn.h>
#include <fcntl.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <unistd.h>

static int checked_listen(int fd, int backlog) {
#ifdef __APPLE__
    int result = listen(fd, backlog);
#else
    int (*native_listen)(int, int) = dlsym(RTLD_NEXT, "listen");
    if (native_listen == NULL) abort();
    int result = native_listen(fd, backlog);
#endif
    const char *log = getenv("CHAT_FIXTURE_LISTENER_AUDIT");
    struct sockaddr_storage address;
    socklen_t size = sizeof address;
    if (result == 0 && log != NULL && getsockname(fd, (struct sockaddr *)&address, &size) == 0
        && (address.ss_family == AF_INET || address.ss_family == AF_INET6)) {
        int marker = open(log, O_WRONLY | O_CREAT | O_APPEND, 0600);
        if (marker < 0 || write(marker, "TCP listener\n", 13) != 13) abort();
        close(marker);
    }
    return result;
}

#ifdef __APPLE__
__attribute__((used, section("__DATA,__interpose"))) static const struct {
    __typeof__(&listen) replacement;
    __typeof__(&listen) original;
} monitor = {checked_listen, listen};
#else
int listen(int fd, int backlog) { return checked_listen(fd, backlog); }
#endif
