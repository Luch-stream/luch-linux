// Which /dev/dri card shows the screen, as luch-kms looks for it and luchd (luch_display_render) too: one rule for both.
// SPDX-License-Identifier: GPL-3.0-or-later
#ifndef LUCH_CARDS_H
#define LUCH_CARDS_H
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <xf86drm.h>

/// Whether `driver` (as drmGetVersion names it) only keeps the firmware's framebuffer (the boot console) until a GPU's
/// driver takes over: simpledrm stays as a card of its own where NVIDIA's driver runs without modesetting (or, from
/// 545 to 569, without nvidia-drm.fbdev=1), with a "connected" display and a plane showing the console.
static inline int luch_firmware_fb(const char *driver) {
    static const char *fw[] = {"simpledrm", "efidrm", "vesadrm", "ofdrm"};
    for (size_t i = 0; driver && i < sizeof fw / sizeof *fw; i++) if (!strcmp(driver, fw[i])) return 1;
    return 0;
}

/// Whether the card `fd` is a firmware framebuffer's (luch_firmware_fb).
static inline int luch_card_is_firmware(int fd) {
    drmVersionPtr v = drmGetVersion(fd);
    int fw = v && luch_firmware_fb(v->name);
    if (v) drmFreeVersion(v);
    return fw;
}

/// Whether one of /dev/dri/card0..7 is a GPU's, not a firmware framebuffer's: then those are passed over.
static inline int luch_gpu_card_exists(void) {
    for (int i = 0; i < 8; i++) {
        char path[32];
        snprintf(path, sizeof path, "/dev/dri/card%d", i);
        int fd = open(path, O_RDWR | O_CLOEXEC);
        if (fd < 0) continue;
        int fw = luch_card_is_firmware(fd);
        close(fd);
        if (!fw) return 1;
    }
    return 0;
}

#endif
