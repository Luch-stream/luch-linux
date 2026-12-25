// Where things lie on the picture, as plain sums (luch-kms' tests drive them): planes a display turns, the game's part of
// the screen, the pointer over a game's own frame. Included by kms.c.
// SPDX-License-Identifier: GPL-3.0-or-later

typedef struct { int64_t x, y, w, h; } Rect;

/// A plane's rectangle on a `sw`x`sh` screen as it lies on the upright picture, for a plane KMS turns by `rot`
/// (DRM_MODE_ROTATE_*, counter-clockwise: a Steam Deck's portrait panel, whose planes gamescope turns by 270).
static Rect upright_rect(uint64_t rot, int sw, int sh, Rect r) {
    switch (rot) {
    case DRM_MODE_ROTATE_90: return (Rect){ sh - (r.y + r.h), r.x, r.h, r.w };
    case DRM_MODE_ROTATE_180: return (Rect){ sw - (r.x + r.w), sh - (r.y + r.h), r.w, r.h };
    case DRM_MODE_ROTATE_270: return (Rect){ r.y, sw - (r.x + r.w), r.h, r.w };
    default: return r;
    }
}

/// The turn all planes share, 0 when they differ or one is mirrored.
static uint64_t common_turn(const uint64_t *rot, int n) {
    uint64_t t = n ? rot[0] : DRM_MODE_ROTATE_0;
    for (int i = 1; i < n; i++) if (rot[i] != t) return 0;
    return t == DRM_MODE_ROTATE_0 || t == DRM_MODE_ROTATE_90 || t == DRM_MODE_ROTATE_180 || t == DRM_MODE_ROTATE_270 ? t : 0;
}

/// Layer `i`'s place on the picture (0..1: x, y, w, h) on a panel that turns its planes. The picture is the bottom plane
/// alone, the game without its bars, as before anything lay over it; what lies over it keeps its place on the screen,
/// the whole screen pressed into that picture: Steam's menu comes in full and the picture keeps its shape.
static void panel_place(int i, Rect r, int uw, int uh, float out[4]) {
    if (!i) { out[0] = out[1] = 0; out[2] = out[3] = 1; return; }
    out[0] = (float)r.x / uw; out[1] = (float)r.y / uh; out[2] = (float)r.w / uw; out[3] = (float)r.h / uh;
}

/// Where a `w`x`h` window lies on a `uw`x`uh` screen, fitted and centred as gamescope does.
static Rect fitted(int w, int h, int uw, int uh) {
    if (w <= 0 || h <= 0 || uw <= 0 || uh <= 0) return (Rect){ 0, 0, uw, uh };
    Rect r = { 0, 0, uw, uh };
    if ((int64_t)w * uh > (int64_t)uw * h) r.h = ((int64_t)uw * h + w / 2) / w;
    else r.w = ((int64_t)uh * w + h / 2) / h;
    r.x = (uw - r.w) / 2; r.y = (uh - r.h) / 2;
    return r;
}

/// The pointer's rectangle on a game's frame (0..1): its place in the game's window (`ww`x`wh`), the hot spot there.
static void pointer_rect(float x, float y, int hx, int hy, int w, int h, float ww, float wh, float out[4]) {
    if (ww < 1 || wh < 1) { ww = wh = 1; }
    out[0] = (x - hx) / ww; out[1] = (y - hy) / wh; out[2] = w / ww; out[3] = h / wh;
}

/// Whether the pointer's own move is worth a picture: along with the game's frames it goes anyway, so only once the game
/// has been quiet for longer than a frame, and at most one a `slot` (µs). An extra picture would hold up the game's next.
static int pointer_due(int64_t now, int64_t game_frame, int64_t last_out, int64_t slot) {
    return now - game_frame >= 20000 && now - last_out >= slot;
}
