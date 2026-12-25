// A game's frames straight from the game (luch-vkcap's Vulkan layer), ahead of the screen: the socket the layer
// connects to, its buffers as textures, and the newest frame. Included by kms.c, whose egl_import and Source it uses.
// SPDX-License-Identifier: GPL-3.0-or-later
#include "../../luch-vkcap/vkcap.h"
#include "gamescope.h"
#include "layout.h"
#include "pointer.h"
#include <linux/sync_file.h>
#include <stddef.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/un.h>

typedef struct {
    int listener, fd; uid_t uid; uint32_t app, colour, nits; int always;
    Source s[VKCAP_BUFFERS]; uint64_t gen;
    VASurfaceID va[VKCAP_BUFFERS]; // the same buffers for the encoder itself (efc.h), VA_INVALID_ID for none
    int held, next, next_sync;     // the buffer shown last (kept for a repeat), the newest one not shown yet, its sync file
    int64_t next_present, seen_at; // µs
    int done;                      // the held frame's sync file, for when its drawing ended
} Game;

/// Listens for `uid`'s games: only that user's processes are let in.
static void game_listen(Game *g, uid_t uid) {
    memset(g, 0, sizeof *g);
    for (int i = 0; i < VKCAP_BUFFERS; i++) g->va[i] = VA_INVALID_ID;
    g->fd = g->listener = g->held = g->next = g->next_sync = g->done = -1; g->uid = uid;
    g->always = getenv("LUCH_KMS_GAMES_ALWAYS") != NULL;
    struct sockaddr_un a = { .sun_family = AF_UNIX };
    const char *name = getenv("LUCH_VKCAP_SOCKET"); // for a test beside a show
    int n = snprintf(a.sun_path + 1, sizeof a.sun_path - 1, "%s-%u", name ? name : "luch-vkcap", (unsigned)uid);
    int s = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
    if (s >= 0 && bind(s, (struct sockaddr *)&a, offsetof(struct sockaddr_un, sun_path) + 1 + n) == 0 && listen(s, 4) == 0) g->listener = s;
    else { fprintf(stderr, "luch-kms: no frames from games: %s\n", strerror(errno)); if (s >= 0) close(s); }
}

static void game_drop_buffers(Game *g, EGLDisplay d) {
    for (int i = 0; i < VKCAP_BUFFERS; i++) if (g->s[i].tex) { glDeleteTextures(1, &g->s[i].tex); eglDestroyImage(d, g->s[i].img); close(g->s[i].fd); }
    memset(g->s, 0, sizeof g->s);
    for (int i = 0; i < VKCAP_BUFFERS; i++) {
        if (g->va[i] != VA_INVALID_ID) vaDestroySurfaces(efc.dpy, &g->va[i], 1);
        g->va[i] = VA_INVALID_ID;
    }
    if (g->next_sync >= 0) close(g->next_sync);
    g->held = g->next = g->next_sync = -1; g->gen = 0; g->seen_at = 0;
}

static void game_release(Game *g, int i) {
    VkcapMsg m = { .type = VKCAP_RELEASE, .index = i, .gen = g->gen };
    if (i >= 0 && g->fd >= 0) (void)!send(g->fd, &m, sizeof m, MSG_NOSIGNAL | MSG_DONTWAIT);
}

static void game_buffers(Game *g, EGLDisplay d, const VkcapMsg *m, int *fds, int n) {
    game_drop_buffers(g, d);
    if (n != VKCAP_BUFFERS || m->count != VKCAP_BUFFERS || !m->w || !m->h || m->w > 8192 || m->h > 8192) return;
    for (int i = 0; i < n; i++) {
        EGLImage img = egl_import(d, fds[i], m->fourcc, m->w, m->h, m->modifier, 1, &m->offset[i], &m->pitch[i]);
        if (img == EGL_NO_IMAGE) { fprintf(stderr, "luch-kms: a game's buffers do not import: %s\n", import_why); game_drop_buffers(g, d); return; }
        // Only a picture already in the stream's own colour: the encoder changes the matrix, not the transfer.
        if (m->colour == (uint32_t)efc.hdr) g->va[i] = efc_import(fds[i], m->fourcc, m->w, m->h, m->modifier, m->offset[i], m->pitch[i]);
        Source *s = &g->s[i];
        s->img = img; s->fd = fds[i]; fds[i] = -1; s->w = m->w; s->h = m->h;
        glGenTextures(1, &s->tex); glBindTexture(GL_TEXTURE_EXTERNAL_OES, s->tex);
        glTexParameteri(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        img_to_tex(GL_TEXTURE_EXTERNAL_OES, img);
    }
    atomic_store(&layer_display, m->display);
    g->gen = m->gen; g->app = m->app; g->colour = m->colour; g->nits = 0;
    fprintf(stderr, "luch-kms: frames from the game itself (app %u), %ux%u, %s, modifier 0x%llx\n", m->app, m->w, m->h, m->colour ? "HDR" : "SDR", (unsigned long long)m->modifier);
}

/// Takes in what the game sent; the newest frame wins, the ones it passes go back.
static void game_hear(Game *g, EGLDisplay d, int64_t now) {
    if (g->listener < 0) return;
    int c = accept4(g->listener, NULL, NULL, SOCK_CLOEXEC | SOCK_NONBLOCK);
    if (c >= 0) {
        struct ucred who; socklen_t len = sizeof who;
        if (getsockopt(c, SOL_SOCKET, SO_PEERCRED, &who, &len) || who.uid != g->uid) close(c);
        else { if (g->fd >= 0) close(g->fd); game_drop_buffers(g, d); g->fd = c; }
    }
    while (g->fd >= 0) {
        VkcapMsg m; char ctl[CMSG_SPACE(sizeof(int) * VKCAP_BUFFERS)];
        struct iovec io = { &m, sizeof m };
        struct msghdr h = { .msg_iov = &io, .msg_iovlen = 1, .msg_control = ctl, .msg_controllen = sizeof ctl };
        ssize_t r = recvmsg(g->fd, &h, MSG_DONTWAIT | MSG_CMSG_CLOEXEC);
        if (r < 0 && (errno == EAGAIN || errno == EINTR)) return;
        int fds[VKCAP_BUFFERS], n = 0;
        for (struct cmsghdr *x = r > 0 ? CMSG_FIRSTHDR(&h) : NULL; x; x = CMSG_NXTHDR(&h, x))
            if (x->cmsg_level == SOL_SOCKET && x->cmsg_type == SCM_RIGHTS) {
                n = (x->cmsg_len - CMSG_LEN(0)) / sizeof(int);
                memcpy(fds, CMSG_DATA(x), n * sizeof(int));
            }
        if (r != (ssize_t)sizeof m) { for (int i = 0; i < n; i++) close(fds[i]); close(g->fd); g->fd = -1; game_drop_buffers(g, d); return; }
        if (m.type == VKCAP_BUFS) game_buffers(g, d, &m, fds, n);
        else if (m.type == VKCAP_FRAME && m.gen == g->gen && g->gen && m.index < VKCAP_BUFFERS) {
            if (g->next >= 0) game_release(g, g->next);
            if (g->next_sync >= 0) close(g->next_sync);
            g->next = m.index; g->next_sync = -1; g->next_present = m.present_ns / 1000; g->seen_at = now; g->nits = m.nits;
            if (n) { g->next_sync = fds[0]; fds[0] = -1; }
        }
        for (int i = 0; i < n; i++) if (fds[i] >= 0) close(fds[i]);
    }
}

/// Whether the game draws now and has the screen to itself (otherwise the screen is taken, as without a game).
/// LUCH_KMS_GAMES_ALWAYS=1: whatever is on the screen, and never the screen itself, for a test.
static int game_live(const Game *g, int64_t now) {
    uint32_t alone = atomic_load(&alone_app);
    // A pointer we can draw over the game's frame ourselves (pointer.h) takes nothing from it.
    int bare = pointer_ours() || !atomic_load(&steam_pointer);
    return g->fd >= 0 && g->gen && g->seen_at && now - g->seen_at < 250000 &&
           (g->always || (alone && bare && (!g->app || g->app == alone)));
}

/// The picture to send now as the encoder's own surface, when it is of the encoder's size.
static VASurfaceID game_surface(const Game *g, int W, int H) {
    int i = g->next >= 0 ? g->next : g->held;
    return i >= 0 && g->s[i].w == W && g->s[i].h == H ? g->va[i] : VA_INVALID_ID;
}

/// Until the game's drawing of the held picture is done.
static void game_wait(const Game *g) {
    struct pollfd p = { .fd = g->done, .events = POLLIN };
    if (g->done >= 0) poll(&p, 1, 100);
}

/// The game's picture to send now: its newest, else the last one again. The GPU waits for the game's own work on it
/// (without a display `d`: the caller waits, game_wait).
static Source *game_take(Game *g, EGLDisplay d, int64_t *present) {
    *present = 0;
    if (g->next >= 0) {
        if (g->held >= 0) game_release(g, g->held);
        g->held = g->next; g->next = -1; *present = g->next_present;
        if (g->done >= 0) close(g->done);
        g->done = g->next_sync >= 0 ? fcntl(g->next_sync, F_DUPFD_CLOEXEC, 0) : -1;
        if (d == EGL_NO_DISPLAY && g->next_sync >= 0) { close(g->next_sync); g->next_sync = -1; }
        if (g->next_sync >= 0) {
            const EGLAttrib a[] = { EGL_SYNC_NATIVE_FENCE_FD_ANDROID, g->next_sync, EGL_NONE };
            EGLSync s = eglCreateSync(d, EGL_SYNC_NATIVE_FENCE_ANDROID, a); // takes the file
            if (s != EGL_NO_SYNC) { eglWaitSync(d, s, 0); eglDestroySync(d, s); }
            else { struct pollfd p = { .fd = g->next_sync, .events = POLLIN }; poll(&p, 1, 100); close(g->next_sync); }
            g->next_sync = -1;
        }
    }
    return g->held >= 0 ? &g->s[g->held] : NULL;
}

/// When the GPU finished the held frame (µs, CLOCK_MONOTONIC), 0 when unknown.
static int64_t game_ready(const Game *g) {
    struct sync_fence_info f[8]; memset(f, 0, sizeof f);
    struct sync_file_info i = { .num_fences = 8, .sync_fence_info = (uintptr_t)f };
    if (g->done < 0 || ioctl(g->done, SYNC_IOC_FILE_INFO, &i) || i.status != 1) return 0;
    uint64_t t = 0;
    for (uint32_t k = 0; k < i.num_fences && k < 8; k++) if (f[k].timestamp_ns > t) t = f[k].timestamp_ns;
    return t / 1000;
}
