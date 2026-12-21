/*
 * The Luch tile in Phosh's quick settings, as the GNOME extension's: on while this screen is shown on a TV, the TV's
 * name under it; a tap stops the show, or shows the screen on the TV shown last (the first Luch receiver, else the
 * first TV that mirrors); the arrow (or a long press) opens the list of TVs, each with Show or Stop. Everything goes
 * through luchd's D-Bus API (docs/dbus.md); the choices are in luch-tile.c.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

#include "luch-quick-setting.h"
#include "luch-tile.h"

#include <gio/gdesktopappinfo.h>
#include <gmodule.h>
#include <gtk/gtk.h>
#include <json-glib/json-glib.h>

#define LUCH_NAME "dev.luch.Luch1"
#define LUCH_PATH "/dev/luch/Luch1"
#define LUCH_IFACE "dev.luch.Luch1"
#define APP_ID "dev.luch.Luch.desktop"
#define ICON "luch-symbolic"
/* Mirror returns once the show is set up: the screen-sharing dialog may come first, however long it takes. */
#define MIRROR_TIMEOUT_MS G_MAXINT

typedef struct {
  GtkWidget       *self; /* not a reference: the state is the widget's */
  GtkWidget       *icon;
  GtkWidget       *page;
  GtkWidget       *stack;
  GtkWidget       *list;
  GtkWidget       *empty_label;
  GtkWidget       *empty_button;
  GCancellable    *cancel;
  GDBusProxy      *proxy;
  GPtrArray       *rows;
  GStrv            sources;
  char            *last_id;
  GHashTable      *steps; /* id -> MirrorProgress' words while that show is on its way */
  guint            serial;
  const LuchWords *w;
} State;

static gpointer parent_class;
static GQuark state_quark;

static State *
state_of (gpointer self)
{
  return g_object_get_qdata (G_OBJECT (self), state_quark);
}

static void
state_free (State *s)
{
  g_clear_object (&s->cancel);
  g_clear_object (&s->proxy);
  g_clear_pointer (&s->rows, g_ptr_array_unref);
  g_clear_pointer (&s->sources, g_strfreev);
  g_free (s->last_id);
  g_clear_pointer (&s->steps, g_hash_table_unref);
  g_free (s);
}

/* Phosh's type `name`, registered already or by its exported getter. */
static GType
phosh_type (const char *name, const char *getter)
{
  GType type = g_type_from_name (name);
  GModule *program;
  gpointer sym = NULL;

  if (type != G_TYPE_INVALID)
    return type;
  program = g_module_open (NULL, 0);
  if (program && g_module_symbol (program, getter, &sym) && sym)
    type = ((GType (*) (void)) sym) ();
  if (program)
    g_module_close (program);
  return type;
}

/* A property set only where this Phosh has it (older ones lack some). */
static void
set_if (gpointer object, const char *property, const GValue *value)
{
  if (g_object_class_find_property (G_OBJECT_GET_CLASS (object), property))
    g_object_set_property (G_OBJECT (object), property, value);
}

static void
set_string (gpointer object, const char *property, const char *text)
{
  GValue v = G_VALUE_INIT;

  g_value_init (&v, G_TYPE_STRING);
  g_value_set_string (&v, text);
  set_if (object, property, &v);
  g_value_unset (&v);
}

/* ---- telling the person ---- */

static void
notify (State *s, const char *title, const char *body)
{
  GDBusConnection *bus = s->proxy ? g_dbus_proxy_get_connection (s->proxy) : NULL;

  if (bus == NULL)
    return;
  g_dbus_connection_call (bus, "org.freedesktop.Notifications", "/org/freedesktop/Notifications",
                          "org.freedesktop.Notifications", "Notify",
                          g_variant_new ("(susssasa{sv}i)", s->w->title, 0, "luch", title, body ? body : "",
                                         NULL, NULL, -1),
                          NULL, G_DBUS_CALL_FLAGS_NONE, -1, NULL, NULL, NULL);
}

/* Luch's window: pairing with a TV's code, sending files, every setting. */
static void
open_app (void)
{
  g_autoptr (GDesktopAppInfo) app = g_desktop_app_info_new (APP_ID);
  g_autoptr (GError) err = NULL;

  if (app && g_app_info_launch (G_APP_INFO (app), NULL, NULL, &err))
    return;
  g_clear_error (&err);
  if (!g_spawn_command_line_async ("luch-gui", &err))
    g_warning ("Luch's window did not open: %s", err->message);
}

static void
on_daemon_started (GObject *source, GAsyncResult *res, gpointer data)
{
  GtkWidget *self = data;
  g_autoptr (GError) err = NULL;
  g_autofree char *out = NULL, *errout = NULL;

  if (!g_subprocess_communicate_utf8_finish (G_SUBPROCESS (source), res, &out, &errout, &err)) {
    if (!g_error_matches (err, G_IO_ERROR, G_IO_ERROR_CANCELLED))
      notify (state_of (self), state_of (self)->w->no_daemon, err->message);
  } else if (!g_subprocess_get_successful (G_SUBPROCESS (source))) {
    notify (state_of (self), state_of (self)->w->no_daemon, errout ? g_strstrip (errout) : NULL);
  }
  g_object_unref (self);
}

static void
start_daemon (State *s)
{
  g_autoptr (GError) err = NULL;
  g_autoptr (GSubprocess) p = g_subprocess_new (G_SUBPROCESS_FLAGS_STDOUT_PIPE | G_SUBPROCESS_FLAGS_STDERR_PIPE,
                                                &err, "systemctl", "--user", "start", "luchd.service", NULL);

  if (p == NULL) {
    notify (s, s->w->no_daemon, err->message);
    return;
  }
  g_subprocess_communicate_utf8_async (p, NULL, s->cancel, on_daemon_started, g_object_ref (s->self));
}

/* ---- luchd's answers ---- */

static void render (State *s);
static void refresh (State *s);
static gboolean locked (State *s);

typedef struct {
  GtkWidget *self;
  char      *id;
  char      *name;
} Call;

static Call *
call_new (State *s, const char *id)
{
  Call *c = g_new0 (Call, 1);

  c->self = g_object_ref (s->self);
  c->id = g_strdup (id);
  for (guint i = 0; s->rows && i < s->rows->len; i++) {
    LuchRow *r = g_ptr_array_index (s->rows, i);
    if (g_strcmp0 (r->id, id) == 0) {
      c->name = g_strdup (r->name);
      break;
    }
  }
  if (c->name == NULL)
    c->name = g_strdup (s->w->title);
  return c;
}

static void
call_free (Call *c)
{
  g_object_unref (c->self);
  g_free (c->id);
  g_free (c->name);
  g_free (c);
}

/* A refusal: a TV that asks for its code gets Luch's window, which asks for it; any other is told. */
static void
on_called (GObject *source, GAsyncResult *res, gpointer data)
{
  Call *c = data;
  g_autoptr (GError) err = NULL;
  g_autoptr (GVariant) ret = g_dbus_proxy_call_finish (G_DBUS_PROXY (source), res, &err);

  /* Refresh and the like (no TV named) fail quietly. */
  if (ret == NULL && c->id && !g_error_matches (err, G_IO_ERROR, G_IO_ERROR_CANCELLED)) {
    State *s = state_of (c->self);
    g_autofree char *reason = luch_reason (err->message);
    g_autofree char *title = g_strdup_printf (s->w->failed, c->name);

    if (luch_was_cancelled (reason)) {
      /* The person closed the screen picker: nothing to tell them. */
    } else if (luch_asks_for_pairing (reason)) {
      notify (s, title, s->w->pair_in_app);
      /* Not behind the lock screen (the phone locked while the TV answered). */
      if (!locked (s))
        open_app ();
    } else {
      notify (s, title, reason);
    }
  }
  call_free (c);
}

static void
call_luchd (State *s, const char *method, GVariant *args, int timeout, const char *id)
{
  if (s->proxy == NULL) {
    if (args)
      g_variant_unref (g_variant_ref_sink (args));
    return;
  }
  g_dbus_proxy_call (s->proxy, method, args, G_DBUS_CALL_FLAGS_NO_AUTO_START, timeout, s->cancel, on_called,
                     call_new (s, id));
}

/*
 * On the lock screen Phosh keeps the tiles but forbids their pages (can-show-status FALSE): there a show can be
 * stopped, nothing else; whoever holds a locked phone must not put its screen on a TV.
 */
static gboolean
locked (State *s)
{
  gboolean can = TRUE;

  if (g_object_class_find_property (G_OBJECT_GET_CLASS (s->self), "can-show-status"))
    g_object_get (s->self, "can-show-status", &can, NULL);
  return !can;
}

static void
act (State *s, LuchAction *a)
{
  if (locked (s) && a->what != LUCH_DO_STOP)
    return;
  switch (a->what) {
  case LUCH_DO_START_DAEMON:
    start_daemon (s);
    break;
  case LUCH_DO_STOP:
    if (a->id) {
      call_luchd (s, "StopMirror", g_variant_new ("(s)", a->id), -1, a->id);
      break;
    }
    for (guint i = 0; s->rows && i < s->rows->len; i++) {
      LuchRow *r = g_ptr_array_index (s->rows, i);
      if (r->mirroring)
        call_luchd (s, "StopMirror", g_variant_new ("(s)", r->id), -1, r->id);
    }
    break;
  case LUCH_DO_MIRROR:
    g_free (s->last_id);
    s->last_id = g_strdup (a->id);
    call_luchd (s, "Mirror", g_variant_new ("(ss)", a->id, a->source), MIRROR_TIMEOUT_MS, a->id);
    break;
  case LUCH_DO_OPEN:
    g_signal_emit_by_name (s->self, "show-status");
    break;
  case LUCH_DO_APP:
    open_app ();
    break;
  case LUCH_DO_NOTHING:
  default:
    break;
  }
}

typedef struct {
  GtkWidget *self;
  guint      serial;
  GVariant  *receivers;
  char      *devices;
} Refresh;

static void
refresh_free (Refresh *r)
{
  g_object_unref (r->self);
  g_clear_pointer (&r->receivers, g_variant_unref);
  g_free (r->devices);
  g_free (r);
}

/* A step outlives no show: a show stopped on its way sends no last step. The rows carry their own. */
static void
forget_ended_steps (State *s)
{
  GHashTableIter iter;
  gpointer id;

  g_hash_table_iter_init (&iter, s->steps);
  while (g_hash_table_iter_next (&iter, &id, NULL)) {
    gboolean on = FALSE;
    for (guint i = 0; s->rows && i < s->rows->len; i++) {
      LuchRow *r = g_ptr_array_index (s->rows, i);
      if (r->mirroring && g_str_equal (r->id, id))
        on = TRUE;
    }
    if (!on)
      g_hash_table_iter_remove (&iter);
  }
  for (guint i = 0; s->rows && i < s->rows->len; i++) {
    LuchRow *r = g_ptr_array_index (s->rows, i);
    g_free (r->step);
    r->step = g_strdup (g_hash_table_lookup (s->steps, r->id));
  }
}

static void
on_sources (GObject *source, GAsyncResult *res, gpointer data)
{
  Refresh *r = data;
  g_autoptr (GError) err = NULL;
  g_autoptr (GVariant) ret = g_dbus_proxy_call_finish (G_DBUS_PROXY (source), res, &err);
  State *s;

  if (g_error_matches (err, G_IO_ERROR, G_IO_ERROR_CANCELLED)) {
    refresh_free (r);
    return;
  }
  s = state_of (r->self);
  if (r->serial == s->serial) {
    g_clear_pointer (&s->rows, g_ptr_array_unref);
    s->rows = luch_rows_parse (r->receivers, r->devices);
    g_clear_pointer (&s->sources, g_strfreev);
    /* An older luchd has no Sources: every way is tried. */
    if (ret && g_variant_is_of_type (ret, G_VARIANT_TYPE ("(as)")))
      g_variant_get (ret, "(^as)", &s->sources);
    forget_ended_steps (s);
    render (s);
  }
  refresh_free (r);
}

static void
on_devices (GObject *source, GAsyncResult *res, gpointer data)
{
  Refresh *r = data;
  g_autoptr (GError) err = NULL;
  g_autoptr (GVariant) ret = g_dbus_proxy_call_finish (G_DBUS_PROXY (source), res, &err);

  if (g_error_matches (err, G_IO_ERROR, G_IO_ERROR_CANCELLED)) {
    refresh_free (r);
    return;
  }
  if (ret && g_variant_is_of_type (ret, G_VARIANT_TYPE ("(s)")))
    g_variant_get (ret, "(s)", &r->devices);
  g_dbus_proxy_call (G_DBUS_PROXY (source), "Sources", NULL, G_DBUS_CALL_FLAGS_NO_AUTO_START, -1,
                     state_of (r->self)->cancel, on_sources, r);
}

static void
on_receivers (GObject *source, GAsyncResult *res, gpointer data)
{
  Refresh *r = data;
  g_autoptr (GError) err = NULL;

  r->receivers = g_dbus_proxy_call_finish (G_DBUS_PROXY (source), res, &err);
  if (g_error_matches (err, G_IO_ERROR, G_IO_ERROR_CANCELLED)) {
    refresh_free (r);
    return;
  }
  if (err)
    g_debug ("Receivers: %s", err->message);
  g_dbus_proxy_call (G_DBUS_PROXY (source), "Devices", NULL, G_DBUS_CALL_FLAGS_NO_AUTO_START, -1,
                     state_of (r->self)->cancel, on_devices, r);
}

static gboolean
daemon_running (State *s)
{
  g_autofree char *owner = s->proxy ? g_dbus_proxy_get_name_owner (s->proxy) : NULL;

  return owner != NULL;
}

/* The rows again; the newest refresh wins. */
static void
refresh (State *s)
{
  Refresh *r;

  s->serial++;
  if (!daemon_running (s)) {
    g_hash_table_remove_all (s->steps);
    g_clear_pointer (&s->rows, g_ptr_array_unref);
    s->rows = g_ptr_array_new_with_free_func ((GDestroyNotify) luch_row_free);
    render (s);
    return;
  }
  r = g_new0 (Refresh, 1);
  r->self = g_object_ref (s->self);
  r->serial = s->serial;
  g_dbus_proxy_call (s->proxy, "Receivers", NULL, G_DBUS_CALL_FLAGS_NO_AUTO_START, -1, s->cancel, on_receivers, r);
}

static void
set_step (State *s, const char *id, const char *say)
{
  if (say)
    g_hash_table_insert (s->steps, g_strdup (id), g_strdup (say));
  else
    g_hash_table_remove (s->steps, id);
  for (guint i = 0; s->rows && i < s->rows->len; i++) {
    LuchRow *r = g_ptr_array_index (s->rows, i);
    if (g_str_equal (r->id, id)) {
      g_free (r->step);
      r->step = g_strdup (say);
    }
  }
  render (s);
}

static void
on_luchd_signal (GDBusProxy *proxy, const char *sender, const char *signal, GVariant *params, gpointer data)
{
  State *s = state_of (data);

  if (g_str_equal (signal, "ReceiversChanged") || g_str_equal (signal, "LevelsChanged")) {
    refresh (s);
  } else if (g_str_equal (signal, "MirrorProgress") && g_variant_is_of_type (params, G_VARIANT_TYPE ("(ss)"))) {
    const char *id, *json;
    g_autoptr (JsonParser) parser = json_parser_new ();
    JsonNode *root;

    g_variant_get (params, "(&s&s)", &id, &json);
    if (!json_parser_load_from_data (parser, json, -1, NULL))
      return;
    root = json_parser_get_root (parser);
    if (root && JSON_NODE_HOLDS_OBJECT (root)) {
      JsonObject *o = json_node_get_object (root);
      const char *step = json_object_get_string_member_with_default (o, "step", NULL);
      const char *say = json_object_get_string_member_with_default (o, "say", NULL);
      gboolean done = g_strcmp0 (step, "on") == 0 || g_strcmp0 (step, "failed") == 0;

      set_step (s, id, done ? NULL : say);
    }
  } else if (g_str_equal (signal, "MirrorFailed") && g_variant_is_of_type (params, G_VARIANT_TYPE ("(ss)"))) {
    const char *id, *reason;
    Call *c;
    g_autofree char *title = NULL;

    g_variant_get (params, "(&s&s)", &id, &reason);
    c = call_new (s, id);
    title = g_strdup_printf (s->w->failed, c->name);
    notify (s, title, reason);
    call_free (c);
    set_step (s, id, NULL);
  }
}

static void
on_name_owner (GObject *proxy, GParamSpec *pspec, gpointer data)
{
  refresh (state_of (data));
}

static void
on_proxy (GObject *source, GAsyncResult *res, gpointer data)
{
  GtkWidget *self = data;
  g_autoptr (GError) err = NULL;
  GDBusProxy *proxy = g_dbus_proxy_new_for_bus_finish (res, &err);
  State *s;

  if (proxy == NULL) {
    if (!g_error_matches (err, G_IO_ERROR, G_IO_ERROR_CANCELLED))
      g_warning ("No session bus for Luch: %s", err->message);
    g_object_unref (self);
    return;
  }
  s = state_of (self);
  s->proxy = proxy;
  g_signal_connect_object (proxy, "g-signal", G_CALLBACK (on_luchd_signal), self, 0);
  g_signal_connect_object (proxy, "notify::g-name-owner", G_CALLBACK (on_name_owner), self, 0);
  refresh (s);
  g_object_unref (self);
}

/* ---- the tile and its page ---- */

static void
on_row_button (GtkButton *button, gpointer data)
{
  State *s = state_of (data);
  const char *id = g_object_get_data (G_OBJECT (button), "luch-id");

  for (guint i = 0; s->rows && i < s->rows->len; i++) {
    LuchRow *r = g_ptr_array_index (s->rows, i);
    if (g_strcmp0 (r->id, id) == 0) {
      LuchAction a = luch_row_tap (r, (const char *const *) s->sources);
      act (s, &a);
      luch_action_clear (&a);
      return;
    }
  }
}

static GtkWidget *
row_widget (State *s, const LuchRow *r)
{
  GtkWidget *box = gtk_box_new (GTK_ORIENTATION_HORIZONTAL, 12);
  GtkWidget *texts = gtk_box_new (GTK_ORIENTATION_VERTICAL, 2);
  GtkWidget *name = gtk_label_new (r->name);
  g_autofree char *line = luch_row_subtitle (r, s->w);
  GtkWidget *button = gtk_button_new_with_label (luch_row_button (r, (const char *const *) s->sources, s->w));
  GtkWidget *row = gtk_list_box_row_new ();

  g_object_set (box, "margin", 6, NULL);
  gtk_label_set_xalign (GTK_LABEL (name), 0);
  gtk_label_set_ellipsize (GTK_LABEL (name), PANGO_ELLIPSIZE_END);
  gtk_widget_set_hexpand (texts, TRUE);
  gtk_box_pack_start (GTK_BOX (texts), name, FALSE, FALSE, 0);
  if (line[0]) {
    GtkWidget *sub = gtk_label_new (line);

    gtk_label_set_xalign (GTK_LABEL (sub), 0);
    gtk_label_set_ellipsize (GTK_LABEL (sub), PANGO_ELLIPSIZE_END);
    gtk_style_context_add_class (gtk_widget_get_style_context (sub), "dim-label");
    gtk_box_pack_start (GTK_BOX (texts), sub, FALSE, FALSE, 0);
  }
  gtk_widget_set_valign (button, GTK_ALIGN_CENTER);
  if (r->mirroring)
    gtk_style_context_add_class (gtk_widget_get_style_context (button), "destructive-action");
  g_object_set_data_full (G_OBJECT (button), "luch-id", g_strdup (r->id), g_free);
  g_signal_connect (button, "clicked", G_CALLBACK (on_row_button), s->self);
  gtk_box_pack_start (GTK_BOX (box), texts, TRUE, TRUE, 0);
  gtk_box_pack_end (GTK_BOX (box), button, FALSE, FALSE, 0);
  gtk_list_box_row_set_activatable (GTK_LIST_BOX_ROW (row), FALSE);
  gtk_container_add (GTK_CONTAINER (row), box);
  gtk_widget_show_all (row);
  return row;
}

static void
render (State *s)
{
  gboolean daemon = daemon_running (s);
  gboolean on = luch_rows_mirroring (s->rows);
  g_autofree char *label = luch_tile_label (s->rows, daemon, NULL, s->w);
  GValue active = G_VALUE_INIT;
  g_autoptr (GList) old = gtk_container_get_children (GTK_CONTAINER (s->list));

  g_value_init (&active, G_TYPE_BOOLEAN);
  g_value_set_boolean (&active, on);
  set_if (s->self, "active", &active);
  set_string (s->icon, "info", label);

  for (GList *l = old; l; l = l->next)
    gtk_widget_destroy (l->data);
  for (guint i = 0; s->rows && i < s->rows->len; i++)
    gtk_container_add (GTK_CONTAINER (s->list), row_widget (s, g_ptr_array_index (s->rows, i)));

  if (!daemon) {
    gtk_label_set_text (GTK_LABEL (s->empty_label), s->w->no_daemon);
    gtk_button_set_label (GTK_BUTTON (s->empty_button), s->w->start_daemon);
    gtk_stack_set_visible_child_name (GTK_STACK (s->stack), "empty");
  } else if (s->rows == NULL || s->rows->len == 0) {
    gtk_label_set_text (GTK_LABEL (s->empty_label), s->w->first_run);
    gtk_button_set_label (GTK_BUTTON (s->empty_button), s->w->search);
    gtk_stack_set_visible_child_name (GTK_STACK (s->stack), "empty");
  } else {
    gtk_stack_set_visible_child_name (GTK_STACK (s->stack), "list");
  }
}

static void
on_empty_button (GtkButton *button, gpointer data)
{
  State *s = state_of (data);

  if (locked (s))
    return;

  if (!daemon_running (s))
    start_daemon (s);
  else
    call_luchd (s, "Refresh", NULL, -1, NULL);
}

static void
on_open_app (GtkButton *button, gpointer data)
{
  if (!locked (state_of (data)))
    open_app ();
}

static void
on_clicked (GtkWidget *self, gpointer data)
{
  State *s = state_of (self);
  LuchAction a = luch_tile_tap (s->rows, daemon_running (s), s->last_id, (const char *const *) s->sources);

  act (s, &a);
  luch_action_clear (&a);
}

static void
on_long_pressed (GtkWidget *self, gpointer data)
{
  if (!locked (state_of (self)))
    g_signal_emit_by_name (self, "show-status");
}

/* The list opened: look again (mDNS, SSDP, the TVs' volume and battery), as the GNOME menu does when it opens. */
static void
on_showing_status (GObject *self, GParamSpec *pspec, gpointer data)
{
  State *s = state_of (self);
  gboolean showing = FALSE;

  g_object_get (self, "showing-status", &showing, NULL);
  if (!showing || !daemon_running (s))
    return;
  call_luchd (s, "Refresh", NULL, -1, NULL);
  g_dbus_proxy_call (s->proxy, "RefreshLevels", NULL, G_DBUS_CALL_FLAGS_NO_AUTO_START, -1, s->cancel, NULL, NULL);
  refresh (s);
}

static GtkWidget *
build_page (State *s)
{
  GtkWidget *page = g_object_new (phosh_type ("PhoshStatusPage", "phosh_status_page_get_type"), "visible", TRUE,
                                  NULL);
  GtkWidget *empty = gtk_box_new (GTK_ORIENTATION_VERTICAL, 12);
  GtkWidget *footer = gtk_button_new_with_label (s->w->open_app);
  GtkWidget *scroll = gtk_scrolled_window_new (NULL, NULL);

  s->stack = gtk_stack_new ();
  s->list = gtk_list_box_new ();
  gtk_list_box_set_selection_mode (GTK_LIST_BOX (s->list), GTK_SELECTION_NONE);
  gtk_style_context_add_class (gtk_widget_get_style_context (s->list), "content");
  gtk_scrolled_window_set_policy (GTK_SCROLLED_WINDOW (scroll), GTK_POLICY_NEVER, GTK_POLICY_AUTOMATIC);
  gtk_scrolled_window_set_propagate_natural_height (GTK_SCROLLED_WINDOW (scroll), TRUE);
  gtk_container_add (GTK_CONTAINER (scroll), s->list);

  s->empty_label = gtk_label_new (NULL);
  gtk_label_set_line_wrap (GTK_LABEL (s->empty_label), TRUE);
  gtk_label_set_justify (GTK_LABEL (s->empty_label), GTK_JUSTIFY_CENTER);
  s->empty_button = gtk_button_new ();
  gtk_widget_set_halign (s->empty_button, GTK_ALIGN_CENTER);
  g_signal_connect (s->empty_button, "clicked", G_CALLBACK (on_empty_button), s->self);
  g_object_set (empty, "margin", 12, NULL);
  gtk_box_pack_start (GTK_BOX (empty), gtk_image_new_from_icon_name (ICON, GTK_ICON_SIZE_DIALOG), FALSE, FALSE, 0);
  gtk_box_pack_start (GTK_BOX (empty), s->empty_label, FALSE, FALSE, 0);
  gtk_box_pack_start (GTK_BOX (empty), s->empty_button, FALSE, FALSE, 0);

  gtk_stack_add_named (GTK_STACK (s->stack), scroll, "list");
  gtk_stack_add_named (GTK_STACK (s->stack), empty, "empty");
  gtk_widget_show_all (s->stack);

  gtk_widget_set_hexpand (footer, TRUE);
  gtk_widget_set_focus_on_click (footer, FALSE);
  g_signal_connect (footer, "clicked", G_CALLBACK (on_open_app), s->self);
  gtk_widget_show (footer);

  set_string (page, "title", s->w->header);
  g_object_set (page, "content", s->stack, "footer", footer, NULL);
  return page;
}

static void
luch_quick_setting_constructed (GObject *object)
{
  GtkWidget *self = GTK_WIDGET (object);
  State *s = g_new0 (State, 1);
  GValue size = G_VALUE_INIT;

  G_OBJECT_CLASS (parent_class)->constructed (object);

  s->self = self;
  /* The translations in Phosh's process: bound to the plugin's own domain, Phosh keeps its textdomain. */
  luch_i18n_init (LOCALEDIR);
  s->w = luch_words_for ((const char *const *) g_get_language_names ());
  s->cancel = g_cancellable_new ();
  s->rows = g_ptr_array_new_with_free_func ((GDestroyNotify) luch_row_free);
  s->steps = g_hash_table_new_full (g_str_hash, g_str_equal, g_free, g_free);
  g_object_set_qdata_full (object, state_quark, s, (GDestroyNotify) state_free);

  if (gdk_screen_get_default ())
    gtk_icon_theme_add_resource_path (gtk_icon_theme_get_default (), "/dev/luch/phosh/icons");

  s->icon = g_object_new (phosh_type ("PhoshStatusIcon", "phosh_status_icon_get_type"), "visible", TRUE, NULL);
  set_string (s->icon, "icon-name", ICON);
  g_value_init (&size, G_TYPE_UINT);
  g_value_set_uint (&size, 16);
  set_if (s->icon, "pixel-size", &size);
  g_value_unset (&size);
  s->page = build_page (s);
  {
    GValue icon = G_VALUE_INIT, page = G_VALUE_INIT;

    g_value_init (&icon, G_OBJECT_TYPE (s->icon));
    g_value_set_object (&icon, s->icon);
    set_if (object, "status-icon", &icon);
    g_value_unset (&icon);
    g_value_init (&page, G_OBJECT_TYPE (s->page));
    g_value_set_object (&page, s->page);
    set_if (object, "status-page", &page);
    g_value_unset (&page);
  }

  g_signal_connect (self, "clicked", G_CALLBACK (on_clicked), NULL);
  if (g_signal_lookup ("long-pressed", G_OBJECT_TYPE (object)))
    g_signal_connect (self, "long-pressed", G_CALLBACK (on_long_pressed), NULL);
  if (g_object_class_find_property (G_OBJECT_GET_CLASS (object), "showing-status"))
    g_signal_connect (self, "notify::showing-status", G_CALLBACK (on_showing_status), NULL);

  render (s);
  g_debug ("Luch tile made (%s)", g_type_name (G_TYPE_FROM_INSTANCE (object)));
  g_dbus_proxy_new_for_bus (G_BUS_TYPE_SESSION,
                            G_DBUS_PROXY_FLAGS_DO_NOT_AUTO_START | G_DBUS_PROXY_FLAGS_DO_NOT_LOAD_PROPERTIES,
                            NULL, LUCH_NAME, LUCH_PATH, LUCH_IFACE, s->cancel, on_proxy, g_object_ref (self));
}

static void
luch_quick_setting_dispose (GObject *object)
{
  State *s = state_of (object);

  if (s) {
    g_cancellable_cancel (s->cancel);
    if (s->proxy)
      g_signal_handlers_disconnect_by_data (s->proxy, object);
  }
  G_OBJECT_CLASS (parent_class)->dispose (object);
}

static void
luch_quick_setting_class_init (gpointer klass, gpointer data)
{
  GObjectClass *object_class = G_OBJECT_CLASS (klass);

  parent_class = g_type_class_peek_parent (klass);
  object_class->constructed = luch_quick_setting_constructed;
  object_class->dispose = luch_quick_setting_dispose;
}

GType
luch_quick_setting_get_type (void)
{
  static GType type = G_TYPE_INVALID;
  GType parent;
  GTypeQuery q;
  GTypeInfo info = { 0 };

  if (type != G_TYPE_INVALID)
    return type;
  state_quark = g_quark_from_static_string ("luch-quick-setting-state");
  parent = phosh_type ("PhoshQuickSetting", "phosh_quick_setting_get_type");
  /* The tile's icon and page are Phosh's too: without any of them there is no tile. */
  if (parent == G_TYPE_INVALID ||
      phosh_type ("PhoshStatusIcon", "phosh_status_icon_get_type") == G_TYPE_INVALID ||
      phosh_type ("PhoshStatusPage", "phosh_status_page_get_type") == G_TYPE_INVALID)
    return G_TYPE_INVALID;
  /* Already made, by an earlier load of this module in this process. */
  type = g_type_from_name ("LuchQuickSetting");
  if (type != G_TYPE_INVALID)
    return type;

  g_type_query (parent, &q);
  info.class_size = q.class_size;
  info.class_init = luch_quick_setting_class_init;
  info.instance_size = q.instance_size;
  type = g_type_register_static (parent, "LuchQuickSetting", &info, 0);
  return type;
}
