#include <fcntl.h>
#include <glob.h>
#include <stdio.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/stat.h>
#include <sys/utsname.h>
#include <unistd.h>

static int contains(const char *path, const char *text) {
    char data[4096];
    int fd = open(path, O_RDONLY);
    if (fd < 0)
        return 0;
    ssize_t n = read(fd, data, sizeof(data) - 1);
    close(fd);
    if (n <= 0)
        return 0;
    data[n] = 0;
    return strstr(data, text) != NULL;
}

static int control_port(void) {
    glob_t names = {0};
    int found = 0;
    if (!glob("/sys/class/virtio-ports/*/name", GLOB_NOSORT, NULL, &names)) {
        for (size_t i = 0; i < names.gl_pathc; i++)
            found += contains(names.gl_pathv[i], "ai.orka.bridge.control");
    }
    globfree(&names);
    return found == 1;
}

static int devices(void) {
    return contains("/sys/block/vda/serial", "bridge-os") &&
           contains("/sys/block/vdb/serial", "bridge-state") &&
           control_port() &&
           contains("/sys/class/misc/hw_random/rng_available", "virtio_rng") &&
           !access("/sys/class/net/eth0", F_OK);
}

static int runtime(void) {
    return contains("/proc/filesystems", "ext4") &&
           !mount("securityfs", "/sys/kernel/security", "securityfs", 0, NULL) &&
           contains("/sys/kernel/security/lsm", "apparmor") &&
           !mount("none", "/cgroup", "cgroup2", 0, NULL) &&
           contains("/cgroup/cgroup.controllers", "memory") &&
           contains("/cgroup/cgroup.controllers", "pids") &&
           !mount("tmpfs", "/layers", "tmpfs", 0, NULL) &&
           !mkdir("/layers/lower", 0700) && !mkdir("/layers/upper", 0700) &&
           !mkdir("/layers/work", 0700) &&
           !mount("overlay", "/merged", "overlay", 0,
                  "lowerdir=/layers/lower,upperdir=/layers/upper,workdir=/layers/work");
}

int main(void) {
    if (getpid() != 1 || mount("devtmpfs", "/dev", "devtmpfs", 0, NULL))
        return 1;
    int console = open("/dev/console", O_WRONLY);
    struct utsname info;
    if (console < 0 || uname(&info) || !strstr(info.release, "-bridge-") ||
        mount("sysfs", "/sys", "sysfs", 0, NULL) ||
        mount("proc", "/proc", "proc", 0, NULL))
        return 2;
    for (int i = 0; i < 50 && !devices(); i++)
        usleep(100000);
    if (!devices())
        return 3;
    if (!runtime())
        return 4;
    int efi = !access("/sys/firmware/efi", F_OK);
    dprintf(console, "BRIDGE_BOOT_OK %s %s efi=%d virtio=ok runtime=ok\n", info.machine, info.release, efi);
    return reboot(RB_POWER_OFF);
}
