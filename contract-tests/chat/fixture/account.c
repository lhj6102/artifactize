/* Redirect only the OS home lookup of the authenticated fixture SSH process. Neither
 * the actual uid nor the daemon's transport and peer authentication is substituted. */
#include <errno.h>
#include <pwd.h>
#include <stdlib.h>
#include <string.h>

static int fixture_getpwuid(uid_t uid, struct passwd *entry, char *buffer,
                            size_t size, struct passwd **result) {
    const char *home = getenv("CHAT_FIXTURE_ACCOUNT_HOME");
    const char *account = getenv("CHAT_FIXTURE_ACCOUNT_NAME");
    *result = NULL;
    if (home == NULL || account == NULL) return ENOENT;
    size_t length = strlen(home) + 1;
    size_t account_length = strlen(account) + 1;
    if (length + account_length > size) return ERANGE;
    memcpy(buffer, home, length);
    memcpy(buffer + length, account, account_length);
    memset(entry, 0, sizeof *entry);
    entry->pw_uid = uid;
    entry->pw_dir = buffer;
    entry->pw_name = buffer + length;
    *result = entry;
    return 0;
}

#ifdef __APPLE__
__attribute__((used, section("__DATA,__interpose"))) static const struct {
    __typeof__(&getpwuid_r) replacement;
    __typeof__(&getpwuid_r) original;
} lookup = {fixture_getpwuid, getpwuid_r};
#else
int getpwuid_r(uid_t uid, struct passwd *entry, char *buffer, size_t size,
              struct passwd **result) {
    return fixture_getpwuid(uid, entry, buffer, size, result);
}
#endif
