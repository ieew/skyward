// update_engine creates a device-mapper device and opens its /dev node at
// once. ueventd makes that node asynchronously, and a minor number can be
// reused before ueventd has removed the old node. Wait for the node that
// matches the live sysfs device instead of failing or opening the stale one.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static int raw_openat(int dirfd, const char *path, int flags, mode_t mode) {
    return (int)syscall(SYS_openat, dirfd, path, flags, mode);
}

static int read_file(const char *path, char *value, size_t size) {
    int fd = raw_openat(AT_FDCWD, path, O_RDONLY | O_CLOEXEC, 0);
    if (fd < 0) return 0;
    ssize_t n = read(fd, value, size - 1);
    close(fd);
    if (n < 1) return 0;
    value[n] = 0;
    char *nl = strchr(value, '\n');
    if (nl) *nl = 0;
    return 1;
}

// /dev/block/dm-<digits>, exactly.
static int dm_path(const char *path) {
    static const char prefix[] = "/dev/block/dm-";
    if (strncmp(path, prefix, sizeof(prefix) - 1) != 0) return 0;
    const char *p = path + sizeof(prefix) - 1;
    if (!*p) return 0;
    while (*p >= '0' && *p <= '9') ++p;
    return *p == 0;
}

static void short_sleep(void) {
    struct timespec ts = { .tv_sec = 0, .tv_nsec = 2000000 };
    nanosleep(&ts, NULL);
}

static int open_dm(const char *path, int flags, mode_t mode, int created) {
    char attr[128], expected[64], current[64];
    const char *node = path + 11;  // "dm-N"
    snprintf(attr, sizeof(attr), "/sys/block/%s/dev", node);
    if (!read_file(attr, expected, sizeof(expected))) {
        // The device was already removed, or this is a failed lookup and
        // not a create/open race. Do not turn a quick ENOENT into a stall.
        if (!created) return -1;
        for (int i = 0; i < 25; ++i) {
            short_sleep();
            if (read_file(attr, expected, sizeof(expected))) goto have_device;
        }
        errno = ENOENT;
        return -1;
    }
have_device:
    // 2.5 seconds is far longer than ueventd needs, yet finite so a genuinely
    // missing node still fails rather than hanging the update.
    for (int i = 0; i < 1250; ++i) {
        int fd = raw_openat(AT_FDCWD, path, flags | O_NOFOLLOW, mode);
        if (fd >= 0) {
            struct stat st;
            char dev_attr[128];
            snprintf(dev_attr, sizeof(dev_attr), "/sys/block/%s/dev", node);
            if (!fstat(fd, &st) && S_ISBLK(st.st_mode) &&
                read_file(dev_attr, current, sizeof(current)) &&
                !strcmp(current, expected) &&
                snprintf(attr, sizeof(attr), "/sys/block/%s/dm/name", node) > 0 &&
                read_file(attr, current, sizeof(current))) {
                return fd;
            }
            close(fd);
        } else if (errno != ENOENT && errno != ENXIO) {
            return -1;
        }
        short_sleep();
    }
    dprintf(2, "skyward: device node timeout: %s\n", path);
    errno = ESTALE;
    return -1;
}

static mode_t mode_arg(int flags, va_list args) {
    if ((flags & O_CREAT) || (flags & O_TMPFILE) == O_TMPFILE) return va_arg(args, mode_t);
    return 0;
}

int open(const char *path, int flags, ...) {
    va_list args;
    va_start(args, flags);
    mode_t mode = mode_arg(flags, args);
    va_end(args);
    if (dm_path(path)) {
        int fd = open_dm(path, flags, mode, 0);
        if (fd >= 0 || errno != ENOENT) return fd;
        return open_dm(path, flags, mode, 1);
    }
    return raw_openat(AT_FDCWD, path, flags, mode);
}

int open64(const char *path, int flags, ...) {
    va_list args;
    va_start(args, flags);
    mode_t mode = mode_arg(flags, args);
    va_end(args);
    if (dm_path(path)) {
        int fd = open_dm(path, flags, mode, 0);
        if (fd >= 0 || errno != ENOENT) return fd;
        return open_dm(path, flags, mode, 1);
    }
    return raw_openat(AT_FDCWD, path, flags, mode);
}

int openat(int dirfd, const char *path, int flags, ...) {
    va_list args;
    va_start(args, flags);
    mode_t mode = mode_arg(flags, args);
    va_end(args);
    if (dirfd == AT_FDCWD && dm_path(path)) {
        int fd = open_dm(path, flags, mode, 0);
        if (fd >= 0 || errno != ENOENT) return fd;
        return open_dm(path, flags, mode, 1);
    }
    return raw_openat(dirfd, path, flags, mode);
}

int openat64(int dirfd, const char *path, int flags, ...) {
    va_list args;
    va_start(args, flags);
    mode_t mode = mode_arg(flags, args);
    va_end(args);
    if (dirfd == AT_FDCWD && dm_path(path)) {
        int fd = open_dm(path, flags, mode, 0);
        if (fd >= 0 || errno != ENOENT) return fd;
        return open_dm(path, flags, mode, 1);
    }
    return raw_openat(dirfd, path, flags, mode);
}

// Bionic's fortified headers call these for the two-argument forms, and
// update_engine uses them for the device it has just created.
int __open_2(const char *path, int flags) {
    return open(path, flags);
}

int __openat_2(int dirfd, const char *path, int flags) {
    return openat(dirfd, path, flags);
}
