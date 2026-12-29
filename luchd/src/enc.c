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
#include "cards.h"
#include "nvenc.h"

// SDR BT.709 said in the stream (VUI / sequence header), as `start.video.color` says it (luch_proto::color::SDR): with
// only the range given, FFmpeg writes no colour description and a receiver guesses the matrix. luch-kms does the same.
#define BT709(c) ((c)->colorspace = AVCOL_SPC_BT709, (c)->color_primaries = AVCOL_PRI_BT709, (c)->color_trc = AVCOL_TRC_BT709)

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

LuchEnc *luch_enc_open(const char *render_node, const char *codec_name, int w, int h, int fps, int kbps, int vbv_ms, const char *profile, char *err, size_t errlen) {
    LuchEnc *e = av_mallocz(sizeof *e);
    int r;
    // Pictures in memory: the software encoders, and NVENC (h264_nvenc, hevc_nvenc, av1_nvenc), which luchd opens only
    // to learn whether luch-kms' would (it encodes on its own GPU, found by NVIDIA's driver, not by a render node).
    int nvenc = luch_is_nvenc(codec_name);
    if (!strcmp(codec_name, "libx264") || !strcmp(codec_name, "libopenh264") || nvenc) {
        const AVCodec *codec = avcodec_find_encoder_by_name(codec_name);
        if (!codec) { snprintf(err, errlen, "%s not available (FFmpeg built without it)", codec_name); goto bad; }
        AVCodecContext *c = e->c = avcodec_alloc_context3(codec);
        c->width = w; c->height = h;
        c->time_base = (AVRational){1, 1000000};
        c->framerate = (AVRational){fps, 1};
        c->pix_fmt = AV_PIX_FMT_YUV420P;
        c->max_b_frames = 0; c->refs = 1;
        c->gop_size = INT16_MAX; c->keyint_min = INT16_MAX;
        c->flags |= AV_CODEC_FLAG_CLOSED_GOP | AV_CODEC_FLAG_LOW_DELAY;
        c->bit_rate = c->rc_max_rate = (int64_t)kbps * 1000;
        c->rc_buffer_size = (int)((int64_t)kbps * vbv_ms);
        c->color_range = AVCOL_RANGE_MPEG; BT709(c);
        AVDictionary *o = NULL;
        if (!strcmp(codec_name, "libx264")) {
            av_dict_set(&o, "preset", "ultrafast", 0);
            av_dict_set(&o, "tune", "zerolatency", 0);
            av_dict_set(&o, "x264-params", "repeat-headers=1:scenecut=0", 0);
            av_dict_set(&o, "forced-idr", "1", 0); // a picture asked to be a keyframe is an IDR
            // x264 has no constrained baseline by that name: its baseline is that.
            if (profile && !strcmp(profile, "constrained_baseline")) profile = "baseline";
        }
        if (nvenc) luch_nvenc_options(&o, profile); // as luch-kms opens it
        else if (profile) av_dict_set(&o, "profile", profile, 0);
        r = avcodec_open2(c, codec, &o);
        av_dict_free(&o);
        if (r < 0) { char what[64]; snprintf(what, sizeof what, "open %s", codec_name); fail(err, errlen, what, r); goto bad; }
        e->pkt = av_packet_alloc();
        return e;
    }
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
    c->rc_buffer_size = (int)((int64_t)kbps * vbv_ms); // one frame's share unless the receiver buffers seconds (Picture::vbv_ms)
    c->color_range = AVCOL_RANGE_MPEG; BT709(c);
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
    const int pass_firmware = !only && luch_gpu_card_exists(); // as luch-kms (cards.h)
    for (int i = 0; i < 8; i++) {
        char path[32];
        snprintf(path, sizeof path, "/dev/dri/card%d", i);
        if (only && i) break;
        int fd = open(only ? only : path, O_RDWR | O_CLOEXEC);
        if (fd < 0) continue;
        if (pass_firmware && luch_card_is_firmware(fd)) { close(fd); continue; }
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

/// Encodes one I420 picture in memory with a software encoder (luch_enc_open with libx264 or libopenh264, at the
/// picture's size). Returns as luch_enc_encode does.
int luch_enc_encode_yuv(LuchEnc *e, const uint8_t *y, int ys, const uint8_t *u, int us, const uint8_t *v, int vs,
                        int64_t pts_us, int force_idr, const uint8_t **out, int *is_key, char *err, size_t errlen) {
    AVFrame *f = av_frame_alloc();
    int r;
    f->format = AV_PIX_FMT_YUV420P;
    f->width = e->c->width; f->height = e->c->height;
    f->data[0] = (uint8_t *)y; f->linesize[0] = ys;
    f->data[1] = (uint8_t *)u; f->linesize[1] = us;
    f->data[2] = (uint8_t *)v; f->linesize[2] = vs;
    f->pts = pts_us;
    if (force_idr) {
        f->pict_type = AV_PICTURE_TYPE_I;
        f->flags |= AV_FRAME_FLAG_KEY;
    }
    // Not reference counted: the encoder copies what it keeps.
    if ((r = avcodec_send_frame(e->c, f)) < 0) { fail(err, errlen, "send_frame", r); goto done; }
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
done:
    av_frame_free(&f);
    return r;
}

// ---------- a still picture: one I420 frame in memory -> H.264 IDRs ----------

void luch_free(void *p) { av_free(p); }

/// Encodes one I420 picture (`w`x`h`, even) `count` times (1 or 2), each an IDR access unit with SPS and PPS in Annex
/// B, at constant quantizer `qp`. `render_node` non-NULL: `codec_name` is a VA-API encoder and the picture is uploaded
/// to a surface (NV12); NULL: a software encoder (libx264, libopenh264) takes it as it is. Returns the bytes in all
/// and points *out at them (av_malloc'ed: luch_free), sizes[i] each unit's; <0 is an error.
int luch_still_encode(const char *render_node, const char *codec_name, int w, int h, const uint8_t *i420, int qp,
                      const char *profile, int count, uint8_t **out, int *sizes, char *err, size_t errlen) {
    AVBufferRef *dev = NULL, *frames = NULL;
    AVCodecContext *c = NULL;
    AVFrame *sw = NULL, *hw = NULL;
    AVPacket *pkt = av_packet_alloc();
    uint8_t *buf = NULL;
    int r, total = 0, got = 0;
    *out = NULL;
    const AVCodec *codec = avcodec_find_encoder_by_name(codec_name);
    if (!codec) { snprintf(err, errlen, "%s not available", codec_name); r = AVERROR_ENCODER_NOT_FOUND; goto done; }
    c = avcodec_alloc_context3(codec);
    c->width = w; c->height = h;
    c->time_base = (AVRational){1, 25};
    c->framerate = (AVRational){25, 1};
    c->gop_size = 1; c->max_b_frames = 0;
    c->color_range = AVCOL_RANGE_MPEG; BT709(c);
    AVDictionary *o = NULL;
    char q[8];
    snprintf(q, sizeof q, "%d", qp);
    if (render_node) {
        if ((r = av_hwdevice_ctx_create(&dev, AV_HWDEVICE_TYPE_VAAPI, render_node, NULL, 0)) < 0) { fail(err, errlen, "vaapi device", r); goto done; }
        frames = av_hwframe_ctx_alloc(dev);
        AVHWFramesContext *f = (AVHWFramesContext *)frames->data;
        f->format = AV_PIX_FMT_VAAPI; f->sw_format = AV_PIX_FMT_NV12; f->width = w; f->height = h; f->initial_pool_size = 0;
        if ((r = av_hwframe_ctx_init(frames)) < 0) { fail(err, errlen, "vaapi frames", r); goto done; }
        c->pix_fmt = AV_PIX_FMT_VAAPI;
        c->hw_frames_ctx = av_buffer_ref(frames);
        av_dict_set(&o, "rc_mode", "CQP", 0);
        av_dict_set(&o, "qp", q, 0);
        av_dict_set(&o, "idr_interval", "0", 0);
        av_dict_set(&o, "sei", "0", 0);
        c->compression_level = 1; // the driver's best quality: a still has time
    } else {
        c->pix_fmt = AV_PIX_FMT_YUV420P;
        if (!strcmp(codec_name, "libx264")) {
            av_dict_set(&o, "qp", q, 0);
            av_dict_set(&o, "preset", "medium", 0);
            av_dict_set(&o, "tune", "stillimage", 0);
            av_dict_set(&o, "x264-params", "keyint=1:repeat-headers=1", 0);
        } else {
            // libopenh264 (Constrained Baseline only): its quantizer held where asked.
            av_dict_set(&o, "rc_mode", "off", 0);
            c->qmin = c->qmax = qp;
        }
    }
    if (profile) av_dict_set(&o, "profile", profile, 0);
    r = avcodec_open2(c, codec, &o);
    av_dict_free(&o);
    if (r < 0) { char what[64]; snprintf(what, sizeof what, "open %s", codec_name); fail(err, errlen, what, r); goto done; }

    sw = av_frame_alloc();
    sw->width = w; sw->height = h;
    sw->format = render_node ? AV_PIX_FMT_NV12 : AV_PIX_FMT_YUV420P;
    if ((r = av_frame_get_buffer(sw, 0)) < 0) { fail(err, errlen, "frame", r); goto done; }
    const uint8_t *Y = i420, *U = i420 + (size_t)w * h, *V = U + (size_t)(w / 2) * (h / 2);
    for (int y = 0; y < h; y++) memcpy(sw->data[0] + (size_t)y * sw->linesize[0], Y + (size_t)y * w, w);
    for (int y = 0; y < h / 2; y++) {
        const uint8_t *u = U + (size_t)y * (w / 2), *v = V + (size_t)y * (w / 2);
        if (render_node) {
            uint8_t *d = sw->data[1] + (size_t)y * sw->linesize[1];
            for (int x = 0; x < w / 2; x++) { d[2 * x] = u[x]; d[2 * x + 1] = v[x]; }
        } else {
            memcpy(sw->data[1] + (size_t)y * sw->linesize[1], u, w / 2);
            memcpy(sw->data[2] + (size_t)y * sw->linesize[2], v, w / 2);
        }
    }
    AVFrame *in = sw;
    if (render_node) {
        hw = av_frame_alloc();
        if ((r = av_hwframe_get_buffer(frames, hw, 0)) < 0) { fail(err, errlen, "vaapi surface", r); goto done; }
        if ((r = av_hwframe_transfer_data(hw, sw, 0)) < 0) { fail(err, errlen, "upload", r); goto done; }
        in = hw;
    }
    for (int i = 0; i < count; i++) {
        in->pts = i;
        in->pict_type = AV_PICTURE_TYPE_I;
        in->flags |= AV_FRAME_FLAG_KEY;
        if ((r = avcodec_send_frame(c, in)) < 0) { fail(err, errlen, "send_frame", r); goto done; }
    }
    if ((r = avcodec_send_frame(c, NULL)) < 0) { fail(err, errlen, "flush", r); goto done; }
    while ((r = avcodec_receive_packet(c, pkt)) == 0) {
        if (got < count) {
            buf = av_realloc(buf, (size_t)total + pkt->size);
            memcpy(buf + total, pkt->data, pkt->size);
            sizes[got++] = pkt->size;
            total += pkt->size;
        }
        av_packet_unref(pkt);
    }
    if (r != AVERROR_EOF) { fail(err, errlen, "receive_packet", r); goto done; }
    if (got < count) { snprintf(err, errlen, "%s gave %d of %d pictures", codec_name, got, count); r = AVERROR_BUG; goto done; }
    *out = buf; buf = NULL;
    r = total;
done:
    av_free(buf);
    av_frame_free(&hw);
    av_frame_free(&sw);
    av_packet_free(&pkt);
    avcodec_free_context(&c);
    av_buffer_unref(&frames);
    av_buffer_unref(&dev);
    return r;
}

/// Whether this FFmpeg has an H.264 decoder (tests: CI's static FFmpeg is encoders only).
int luch_has_h264_decoder(void) { return avcodec_find_decoder(AV_CODEC_ID_H264) != NULL; }

/// Decodes one H.264 access unit (Annex B) with FFmpeg's own decoder (tests: is an encoded still a picture?). Copies
/// its luma, cropped, into `y` (`cap` bytes) and says its size; returns 0, or <0 when it decodes to nothing.
int luch_h264_luma(const uint8_t *au, int n, uint8_t *y, size_t cap, int *w, int *h) {
    const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_H264);
    if (!codec) return AVERROR_DECODER_NOT_FOUND;
    AVCodecContext *c = avcodec_alloc_context3(codec);
    AVPacket *p = av_packet_alloc();
    AVFrame *f = av_frame_alloc();
    int r = avcodec_open2(c, codec, NULL);
    if (r >= 0) {
        p->data = (uint8_t *)au; p->size = n;
        r = avcodec_send_packet(c, p);
        if (r >= 0) r = avcodec_send_packet(c, NULL);
        if (r >= 0) r = avcodec_receive_frame(c, f);
    }
    if (r >= 0) {
        *w = f->width; *h = f->height;
        if ((size_t)f->width * f->height > cap) r = AVERROR(ENOSPC);
        else for (int i = 0; i < f->height; i++) memcpy(y + (size_t)i * f->width, f->data[0] + (size_t)i * f->linesize[0], f->width);
    }
    av_frame_free(&f);
    av_packet_free(&p);
    avcodec_free_context(&c);
    return r < 0 ? r : 0;
}
