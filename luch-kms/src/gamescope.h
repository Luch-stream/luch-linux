// What gamescope has on the screen: the game alone, or something over it (Steam's menu, a notification, the performance
// overlay). By gamescope's own rule: it draws those windows while their opacity is not 0, and names the focused app on
// its first X display's root window. A thread waits for the changes, so nothing is asked while nothing changes.
// SPDX-License-Identifier: GPL-3.0-or-later
#include <dlfcn.h>
#include <pthread.h>
#include <stdatomic.h>
#include <sys/syscall.h>
#include <xcb/xcb.h>

#define STEAM_APP 769 // Steam's own interface

/// The app whose picture alone is on the screen, 0 for none: another one, Steam, something over it, or no gamescope. The
/// pointer is told apart (steam_pointer, and pointer.h for the game's own X display).
static _Atomic uint32_t alone_app;
/// The app in focus, whatever lies over it, and its window; 0 for none.
static _Atomic uint32_t focused_app, focused_window;
/// The X display that window is on, plus one; 0 unknown. And how gamescope fits a window to the screen: 0, its own choice.
static _Atomic uint32_t focused_display, scaler;
/// Whether the pointer shows on Steam's own X display.
static _Atomic int steam_pointer;
/// Whether the focused app draws in HDR, -1 while no gamescope says.
static _Atomic int app_hdr = -1;
/// The brightness gamescope gives an SDR app's white on an HDR display, cd/m² (the "SDR content brightness" slider).
static _Atomic uint32_t sdr_white = 203;
/// Steam's colour settings gamescope bakes into an SDR app's picture there: the white point (0,0 none), how wide a gamut, and
/// whether the white is adapted in plain XYZ (Bradford's cones otherwise).
static struct { float white[2], wide; int xyz; } steam_colour = { { 0, 0 }, -1, 0 };
static pthread_mutex_t steam_colour_lock = PTHREAD_MUTEX_INITIALIZER;

#define XCB(X) X(connect) X(connection_has_error) X(disconnect) X(get_setup) X(setup_roots_iterator) X(intern_atom) \
    X(intern_atom_reply) X(get_property) X(get_property_reply) X(get_property_value) X(get_property_value_length) \
    X(query_tree) X(query_tree_reply) X(query_tree_children) X(query_tree_children_length) X(get_window_attributes) \
    X(get_window_attributes_reply) X(change_window_attributes) X(flush) X(wait_for_event) X(poll_for_event)
static struct {
#define X(n) __typeof__(xcb_##n) *n;
    XCB(X)
#undef X
} x;

enum { A_FOCUS, A_OVERLAY, A_EXTERNAL, A_OPACITY, A_HDR, A_CURSOR, A_WHITE, A_VIRTUAL, A_WIDE, A_ADAPT, A_WINDOW, A_DISPLAY, A_SCALER, A_COUNT };
static const char *const ATOMS[A_COUNT] = { "GAMESCOPE_FOCUSED_APP_GFX", "STEAM_OVERLAY", "GAMESCOPE_EXTERNAL_OVERLAY", "_NET_WM_WINDOW_OPACITY",
    "GAMESCOPE_COLOR_APP_WANTS_HDR_FEEDBACK", "GAMESCOPE_CURSOR_VISIBLE_FEEDBACK", "GAMESCOPE_SDR_ON_HDR_CONTENT_BRIGHTNESS",
    "GAMESCOPE_DISPLAY_VIRTUAL_WHITE", "GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS", "GAMESCOPE_COLOR_CHROMATIC_ADAPTATION_MODE",
    "GAMESCOPE_FOCUSED_WINDOW", "GAMESCOPE_FOCUS_DISPLAY", "GAMESCOPE_NEW_SCALING_SCALER" };

static uint32_t x_number(xcb_connection_t *c, xcb_get_property_cookie_t k, uint32_t otherwise) {
    xcb_get_property_reply_t *r = x.get_property_reply(c, k, NULL);
    uint32_t v = r && r->format == 32 && x.get_property_value_length(r) >= 4 ? *(uint32_t *)x.get_property_value(r) : otherwise;
    free(r);
    return v;
}

/// `n` floats, which gamescope's settings carry as their bits; `v` stays as it is where the property is not set.
static void x_floats(xcb_connection_t *c, xcb_window_t root, xcb_atom_t at, int n, float *v) {
    xcb_get_property_reply_t *r = at ? x.get_property_reply(c, x.get_property(c, 0, root, at, XCB_ATOM_ANY, 0, n), NULL) : NULL;
    if (r && r->format == 32 && x.get_property_value_length(r) >= 4 * n) memcpy(v, x.get_property_value(r), 4 * n);
    free(r);
}

/// Everything asked at once: one round trip to X for the windows' list, one for all of them.
static uint32_t gamescope_look(xcb_connection_t *c, xcb_window_t root, const xcb_atom_t *a) {
    uint32_t focus = x_number(c, x.get_property(c, 0, root, a[A_FOCUS], XCB_ATOM_ANY, 0, 1), 0);
    atomic_store(&app_hdr, x_number(c, x.get_property(c, 0, root, a[A_HDR], XCB_ATOM_ANY, 0, 1), 0) != 0);
    uint32_t bits = x_number(c, x.get_property(c, 0, root, a[A_WHITE], XCB_ATOM_ANY, 0, 1), 0); float white;
    memcpy(&white, &bits, sizeof white);
    atomic_store(&sdr_white, white >= 20 && white <= 2000 ? (uint32_t)(white + 0.5f) : 203);
    float virtual[2] = { 0, 0 }, wide = -1;
    x_floats(c, root, a[A_VIRTUAL], 2, virtual); x_floats(c, root, a[A_WIDE], 1, &wide);
    pthread_mutex_lock(&steam_colour_lock);
    memcpy(steam_colour.white, virtual, sizeof virtual); steam_colour.wide = wide;
    steam_colour.xyz = a[A_ADAPT] && x_number(c, x.get_property(c, 0, root, a[A_ADAPT], XCB_ATOM_ANY, 0, 1), 1) == 0;
    pthread_mutex_unlock(&steam_colour_lock);
    atomic_store(&steam_pointer, x_number(c, x.get_property(c, 0, root, a[A_CURSOR], XCB_ATOM_ANY, 0, 1), 0) != 0);
    atomic_store(&focused_app, focus);
    atomic_store(&focused_window, x_number(c, x.get_property(c, 0, root, a[A_WINDOW], XCB_ATOM_ANY, 0, 1), 0));
    // ":1" in the bytes of a number.
    uint32_t on = x_number(c, x.get_property(c, 0, root, a[A_DISPLAY], XCB_ATOM_ANY, 0, 1), 0), digit = on >> 8 & 0xff;
    atomic_store(&focused_display, (on & 0xff) == ':' && digit >= '0' && digit <= '9' && !(on >> 16 & 0xff) ? digit - '0' + 1 : 0);
    atomic_store(&scaler, x_number(c, x.get_property(c, 0, root, a[A_SCALER], XCB_ATOM_ANY, 0, 1), 0));
    int over = 0;
    xcb_query_tree_reply_t *t = x.query_tree_reply(c, x.query_tree(c, root), NULL);
    if (!t) return 0;
    int n = x.query_tree_children_length(t);
    const xcb_window_t *w = x.query_tree_children(t);
    struct Asked { xcb_get_property_cookie_t p[3]; xcb_get_window_attributes_cookie_t m; } *k = calloc(n + 1, sizeof *k);
    const uint32_t mask = XCB_EVENT_MASK_PROPERTY_CHANGE;
    for (int i = 0; i < n; i++) {
        x.change_window_attributes(c, w[i], XCB_CW_EVENT_MASK, &mask);
        for (int j = 0; j < 3; j++) k[i].p[j] = x.get_property(c, 0, w[i], a[A_OVERLAY + j], XCB_ATOM_ANY, 0, 1);
        k[i].m = x.get_window_attributes(c, w[i]);
    }
    for (int i = 0; i < n; i++) {
        uint32_t is = x_number(c, k[i].p[0], 0) | x_number(c, k[i].p[1], 0), opacity = x_number(c, k[i].p[2], UINT32_MAX);
        xcb_get_window_attributes_reply_t *m = x.get_window_attributes_reply(c, k[i].m, NULL);
        if (is && opacity && m && m->map_state == XCB_MAP_STATE_VIEWABLE) over = 1;
        free(m);
    }
    free(k); free(t);
    return over || focus == STEAM_APP ? 0 : focus;
}

static void *gamescope_watch(void *arg) {
    // X lets in the user it runs as, told by the socket's effective uid; root asks as them. The raw call: glibc's would
    // change every thread.
    syscall(SYS_setresuid, -1, (uid_t)(uintptr_t)arg, -1);
    xcb_connection_t *c = NULL; xcb_window_t root = 0; xcb_atom_t a[A_COUNT];
    for (int n = 0; n < 4 && !root; n++) {
        const char *only = getenv("LUCH_KMS_DISPLAY"); // for a test: gamescope's X display
        char name[16]; snprintf(name, sizeof name, ":%d", n);
        if (only) snprintf(name, sizeof name, "%s", only);
        c = x.connect(name, NULL);
        if (!x.connection_has_error(c)) {
            for (int i = 0; i < A_COUNT; i++) {
                xcb_intern_atom_reply_t *r = x.intern_atom_reply(c, x.intern_atom(c, i == A_FOCUS, strlen(ATOMS[i]), ATOMS[i]), NULL);
                a[i] = r ? r->atom : 0; free(r);
            }
            xcb_window_t w = x.setup_roots_iterator(x.get_setup(c)).data->root;
            if (a[A_FOCUS] && x_number(c, x.get_property(c, 0, w, a[A_FOCUS], XCB_ATOM_ANY, 0, 1), 0)) root = w;
        }
        if (!root) x.disconnect(c);
    }
    if (!root) return NULL; // not gamescope: the screen, as ever
    const uint32_t mask = XCB_EVENT_MASK_PROPERTY_CHANGE | XCB_EVENT_MASK_SUBSTRUCTURE_NOTIFY;
    x.change_window_attributes(c, root, XCB_CW_EVENT_MASK, &mask);
    x.flush(c);
    fprintf(stderr, "luch-kms: watching gamescope for what is on the screen\n");
    for (int look = 1;;) {
        if (look) {
            uint32_t app = gamescope_look(c, root, a);
            if (app != atomic_exchange(&alone_app, app)) {
                if (app) fprintf(stderr, "luch-kms: app %u has the screen to itself\n", app);
                else fprintf(stderr, "luch-kms: Steam or something over the game is on the screen\n");
            }
        }
        look = 0;
        xcb_generic_event_t *e = x.wait_for_event(c);
        if (!e) break; // X went away
        for (; e; e = x.poll_for_event(c)) {
            int type = e->response_type & 0x7f;
            if (type == XCB_PROPERTY_NOTIFY) {
                xcb_atom_t at = ((xcb_property_notify_event_t *)e)->atom;
                for (int i = 0; i < A_COUNT; i++) look |= at == a[i];
            } else look |= type == XCB_CREATE_NOTIFY || type == XCB_MAP_NOTIFY || type == XCB_UNMAP_NOTIFY || type == XCB_DESTROY_NOTIFY;
            free(e);
        }
    }
    atomic_store(&alone_app, 0); atomic_store(&focused_app, 0); atomic_store(&app_hdr, -1);
    x.disconnect(c);
    return NULL;
}

static void gamescope_start(uid_t uid) {
    void *lib = dlopen("libxcb.so.1", RTLD_NOW | RTLD_LOCAL);
    if (!lib) return;
#define X(n) if (!(x.n = (__typeof__(x.n))dlsym(lib, "xcb_" #n))) return;
    XCB(X)
#undef X
    pthread_t t;
    if (pthread_create(&t, NULL, gamescope_watch, (void *)(uintptr_t)uid) == 0) pthread_detach(t);
}
