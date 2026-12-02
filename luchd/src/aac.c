// AAC-LC for a TV with Cast that takes no Opus: FFmpeg's own encoder (built into luchd's static FFmpeg with
// --enable-encoder=aac), 48 kHz stereo, 16-bit interleaved PCM in, raw AAC frames of 1024 samples out (aac.rs adds
// the ADTS header).
#include <libavcodec/avcodec.h>
#include <libavutil/channel_layout.h>
#include <libavutil/opt.h>
#include <stdio.h>
#include <string.h>

typedef struct {
    AVCodecContext *ctx;
    AVFrame *frame;
    AVPacket *pkt;
} LuchAac;

int luch_aac_available(void) { return avcodec_find_encoder_by_name("aac") != NULL; }

static void say(char *err, size_t n, const char *what, int r) {
    char e[128] = "";
    if (r < 0) av_strerror(r, e, sizeof e);
    snprintf(err, n, "%s%s%s", what, r < 0 ? ": " : "", e);
}

void luch_aac_close(LuchAac *a) {
    if (!a) return;
    avcodec_free_context(&a->ctx);
    av_frame_free(&a->frame);
    av_packet_free(&a->pkt);
    av_free(a);
}

LuchAac *luch_aac_open(int rate, int channels, int bps, char *err, size_t n) {
    const AVCodec *c = avcodec_find_encoder_by_name("aac");
    if (!c) {
        say(err, n, "this luchd's FFmpeg has no AAC encoder", 0);
        return NULL;
    }
    LuchAac *a = av_mallocz(sizeof *a);
    if (!a) return NULL;
    a->ctx = avcodec_alloc_context3(c);
    a->frame = av_frame_alloc();
    a->pkt = av_packet_alloc();
    if (!a->ctx || !a->frame || !a->pkt) {
        say(err, n, "out of memory", 0);
        luch_aac_close(a);
        return NULL;
    }
    a->ctx->sample_fmt = AV_SAMPLE_FMT_FLTP;
    a->ctx->sample_rate = rate;
    av_channel_layout_default(&a->ctx->ch_layout, channels);
    a->ctx->bit_rate = bps;
    a->ctx->profile = AV_PROFILE_AAC_LOW;
    a->ctx->time_base = (AVRational){1, rate};
    int r = avcodec_open2(a->ctx, c, NULL);
    if (r < 0) {
        say(err, n, "aac", r);
        luch_aac_close(a);
        return NULL;
    }
    a->frame->nb_samples = a->ctx->frame_size;
    a->frame->format = a->ctx->sample_fmt;
    av_channel_layout_copy(&a->frame->ch_layout, &a->ctx->ch_layout);
    if ((r = av_frame_get_buffer(a->frame, 0)) < 0) {
        say(err, n, "aac frame", r);
        luch_aac_close(a);
        return NULL;
    }
    return a;
}

int luch_aac_frame_size(LuchAac *a) { return a->ctx->frame_size; }

/// One frame of `frame_size` samples (interleaved s16), its first sample at `pts` (samples).
int luch_aac_send(LuchAac *a, const int16_t *pcm, int64_t pts) {
    int r = av_frame_make_writable(a->frame);
    if (r < 0) return r;
    int ch = a->ctx->ch_layout.nb_channels;
    for (int c = 0; c < ch; c++) {
        float *out = (float *)a->frame->data[c];
        for (int i = 0; i < a->frame->nb_samples; i++) out[i] = pcm[i * ch + c] / 32768.0f;
    }
    a->frame->pts = pts;
    return avcodec_send_frame(a->ctx, a->frame);
}

/// The next AAC frame: 1 with it in `out` (its length in `len`, its pts in samples in `pts`), 0 when the encoder
/// wants more, < 0 on an error. `out` stays valid until the next call.
int luch_aac_receive(LuchAac *a, const uint8_t **out, int *len, int64_t *pts) {
    av_packet_unref(a->pkt);
    int r = avcodec_receive_packet(a->ctx, a->pkt);
    if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) return 0;
    if (r < 0) return r;
    *out = a->pkt->data;
    *len = a->pkt->size;
    *pts = a->pkt->pts;
    return 1;
}
