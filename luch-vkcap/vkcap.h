// What the Vulkan layer in a game (layer.c) and luch-kms say to each other, over an abstract SOCK_SEQPACKET socket
// "\0luch-vkcap-<uid>" (a Steam game's container shares the network namespace, not $XDG_RUNTIME_DIR).
// SPDX-License-Identifier: GPL-3.0-or-later
#ifndef LUCH_VKCAP_H
#define LUCH_VKCAP_H
#include <stdint.h>
#define VKCAP_BUFFERS 4
// What the pixels mean: sRGB; BT.2020 in PQ (HDR10); BT.709 linear light, 1.0 being 80 cd/m² (scRGB).
enum { VKCAP_SDR = 0, VKCAP_PQ = 1, VKCAP_LINEAR = 2 };
enum { VKCAP_BUFS = 1, VKCAP_FRAME = 2, VKCAP_RELEASE = 3 };
typedef struct {
    uint32_t type, index;       // FRAME, RELEASE: the buffer
    uint32_t w, h, fourcc, count; // BUFS: `count` buffers, a DMA-BUF each in SCM_RIGHTS
    uint64_t modifier;
    uint32_t offset[VKCAP_BUFFERS], pitch[VKCAP_BUFFERS];
    uint64_t gen;               // of the buffers: a RELEASE or FRAME of older ones is dropped
    uint32_t app;               // BUFS: the game's Steam id (SteamAppId), 0 unknown
    uint32_t colour;            // BUFS: VKCAP_SDR, VKCAP_PQ or VKCAP_LINEAR
    uint32_t nits;              // FRAME: an HDR game's brightest (vkSetHdrMetadataEXT), 0 unknown
    uint32_t display;           // BUFS: the X display the game is on, plus one; 0 unknown (an older layer)
    int64_t present_ns;         // FRAME: CLOCK_MONOTONIC at vkQueuePresentKHR; its sync file in SCM_RIGHTS
} VkcapMsg;
#endif
