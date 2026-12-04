// Low-latency encoder: DMA-BUF (NV12, any modifier) -> VA-API surface (zero copy) -> h264_vaapi or av1_vaapi.
// Settings follow Sunshine: async_depth=1, no B-frames, one reference, infinite GOP + IDR on demand,
// VBR with a one-frame VBV. AV1 gets the same; FFmpeg writes its sequence header into every key frame, and takes the
// low-power entrypoint by itself where that is the only one (Intel). SPDX-License-Identifier: GPL-3.0-or-later
#include <drm_fourcc.h>
#include <fcntl.h>
#include <xf86drm.h>
#include <xf86drmMode.h>
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_drm.h>
#include <libavutil/opt.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <time.h>

static double now_ms(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1e3 + t.tv_nsec / 1e6; }
static double t_map, t_send; static int t_n;

typedef struct LuchEnc {
    AVBufferRef *drm_dev, *va_dev, *drm_frames, *va_frames;
    AVCodecContext *c;
    AVPacket *pkt;
    uint8_t *out;
    size_t out_cap;
    int64_t pts;
} LuchEnc;

void luch_enc_close(LuchEnc *e) {
    if (!e) return;
    avcodec_free_context(&e->c);
    av_packet_free(&e->pkt);
    av_buffer_unref(&e->drm_frames);
    av_buffer_unref(&e->va_frames);
    av_buffer_unref(&e->va_dev);
    av_buffer_unref(&e->drm_dev);
    av_free(e->out);
    av_free(e);
}

static int fail(char *err, size_t n, const char *what, int r) {
    char s[128];
    av_strerror(r, s, sizeof s);
    snprintf(err, n, "%s: %s", what, s);
    return r;
}

LuchEnc *luch_enc_open(const char *render_node, const char *codec_name, int w, int h, int fps, int kbps, const char *profile, char *err, size_t errlen) {
    LuchEnc *e = av_mallocz(sizeof *e);
    int r;
    if ((r = av_hwdevice_ctx_create(&e->drm_dev, AV_HWDEVICE_TYPE_DRM, render_node, NULL, 0)) < 0) { fail(err, errlen, "drm device", r); goto bad; }
    if ((r = av_hwdevice_ctx_create_derived(&e->va_dev, AV_HWDEVICE_TYPE_VAAPI, e->drm_dev, 0)) < 0) { fail(err, errlen, "vaapi device", r); goto bad; }

    e->drm_frames = av_hwframe_ctx_alloc(e->drm_dev);
    AVHWFramesContext *df = (AVHWFramesContext *)e->drm_frames->data;
    df->format = AV_PIX_FMT_DRM_PRIME; df->sw_format = AV_PIX_FMT_NV12; df->width = w; df->height = h;
    if ((r = av_hwframe_ctx_init(e->drm_frames)) < 0) { fail(err, errlen, "drm frames", r); goto bad; }

    e->va_frames = av_hwframe_ctx_alloc(e->va_dev);
    AVHWFramesContext *vf = (AVHWFramesContext *)e->va_frames->data;
    vf->format = AV_PIX_FMT_VAAPI; vf->sw_format = AV_PIX_FMT_NV12; vf->width = w; vf->height = h; vf->initial_pool_size = 0;
    if ((r = av_hwframe_ctx_init(e->va_frames)) < 0) { fail(err, errlen, "vaapi frames", r); goto bad; }

    const AVCodec *codec = avcodec_find_encoder_by_name(codec_name);
    if (!codec) { snprintf(err, errlen, "%s not available (FFmpeg too old or built without it)", codec_name); goto bad; }
    AVCodecContext *c = e->c = avcodec_alloc_context3(codec);
    c->width = w; c->height = h;
    c->time_base = (AVRational){1, 1000000}; // pts in microseconds
    c->framerate = (AVRational){fps, 1};
    c->pix_fmt = AV_PIX_FMT_VAAPI;
    c->hw_frames_ctx = av_buffer_ref(e->va_frames);
    c->max_b_frames = 0; c->refs = 1;
    c->gop_size = INT16_MAX; c->keyint_min = INT16_MAX;
    c->flags |= AV_CODEC_FLAG_CLOSED_GOP | AV_CODEC_FLAG_LOW_DELAY;
    c->flags2 |= AV_CODEC_FLAG2_FAST;
    c->bit_rate = c->rc_max_rate = (int64_t)kbps * 1000;
    c->rc_buffer_size = (int)((int64_t)kbps * 1000 / fps); // one-frame VBV: no frame overshoots the link
    c->color_range = AVCOL_RANGE_MPEG;
    // Fastest driver preset (target usage 7), as ALVR uses on Intel: less motion search on the EUs.
    const char *cl = getenv("LUCH_CL");
    c->compression_level = cl ? atoi(cl) : 7;
    AVDictionary *o = NULL;
    av_dict_set(&o, "async_depth", "1", 0);
    av_dict_set(&o, "rc_mode", "VBR", 0);
    av_dict_set(&o, "idr_interval", "2147483647", 0);
    av_dict_set(&o, "sei", "0", 0);
    // A Miracast sink was promised a profile in M4 (Samsung decodes Constrained Baseline only).
    if (profile) av_dict_set(&o, "profile", profile, 0);
    r = avcodec_open2(c, codec, &o);
    av_dict_free(&o);
    if (r < 0) { char what[64]; snprintf(what, sizeof what, "open %s", codec_name); fail(err, errlen, what, r); goto bad; }
    e->pkt = av_packet_alloc();
    return e;
bad:
    luch_enc_close(e);
    return NULL;
}

/// The render node of the GPU that shows the screen: the first /dev/dri/cardN with a plane on (or LUCH_KMS_CARD), as
/// luch-kms picks it. Its encoders are the ones `fast` mode has. Returns 0 when no card shows anything.
int luch_display_render(char *out, size_t n) {
    const char *only = getenv("LUCH_KMS_CARD");
    for (int i = 0; i < 8; i++) {
        char path[32];
        snprintf(path, sizeof path, "/dev/dri/card%d", i);
        if (only && i) break;
        int fd = open(only ? only : path, O_RDWR | O_CLOEXEC);
        if (fd < 0) continue;
        drmSetClientCap(fd, DRM_CLIENT_CAP_UNIVERSAL_PLANES, 1);
        int on = 0;
        drmModePlaneRes *pr = drmModeGetPlaneResources(fd);
        for (uint32_t k = 0; pr && k < pr->count_planes && !on; k++) {
            drmModePlane *p = drmModeGetPlane(fd, pr->planes[k]);
            on = p && p->fb_id;
            if (p) drmModeFreePlane(p);
        }
        if (pr) drmModeFreePlaneResources(pr);
        drmDevicePtr dev = NULL;
        int found = on && drmGetDevice2(fd, 0, &dev) == 0 && dev && (dev->available_nodes & (1 << DRM_NODE_RENDER)) &&
                    dev->nodes[DRM_NODE_RENDER];
        if (found) snprintf(out, n, "%s", dev->nodes[DRM_NODE_RENDER]);
        if (dev) drmFreeDevice(&dev);
        close(fd);
        if (found) return 1;
    }
    return 0;
}

static void free_desc(void *opaque, uint8_t *data) { (void)opaque; av_free(data); }

/// Encodes one NV12 DMA-BUF frame. On success returns the packet size and points *out at it
/// (valid until the next call); 0 means the encoder produced nothing; <0 is an error.
int luch_enc_encode(LuchEnc *e, int fd, uint64_t modifier, uint32_t off0, uint32_t pitch0,
                    uint32_t off1, uint32_t pitch1, int64_t pts_us, int force_idr,
                    const uint8_t **out, int *is_key, char *err, size_t errlen) {
    int r;
    off_t size = lseek(fd, 0, SEEK_END);
    AVDRMFrameDescriptor *d = av_mallocz(sizeof *d);
    d->nb_objects = 1;
    d->objects[0].fd = fd;
    d->objects[0].size = size > 0 ? (size_t)size : 0;
    d->objects[0].format_modifier = modifier;
    d->nb_layers = 1;
    d->layers[0].format = DRM_FORMAT_NV12;
    d->layers[0].nb_planes = 2;
    d->layers[0].planes[0] = (AVDRMPlaneDescriptor){0, off0, pitch0};
    d->layers[0].planes[1] = (AVDRMPlaneDescriptor){0, off1, pitch1};

    AVFrame *src = av_frame_alloc(), *dst = av_frame_alloc();
    src->format = AV_PIX_FMT_DRM_PRIME;
    src->width = e->c->width; src->height = e->c->height;
    src->data[0] = (uint8_t *)d;
    src->buf[0] = av_buffer_create((uint8_t *)d, sizeof *d, free_desc, NULL, 0);
    src->hw_frames_ctx = av_buffer_ref(e->drm_frames);

    dst->format = AV_PIX_FMT_VAAPI;
    dst->hw_frames_ctx = av_buffer_ref(e->va_frames);
    double t0 = now_ms();
    if ((r = av_hwframe_map(dst, src, AV_HWFRAME_MAP_READ)) < 0) { fail(err, errlen, "map dmabuf->vaapi", r); goto done; }
    dst->pts = pts_us;
    if (force_idr) {
        dst->pict_type = AV_PICTURE_TYPE_I;
        dst->flags |= AV_FRAME_FLAG_KEY;
    }
    double t1 = now_ms();
    if ((r = avcodec_send_frame(e->c, dst)) < 0) { fail(err, errlen, "send_frame", r); goto done; }
    r = 0;
    while (avcodec_receive_packet(e->c, e->pkt) == 0) {
        if ((size_t)(r + e->pkt->size) > e->out_cap) {
            e->out_cap = (size_t)(r + e->pkt->size) * 2;
            e->out = av_realloc(e->out, e->out_cap);
        }
        memcpy(e->out + r, e->pkt->data, e->pkt->size);
        r += e->pkt->size;
        *is_key = !!(e->pkt->flags & AV_PKT_FLAG_KEY);
        av_packet_unref(e->pkt);
    }
    *out = e->out;
    double t2 = now_ms();
    if (getenv("LUCH_PROBE")) {
        t_map += t1 - t0; t_send += t2 - t1; t_n++;
        if (t_n == 60) { fprintf(stderr, "[probe] enc: map %.2f ms, send+receive %.2f ms\n", t_map / t_n, t_send / t_n); t_map = t_send = 0; t_n = 0; }
    }
done:
    av_frame_free(&dst); // unmaps the VA surface; the DMA-BUF stays owned by the caller
    av_frame_free(&src);
    return r;
}
