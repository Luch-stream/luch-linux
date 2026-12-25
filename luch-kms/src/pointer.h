// The pointer over a game whose own frames go out: gamescope draws it, the game does not. Its picture and place come from
// the X display the game is on (gamescope has one for Steam and others for games), as gamescope itself takes them. A
// thread keeps them current; the encode loop reads what is there and waits for nothing. Included by kms.c.
// SPDX-License-Identifier: GPL-3.0-or-later
// The little of xcb/xfixes.h used here (the protocol's own layout), so building luch-kms needs no header more.
typedef struct {
    uint8_t type, pad0; uint16_t sequence; uint32_t length;
    int16_t x, y; uint16_t width, height, xhot, yhot; uint32_t serial; uint8_t pad1[8];
} FixesImage;
typedef struct { unsigned int sequence; } FixesCookie;
enum { FIXES_CURSOR_NOTIFY = 1, FIXES_DISPLAY_CURSOR = 1 };

#define POINTER_MOST 256 // a side of its picture

/// The game's X display plus one as its layer tells it, 0 when none does; gamescope's word comes first.
static _Atomic uint32_t layer_display;
static uint32_t pointer_display(void) { uint32_t d = atomic_load(&focused_display); return d ? d : atomic_load(&layer_display); }
static struct {
    int ready, visible, w, h, hx, hy; uint64_t serial; // ready: followed; `serial`: of the picture, another for each
    float x, y, ww, wh;                         // its place in the game's window, and the window's size
    uint32_t px[POINTER_MOST * POINTER_MOST];   // premultiplied ARGB
} pointer = { .ww = 1, .wh = 1 };
static pthread_mutex_t pointer_lock = PTHREAD_MUTEX_INITIALIZER;

#define XPOINTER(X) X(query_pointer) X(query_pointer_reply) X(get_geometry) X(get_geometry_reply) X(get_file_descriptor) \
    X(get_extension_data)
static struct {
#define X(n) __typeof__(xcb_##n) *n;
    XPOINTER(X)
#undef X
    xcb_extension_t *xfixes_id;
    FixesCookie (*fixes_version)(xcb_connection_t *, uint32_t, uint32_t);
    void *(*fixes_version_reply)(xcb_connection_t *, FixesCookie, xcb_generic_error_t **);
    xcb_void_cookie_t (*fixes_select)(xcb_connection_t *, xcb_window_t, uint32_t);
    FixesCookie (*fixes_image)(xcb_connection_t *);
    FixesImage *(*fixes_image_reply)(xcb_connection_t *, FixesCookie, xcb_generic_error_t **);
    uint32_t *(*fixes_image_pixels)(const FixesImage *);
} xp;

static void pointer_picture(xcb_connection_t *c) {
    FixesImage *r = xp.fixes_image_reply(c, xp.fixes_image(c), NULL);
    if (!r) return;
    pthread_mutex_lock(&pointer_lock);
    if (r->width && r->height && r->width <= POINTER_MOST && r->height <= POINTER_MOST) {
        memcpy(pointer.px, xp.fixes_image_pixels(r), (size_t)r->width * r->height * 4);
        pointer.w = r->width; pointer.h = r->height; pointer.hx = r->xhot; pointer.hy = r->yhot;
    } else pointer.w = pointer.h = 0;
    pointer.serial++;
    pthread_mutex_unlock(&pointer_lock);
    free(r);
}

static void pointer_follow(xcb_connection_t *c, uint32_t display) {
    const xcb_query_extension_reply_t *ext = xp.get_extension_data(c, xp.xfixes_id);
    xcb_window_t root = x.setup_roots_iterator(x.get_setup(c)).data->root;
    xcb_intern_atom_reply_t *a = x.intern_atom_reply(c, x.intern_atom(c, 0, strlen(ATOMS[A_CURSOR]), ATOMS[A_CURSOR]), NULL);
    xcb_atom_t seen = a ? a->atom : 0;
    free(a);
    if (!ext || !ext->present || !seen) return;
    free(xp.fixes_version_reply(c, xp.fixes_version(c, 4, 0), NULL));
    const uint32_t mask = XCB_EVENT_MASK_PROPERTY_CHANGE;
    x.change_window_attributes(c, root, XCB_CW_EVENT_MASK, &mask);
    xp.fixes_select(c, root, FIXES_DISPLAY_CURSOR);
    pointer_picture(c);
    int look = 1, visible = 0;
    int64_t measured = 0;
    xcb_window_t of = 0;
    while (pointer_display() == display && !x.connection_has_error(c)) {
        if (look) visible = x_number(c, x.get_property(c, 0, root, seen, XCB_ATOM_ANY, 0, 1), 0) != 0;
        look = 0;
        xcb_window_t w = atomic_load(&focused_window);
        int64_t now = mono_us();
        float ww = 0, wh = 0;
        if (w != of || now - measured > 250000) {
            of = w; measured = now;
            xcb_get_geometry_reply_t *g = w ? xp.get_geometry_reply(c, xp.get_geometry(c, w), NULL) : NULL;
            if (!g) g = xp.get_geometry_reply(c, xp.get_geometry(c, root), NULL); // not a window of this display
            if (g) { ww = g->width; wh = g->height; }
            free(g);
        }
        xcb_query_pointer_reply_t *p = visible && w ? xp.query_pointer_reply(c, xp.query_pointer(c, w), NULL) : NULL;
        int in_root = !p;
        if (visible && !p) p = xp.query_pointer_reply(c, xp.query_pointer(c, root), NULL);
        pthread_mutex_lock(&pointer_lock);
        if (ww > 0 && wh > 0) { pointer.ww = ww; pointer.wh = wh; }
        if (p) { pointer.x = in_root ? p->root_x : p->win_x; pointer.y = in_root ? p->root_y : p->win_y; }
        pointer.visible = p != NULL; pointer.ready = 1;
        pthread_mutex_unlock(&pointer_lock);
        free(p);
        x.flush(c);
        // Its place every 2 ms while it shows; hidden, X says when that changes.
        xcb_generic_event_t *e = x.poll_for_event(c);
        if (!e) {
            struct pollfd p = { .fd = xp.get_file_descriptor(c), .events = POLLIN };
            poll(&p, 1, visible ? 2 : 200);
            e = x.poll_for_event(c);
        }
        int picture = 0;
        for (; e; e = x.poll_for_event(c)) {
            int type = e->response_type & 0x7f;
            if (type == XCB_PROPERTY_NOTIFY) look |= ((xcb_property_notify_event_t *)e)->atom == seen;
            else picture |= type == ext->first_event + FIXES_CURSOR_NOTIFY;
            free(e);
        }
        if (picture) pointer_picture(c);
    }
}

static void *pointer_watch(void *arg) {
    syscall(SYS_setresuid, -1, (uid_t)(uintptr_t)arg, -1); // as gamescope_watch
    for (;;) {
        uint32_t d = pointer_display();
        if (d) {
            char name[16]; snprintf(name, sizeof name, ":%u", d - 1);
            xcb_connection_t *c = x.connect(name, NULL);
            if (!x.connection_has_error(c)) pointer_follow(c, d);
            x.disconnect(c);
            pthread_mutex_lock(&pointer_lock); pointer.visible = pointer.ready = 0; pthread_mutex_unlock(&pointer_lock);
        }
        usleep(200000);
    }
    return NULL;
}

/// After gamescope_start, whose libxcb it uses. Without the libraries: 0, and the pointer counts as something over the game.
static int pointer_start(uid_t uid) {
    void *lib = x.connect ? dlopen("libxcb.so.1", RTLD_NOW | RTLD_LOCAL) : NULL, *fixes = lib ? dlopen("libxcb-xfixes.so.0", RTLD_NOW | RTLD_LOCAL) : NULL;
    if (!fixes || !x.poll_for_event) return 0;
#define X(n) if (!(xp.n = (__typeof__(xp.n))dlsym(lib, "xcb_" #n))) return 0;
    XPOINTER(X)
#undef X
#define F(field, name) if (!(xp.field = (__typeof__(xp.field))dlsym(fixes, "xcb_xfixes_" name))) return 0;
    F(xfixes_id, "id") F(fixes_version, "query_version") F(fixes_version_reply, "query_version_reply") F(fixes_select, "select_cursor_input")
    F(fixes_image, "get_cursor_image") F(fixes_image_reply, "get_cursor_image_reply") F(fixes_image_pixels, "get_cursor_image_cursor_image")
#undef F
    pthread_t t;
    if (pthread_create(&t, NULL, pointer_watch, (void *)(uintptr_t)uid)) return 0;
    pthread_detach(t);
    return 1;
}

/// The pointer now: 1 with its rectangle on the game's frame and its picture as a texture (`tex`, made anew when the
/// picture changes; the shader samples external textures, so the pixels go in through an EGL image), 0 when it is hidden.
static int pointer_take(EGLDisplay d, float rect[4], GLuint *tex) {
    static uint64_t had; static GLuint mine, plain; static EGLImage img = EGL_NO_IMAGE;
    static uint8_t rgba[POINTER_MOST * POINTER_MOST * 4];
    int w = 0, h = 0, fresh = 0;
    pthread_mutex_lock(&pointer_lock);
    int on = pointer.visible && pointer.w > 0;
    if (on) {
        w = pointer.w; h = pointer.h;
        pointer_rect(pointer.x, pointer.y, pointer.hx, pointer.hy, w, h, pointer.ww, pointer.wh, rect);
        if (tex && had != pointer.serial) {
            had = pointer.serial; fresh = 1;
            for (int i = 0; i < w * h; i++) {
                uint32_t p = pointer.px[i];
                rgba[4 * i] = p >> 16; rgba[4 * i + 1] = p >> 8; rgba[4 * i + 2] = p; rgba[4 * i + 3] = p >> 24;
            }
        }
    }
    pthread_mutex_unlock(&pointer_lock);
    if (fresh) {
        if (img != EGL_NO_IMAGE) { glDeleteTextures(1, &mine); eglDestroyImage(d, img); glDeleteTextures(1, &plain); mine = 0; }
        glGenTextures(1, &plain); glBindTexture(GL_TEXTURE_2D, plain);
        glTexStorage2D(GL_TEXTURE_2D, 1, GL_RGBA8, w, h);
        glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
        glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, w, h, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
        img = eglCreateImage(d, eglGetCurrentContext(), EGL_GL_TEXTURE_2D, (EGLClientBuffer)(uintptr_t)plain, NULL);
        if (img == EGL_NO_IMAGE) {
            fprintf(stderr, "luch-kms: no pointer over the game (EGL error 0x%x)\n", eglGetError());
            glDeleteTextures(1, &plain);
        } else {
            glGenTextures(1, &mine); glBindTexture(GL_TEXTURE_EXTERNAL_OES, mine);
            glTexParameteri(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            img_to_tex(GL_TEXTURE_EXTERNAL_OES, img);
        }
    }
    if (tex) { *tex = mine; return on && mine; }
    return on;
}

/// Whether we draw the pointer over a game's frame ourselves now.
static int pointer_ours(void) {
    pthread_mutex_lock(&pointer_lock); int r = pointer.ready; pthread_mutex_unlock(&pointer_lock);
    return r;
}

/// The game's window's size, 0 when not known.
static void pointer_window(int *w, int *h) {
    pthread_mutex_lock(&pointer_lock);
    *w = pointer.ready ? (int)pointer.ww : 0; *h = pointer.ready ? (int)pointer.wh : 0;
    pthread_mutex_unlock(&pointer_lock);
}
