// What the Vulkan layer in a game (layer.c) and luch-kms say to each other, over an abstract SOCK_SEQPACKET socket
// "\0luch-vkcap-<uid>" (a Steam game's container shares the network namespace, not $XDG_RUNTIME_DIR).
// SPDX-License-Identifier: GPL-3.0-or-later
#ifndef LUCH_VKCAP_H
#define LUCH_VKCAP_H
#include <stdint.h>
#define VKCAP_BUFFERS 4
enum { VKCAP_BUFS = 1, VKCAP_FRAME = 2, VKCAP_RELEASE = 3 };
typedef struct {
    uint32_t type, index;       // FRAME, RELEASE: the buffer
    uint32_t w, h, fourcc, count; // BUFS: `count` buffers, a DMA-BUF each in SCM_RIGHTS
    uint64_t modifier;
    uint32_t offset[VKCAP_BUFFERS], pitch[VKCAP_BUFFERS];
    uint64_t gen;               // of the buffers: a RELEASE or FRAME of older ones is dropped
    uint32_t app, spare;         // BUFS: the game's Steam id (SteamAppId), 0 unknown
    int64_t present_ns;         // FRAME: CLOCK_MONOTONIC at vkQueuePresentKHR; its sync file in SCM_RIGHTS
} VkcapMsg;
#endif
