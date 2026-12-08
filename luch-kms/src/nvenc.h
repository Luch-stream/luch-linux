// NVENC's options, as luch-kms opens it and luchd opens it to learn whether luch-kms would: one list for both.
// SPDX-License-Identifier: GPL-3.0-or-later
#ifndef LUCH_NVENC_H
#define LUCH_NVENC_H
#include <string.h>
#include <libavutil/dict.h>

/// Whether `codec_name` is one of FFmpeg's NVENC encoders (h264_nvenc, hevc_nvenc, av1_nvenc).
static inline int luch_is_nvenc(const char *codec_name) { return strstr(codec_name, "_nvenc") != NULL; }

/// NVENC's options for a picture at the lowest latency: its fastest preset, tuned for ultra-low latency, CBR without
/// filler bits (a still screen costs no bandwidth), a packet for every picture at once, an IDR for a picture asked to be
/// a keyframe. `profile`: FFmpeg's name of the H.264 profile a sink was promised, NULL for the encoder's own; NVENC has
/// no constrained baseline by that name, its baseline is that.
static inline void luch_nvenc_options(AVDictionary **o, const char *profile) {
    av_dict_set(o, "preset", "p1", 0);
    av_dict_set(o, "tune", "ull", 0);
    av_dict_set(o, "rc", "cbr", 0);
    av_dict_set(o, "cbr_padding", "0", 0);
    av_dict_set(o, "zerolatency", "1", 0);
    av_dict_set(o, "delay", "0", 0);
    av_dict_set(o, "forced-idr", "1", 0);
    if (profile) av_dict_set(o, "profile", !strcmp(profile, "constrained_baseline") ? "baseline" : profile, 0);
}

#endif
