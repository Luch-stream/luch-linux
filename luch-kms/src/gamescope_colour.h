// How gamescope turns an SDR app's colours into an HDR display's when it draws the whole screen itself (the pointer shown,
// a sharpening filter): it bakes the display's own white point, Steam's white point setting and a wider gamut into the
// picture. These matrices let the shader undo it. After gamescope 3.16's calcColorTransform and buildSDRColorimetry
// (color_helpers.cpp, BSD 2-Clause, Copyright (c) 2013-2023 Valve Corporation), written anew.
// SPDX-License-Identifier: GPL-3.0-or-later

typedef struct { double m[3][3]; } M3; // rows
typedef struct { double x, y; } XY;
typedef struct { XY r, g, b, w; } Gamut;

static M3 m3_mul(M3 a, M3 b) {
    M3 o;
    for (int i = 0; i < 3; i++) for (int j = 0; j < 3; j++) { o.m[i][j] = 0; for (int k = 0; k < 3; k++) o.m[i][j] += a.m[i][k] * b.m[k][j]; }
    return o;
}
static M3 m3_inv(M3 a) {
    double (*m)[3] = a.m, d = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) +
                             m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    M3 o;
    for (int i = 0; i < 3; i++) for (int j = 0; j < 3; j++) {
        int a1 = (j + 1) % 3, a2 = (j + 2) % 3, b1 = (i + 1) % 3, b2 = (i + 2) % 3;
        o.m[i][j] = (m[a1][b1] * m[a2][b2] - m[a1][b2] * m[a2][b1]) / d;
    }
    return o;
}
static void m3_vec(M3 a, const double v[3], double o[3]) { for (int i = 0; i < 3; i++) o[i] = a.m[i][0] * v[0] + a.m[i][1] * v[1] + a.m[i][2] * v[2]; }
static void xy_white(XY w, double o[3]) { o[0] = w.x / w.y; o[1] = 1; o[2] = (1 - w.x - w.y) / w.y; }

/// Linear RGB of a gamut to XYZ, its white at luminance 1.
static M3 xyz_from(Gamut g) {
    M3 p = { { { g.r.x, g.g.x, g.b.x }, { g.r.y, g.g.y, g.b.y }, { 1 - g.r.x - g.r.y, 1 - g.g.x - g.g.y, 1 - g.b.x - g.b.y } } };
    double w[3], s[3];
    xy_white(g.w, w); m3_vec(m3_inv(p), w, s);
    for (int i = 0; i < 3; i++) for (int j = 0; j < 3; j++) p.m[i][j] *= s[j];
    return p;
}
static XY uv_between(XY a, XY b, double t) { // mixed in CIE 1976 u'v'
    double da = -2 * a.x + 12 * a.y + 3, db = -2 * b.x + 12 * b.y + 3;
    double u = (4 * a.x / da) * (1 - t) + (4 * b.x / db) * t, v = (9 * a.y / da) * (1 - t) + (9 * b.y / db) * t, n = 6 * u - 16 * v + 12;
    return (XY){ 9 * u / n, 4 * v / n };
}
static Gamut gamut_between(Gamut a, Gamut b, double t) {
    return (Gamut){ uv_between(a.r, b.r, t), uv_between(a.g, b.g, t), uv_between(a.b, b.b, t), uv_between(a.w, b.w, t) };
}

/// The app's linear RGB to the screen's linear BT.2020: `plain`, and `vivid`, which gamescope mixes in (up to `most`) as a
/// colour's saturation goes from 0.7 to 1. `virtual_white` 0,0: none set.
static void gamescope_sdr(Gamut display, XY virtual_white, int in_xyz, double wideness, M3 *plain, M3 *vivid, double *most) {
    static const Gamut BT2020 = { { .708, .292 }, { .170, .797 }, { .131, .046 }, { .3127, .3290 } };
    Gamut wide = { { .6825, .3165 }, { .241, .719 }, { .138, .050 }, display.w }, bt709 = { { .64, .33 }, { .30, .60 }, { .15, .06 }, display.w };
    Gamut app;
    if (display.r.x > .650 && display.r.y < .320) { app = gamut_between(bt709, display, wideness < 0 ? 1 : wideness); *most = 0; }
    else if (wideness < .5) { app = gamut_between(display, wide, wideness < 0 ? 0 : wideness * 2); *most = 1; }
    else { app = wide; *most = 1 - .75 * fmin((wideness - .5) * 2, 1); }
    M3 from2020 = xyz_from(BT2020), to2020 = m3_inv(from2020);
    M3 adapt = { { { 1, 0, 0 }, { 0, 1, 0 }, { 0, 0, 1 } } };
    if (virtual_white.x > .01 && virtual_white.y > .01) {
        double from[3], to[3], one[3] = { 1, 1, 1 }, w[3];
        xy_white(BT2020.w, from); xy_white(virtual_white, to);
        // Bradford's cones unless Steam says plain XYZ. gamescope's whites are not at luminance 1; the gain limit below
        // takes any common factor out.
        static const M3 BRADFORD = { { { .8951, .2664, -.1614 }, { -.7502, 1.7135, .0367 }, { .0389, -.0685, 1.0296 } } };
        M3 cones = in_xyz ? adapt : BRADFORD;
        double cf[3], ct[3];
        m3_vec(cones, from, cf); m3_vec(cones, to, ct);
        for (int i = 0; i < 3; i++) adapt.m[i][i] = ct[i] / cf[i];
        adapt = m3_mul(to2020, m3_mul(m3_inv(cones), m3_mul(adapt, m3_mul(cones, from2020))));
        m3_vec(adapt, one, w);
        double top = fmax(w[0], fmax(w[1], w[2]));
        for (int i = 0; i < 3; i++) for (int j = 0; j < 3; j++) adapt.m[i][j] /= top;
    }
    *plain = m3_mul(adapt, m3_mul(to2020, xyz_from(app)));
    *vivid = m3_mul(adapt, m3_mul(to2020, xyz_from(display)));
}
