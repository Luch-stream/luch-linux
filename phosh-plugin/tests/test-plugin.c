/*
 * The plugin loaded as Phosh loads it (GIO modules scanned for the quick-setting extension point, the tile made by
 * its type), into a stand-in for Phosh's widget types with the same names and properties, against a fake luchd on a
 * private D-Bus: the tile follows luchd's state, a tap shows and stops, the list's buttons do what they say, and a
 * refusal is told. Needs a display (Xvfb in CI); skipped without one.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

#include <gio/gio.h>
#include <glib/gstdio.h>
#include <gtk/gtk.h>
#include <unistd.h>

/* ---- Phosh's widget types, as far as the plugin sees them ---- */

#define DECLARE_FAKE(Type, type_name, Parent, PARENT_TYPE)                         \
  typedef struct { Parent parent; } Type;                                           \
  typedef struct { Parent##Class parent_class; gpointer pad[10]; } Type##Class;     \
  GType type_name##_get_type (void);

DECLARE_FAKE (PhoshQuickSetting, phosh_quick_setting, GtkBox, GTK_TYPE_BOX)
DECLARE_FAKE (PhoshStatusIcon, phosh_status_icon, GtkBin, GTK_TYPE_BIN)
DECLARE_FAKE (PhoshStatusPage, phosh_status_page, GtkBin, GTK_TYPE_BIN)

G_DEFINE_TYPE (PhoshQuickSetting, phosh_quick_setting, GTK_TYPE_BOX)
G_DEFINE_TYPE (PhoshStatusIcon, phosh_status_icon, GTK_TYPE_BIN)
G_DEFINE_TYPE (PhoshStatusPage, phosh_status_page, GTK_TYPE_BIN)

/* Properties kept as object data under their names. */
static void
fake_set (GObject *o, guint id, const GValue *v, GParamSpec *p)
{
  if (G_VALUE_HOLDS_STRING (v))
    g_object_set_data_full (o, p->name, g_value_dup_string (v), g_free);
  else if (G_VALUE_HOLDS_BOOLEAN (v))
    g_object_set_data (o, p->name, GINT_TO_POINTER (g_value_get_boolean (v)));
  else if (G_VALUE_HOLDS_UINT (v))
    g_object_set_data (o, p->name, GUINT_TO_POINTER (g_value_get_uint (v)));
  else if (G_VALUE_HOLDS_OBJECT (v))
    g_object_set_data_full (o, p->name, g_value_dup_object (v), g_object_unref);
}

static void
fake_get (GObject *o, guint id, GValue *v, GParamSpec *p)
{
  gpointer d = g_object_get_data (o, p->name);

  if (G_VALUE_HOLDS_STRING (v))
    g_value_set_string (v, d);
  else if (G_VALUE_HOLDS_BOOLEAN (v))
    g_value_set_boolean (v, GPOINTER_TO_INT (d));
  else if (G_VALUE_HOLDS_UINT (v))
    g_value_set_uint (v, GPOINTER_TO_UINT (d));
  else if (G_VALUE_HOLDS_OBJECT (v))
    g_value_set_object (v, d);
}

static void
phosh_quick_setting_class_init (PhoshQuickSettingClass *k)
{
  GObjectClass *o = G_OBJECT_CLASS (k);
  guint n = 1;

  o->set_property = fake_set;
  o->get_property = fake_get;
  g_object_class_install_property (o, n++, g_param_spec_boolean ("active", "", "", FALSE, G_PARAM_READWRITE));
  g_object_class_install_property (o, n++, g_param_spec_boolean ("showing-status", "", "", FALSE, G_PARAM_READWRITE));
  g_object_class_install_property (o, n++, g_param_spec_boolean ("can-show-status", "", "", FALSE, G_PARAM_READWRITE));
  g_object_class_install_property (o, n++, g_param_spec_object ("status-icon", "", "", phosh_status_icon_get_type (),
                                                                G_PARAM_READWRITE));
  g_object_class_install_property (o, n++, g_param_spec_object ("status-page", "", "", phosh_status_page_get_type (),
                                                                G_PARAM_READWRITE));
  for (guint i = 0; i < 4; i++) {
    const char *names[] = { "clicked", "long-pressed", "show-status", "hide-status" };
    g_signal_new (names[i], G_TYPE_FROM_CLASS (k), G_SIGNAL_RUN_LAST, 0, NULL, NULL, NULL, G_TYPE_NONE, 0);
  }
}

static void phosh_quick_setting_init (PhoshQuickSetting *self) {}

static void
phosh_status_icon_class_init (PhoshStatusIconClass *k)
{
  GObjectClass *o = G_OBJECT_CLASS (k);

  o->set_property = fake_set;
  o->get_property = fake_get;
  g_object_class_install_property (o, 1, g_param_spec_string ("icon-name", "", "", NULL, G_PARAM_READWRITE));
  g_object_class_install_property (o, 2, g_param_spec_string ("info", "", "", NULL, G_PARAM_READWRITE));
  g_object_class_install_property (o, 3, g_param_spec_uint ("pixel-size", "", "", 0, 512, 0, G_PARAM_READWRITE));
}

static void phosh_status_icon_init (PhoshStatusIcon *self) {}

static void
phosh_status_page_class_init (PhoshStatusPageClass *k)
{
  GObjectClass *o = G_OBJECT_CLASS (k);

  o->set_property = fake_set;
  o->get_property = fake_get;
  g_object_class_install_property (o, 1, g_param_spec_string ("title", "", "", NULL, G_PARAM_READWRITE));
  g_object_class_install_property (o, 2, g_param_spec_object ("content", "", "", GTK_TYPE_WIDGET, G_PARAM_READWRITE));
  g_object_class_install_property (o, 3, g_param_spec_object ("footer", "", "", GTK_TYPE_WIDGET, G_PARAM_READWRITE));
  g_object_class_install_property (o, 4, g_param_spec_object ("header", "", "", GTK_TYPE_WIDGET, G_PARAM_READWRITE));
}

static void phosh_status_page_init (PhoshStatusPage *self) {}

/* ---- a fake luchd and notification server ---- */

static const char LUCHD_XML[] =
  "<node><interface name='dev.luch.Luch1'>"
  "<method name='Receivers'><arg type='a(sssssqbb)' direction='out'/></method>"
  "<method name='Devices'><arg type='s' direction='out'/></method>"
  "<method name='Sources'><arg type='as' direction='out'/></method>"
  "<method name='Refresh'/><method name='RefreshLevels'/>"
  "<method name='Mirror'><arg type='s' direction='in'/><arg type='s' direction='in'/></method>"
  "<method name='StopMirror'><arg type='s' direction='in'/></method>"
  "<signal name='ReceiversChanged'/>"
  "<signal name='MirrorFailed'><arg type='s'/><arg type='s'/></signal>"
  "<signal name='MirrorProgress'><arg type='s'/><arg type='s'/></signal>"
  "</interface>"
  "<interface name='org.freedesktop.Notifications'>"
  "<method name='Notify'><arg type='s' direction='in'/><arg type='u' direction='in'/><arg type='s' direction='in'/>"
  "<arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='as' direction='in'/>"
  "<arg type='a{sv}' direction='in'/><arg type='i' direction='in'/><arg type='u' direction='out'/></method>"
  "</interface></node>";

typedef struct {
  char     *id;
  char     *name;
  gboolean  mirroring;
} TV;

static GDBusConnection *fake_bus;
static GPtrArray *tvs;
static GString *calls;
static GString *notes;
static guint luchd_name;

static void
add_tv (const char *id, const char *name)
{
  TV *t = g_new0 (TV, 1);

  t->id = g_strdup (id);
  t->name = g_strdup (name);
  g_ptr_array_add (tvs, t);
}

static TV *
tv (const char *id)
{
  for (guint i = 0; i < tvs->len; i++)
    if (g_str_equal (((TV *) g_ptr_array_index (tvs, i))->id, id))
      return g_ptr_array_index (tvs, i);
  return NULL;
}

static void
emit (const char *signal, GVariant *args)
{
  g_dbus_connection_emit_signal (fake_bus, NULL, "/dev/luch/Luch1", "dev.luch.Luch1", signal, args, NULL);
}

static void
luchd_call (GDBusConnection *c, const char *sender, const char *path, const char *iface, const char *method,
            GVariant *args, GDBusMethodInvocation *inv, gpointer data)
{
  if (g_str_equal (iface, "org.freedesktop.Notifications")) {
    const char *summary, *body;
    g_variant_get (args, "(&su&s&s&s@as@a{sv}i)", NULL, NULL, NULL, &summary, &body, NULL, NULL, NULL);
    g_string_append_printf (notes, "%s|%s\n", summary, body);
    g_dbus_method_invocation_return_value (inv, g_variant_new ("(u)", 1));
    return;
  }
  if (g_str_equal (method, "Receivers")) {
    GVariantBuilder b;
    g_variant_builder_init (&b, G_VARIANT_TYPE ("a(sssssqbb)"));
    for (guint i = 0; i < tvs->len; i++) {
      TV *t = g_ptr_array_index (tvs, i);
      g_variant_builder_add (&b, "(sssssqbb)", t->id, t->name, "", "192.168.1.2", "wlan0", 7777, FALSE,
                             t->mirroring);
    }
    g_dbus_method_invocation_return_value (inv, g_variant_new ("(a(sssssqbb))", &b));
  } else if (g_str_equal (method, "Devices")) {
    g_dbus_method_invocation_return_value (inv, g_variant_new (
      "(s)", "[{\"id\":\"tv1\",\"kind\":\"luch\",\"mirror\":\"luch\",\"can\":[\"mirror\",\"audio\"]},"
             "{\"id\":\"cast:abc\",\"kind\":\"cast\",\"mirror\":\"cast\",\"can\":[\"mirror\"]}]"));
  } else if (g_str_equal (method, "Sources")) {
    const char *usable[] = { "monitor", "window", NULL };
    g_dbus_method_invocation_return_value (inv, g_variant_new ("(^as)", usable));
  } else if (g_str_equal (method, "Mirror")) {
    const char *id, *source;
    g_variant_get (args, "(&s&s)", &id, &source);
    g_string_append_printf (calls, "Mirror %s %s\n", id, source);
    if (g_str_equal (id, "bad")) {
      g_dbus_method_invocation_return_dbus_error (inv, "org.freedesktop.DBus.Error.Failed", "bad TV refused");
      return;
    }
    if (g_str_equal (id, "cancel")) {
      g_dbus_method_invocation_return_dbus_error (inv, "org.freedesktop.DBus.Error.Failed",
                                                  "portal: Portal request didn't succeed: Cancelled");
      return;
    }
    if (g_str_equal (id, "pair")) {
      g_dbus_method_invocation_return_dbus_error (inv, "org.freedesktop.DBus.Error.AccessDenied",
                                                  "Pair TV asks for pairing: type the code it shows (`luchctl pair pair`)");
      return;
    }
    tv (id)->mirroring = TRUE;
    g_dbus_method_invocation_return_value (inv, NULL);
    emit ("ReceiversChanged", NULL);
  } else if (g_str_equal (method, "StopMirror")) {
    const char *id;
    g_variant_get (args, "(&s)", &id);
    g_string_append_printf (calls, "StopMirror %s\n", id);
    tv (id)->mirroring = FALSE;
    g_dbus_method_invocation_return_value (inv, NULL);
    emit ("ReceiversChanged", NULL);
  } else {
    g_string_append_printf (calls, "%s\n", method);
    g_dbus_method_invocation_return_value (inv, NULL);
  }
}

static const GDBusInterfaceVTable luchd_vtable = { luchd_call, NULL, NULL };

/* ---- helpers ---- */

static gboolean
spin_until (gboolean (*done) (gpointer), gpointer data)
{
  gint64 end = g_get_monotonic_time () + 5 * G_TIME_SPAN_SECOND;

  while (!done (data)) {
    if (g_get_monotonic_time () > end)
      return FALSE;
    g_main_context_iteration (NULL, FALSE);
    g_usleep (1000);
  }
  return TRUE;
}

static GtkWidget *tile;
static const char *want;

static char *
info (void)
{
  GObject *icon = NULL;
  char *text = NULL;

  g_object_get (tile, "status-icon", &icon, NULL);
  g_object_get (icon, "info", &text, NULL);
  g_object_unref (icon);
  return text;
}

static gboolean
info_is (gpointer data)
{
  g_autofree char *text = info ();
  return g_strcmp0 (text, want) == 0;
}

static gboolean
active_is (gpointer data)
{
  gboolean a = FALSE;
  g_object_get (tile, "active", &a, NULL);
  return a == GPOINTER_TO_INT (data);
}

static gboolean
calls_have (gpointer data)
{
  return strstr (calls->str, data) != NULL;
}

static gboolean
notes_have (gpointer data)
{
  return strstr (notes->str, data) != NULL;
}

static gboolean
file_exists (gpointer data)
{
  return g_file_test (data, G_FILE_TEST_EXISTS);
}

#define WAIT_INFO(text) do { want = (text); if (!spin_until (info_is, NULL)) { \
      g_autofree char *got = info (); g_error ("tile says '%s', not '%s'", got, want); } } while (0)
#define WAIT(cond, data) g_assert_true (spin_until (cond, (gpointer) (data)))

static void
collect_buttons (GtkWidget *w, gpointer list)
{
  if (GTK_IS_BUTTON (w))
    g_ptr_array_add (list, w);
  else if (GTK_IS_CONTAINER (w))
    gtk_container_foreach (GTK_CONTAINER (w), collect_buttons, list);
}

/* The status page's row buttons, in order. */
static GPtrArray *
row_buttons (void)
{
  GObject *page = NULL;
  GtkWidget *stack = NULL;
  GtkWidget *list;
  GPtrArray *buttons = g_ptr_array_new ();

  g_object_get (tile, "status-page", &page, NULL);
  g_object_get (page, "content", &stack, NULL);
  list = gtk_stack_get_child_by_name (GTK_STACK (stack), "list");
  collect_buttons (list, buttons);
  g_object_unref (stack);
  g_object_unref (page);
  return buttons;
}

static const char *
visible_page (void)
{
  GObject *page = NULL;
  GtkWidget *stack = NULL;
  const char *name;

  g_object_get (tile, "status-page", &page, NULL);
  g_object_get (page, "content", &stack, NULL);
  name = gtk_stack_get_visible_child_name (GTK_STACK (stack));
  g_object_unref (stack);
  g_object_unref (page);
  return name;
}

static gboolean
page_is (gpointer data)
{
  return g_strcmp0 (visible_page (), data) == 0;
}

static void
click_row (guint i)
{
  g_autoptr (GPtrArray) buttons = row_buttons ();

  g_assert_cmpuint (buttons->len, >, i);
  gtk_button_clicked (g_ptr_array_index (buttons, i));
}

static int show_status_count;

static void
on_show_status (GtkWidget *w, gpointer data)
{
  show_status_count++;
}

static void
write_script (const char *dir, const char *name, const char *marker)
{
  g_autofree char *path = g_build_filename (dir, name, NULL);
  g_autofree char *text = g_strdup_printf ("#!/bin/sh\necho \"$@\" > '%s'\n", marker);

  g_assert_true (g_file_set_contents (path, text, -1, NULL));
  g_assert_cmpint (g_chmod (path, 0755), ==, 0);
}

int
main (int argc, char **argv)
{
  g_autoptr (GTestDBus) bus = NULL;
  g_autofree char *display = g_strdup (g_getenv ("DISPLAY"));
  g_autofree char *tmp = g_dir_make_tmp ("luch-phosh-XXXXXX", NULL);
  g_autofree char *gui_marker = g_build_filename (tmp, "gui-opened", NULL);
  g_autofree char *systemctl_marker = g_build_filename (tmp, "systemctl-args", NULL);
  g_autofree char *path = g_strdup_printf ("%s:%s", tmp, g_getenv ("PATH"));
  g_autofree char *systemctl_args = NULL;
  g_autoptr (GDBusNodeInfo) node = NULL;
  GIOExtensionPoint *ep;
  GIOExtension *ext;
  GtkWidget *window;
  GObject *icon = NULL, *page = NULL;
  g_autofree char *icon_name = NULL, *title = NULL;
  guint luchd_obj, notify_obj, notify_name;

  /* Luch's window and luchd's unit: stand-ins that say they were asked. */
  write_script (tmp, "luch-gui", gui_marker);
  write_script (tmp, "systemctl", systemctl_marker);
  g_setenv ("PATH", path, TRUE);
  /* Nothing of this computer's but the icon theme the tile's icon is part of (hicolor). */
  {
    g_autofree char *icons = g_build_filename (tmp, "icons", NULL);
    g_autofree char *hicolor = g_build_filename (icons, "hicolor", NULL);
    g_assert_cmpint (g_mkdir (icons, 0700), ==, 0);
    g_assert_cmpint (symlink ("/usr/share/icons/hicolor", hicolor), ==, 0);
  }
  g_setenv ("XDG_DATA_DIRS", tmp, TRUE);
  g_setenv ("XDG_DATA_HOME", tmp, TRUE);
  g_setenv ("NO_AT_BRIDGE", "1", TRUE);
  g_setenv ("GSETTINGS_BACKEND", "memory", TRUE);

  bus = g_test_dbus_new (G_TEST_DBUS_NONE);
  g_test_dbus_up (bus);
  if (display)
    g_setenv ("DISPLAY", display, TRUE);
  if (!gtk_init_check (&argc, &argv)) {
    g_print ("1..0 # SKIP no display\n");
    g_test_dbus_down (bus);
    return 77;
  }

  /* As Phosh: its types first, then the plugins of the extension point. */
  g_type_ensure (phosh_quick_setting_get_type ());
  g_type_ensure (phosh_status_icon_get_type ());
  g_type_ensure (phosh_status_page_get_type ());
  ep = g_io_extension_point_register ("phosh-quick-setting-widget");
  g_io_extension_point_set_required_type (ep, GTK_TYPE_WIDGET);
  g_io_modules_scan_all_in_directory (PLUGIN_DIR);
  ext = g_io_extension_point_get_extension_by_name (ep, "luch-quick-setting");
  g_assert_nonnull (ext);
  g_assert_true (g_type_is_a (g_io_extension_get_type (ext), phosh_quick_setting_get_type ()));

  calls = g_string_new (NULL);
  notes = g_string_new (NULL);
  tvs = g_ptr_array_new ();
  fake_bus = g_dbus_connection_new_for_address_sync (g_test_dbus_get_bus_address (bus),
                                                     G_DBUS_CONNECTION_FLAGS_AUTHENTICATION_CLIENT |
                                                     G_DBUS_CONNECTION_FLAGS_MESSAGE_BUS_CONNECTION,
                                                     NULL, NULL, NULL);
  g_assert_nonnull (fake_bus);
  node = g_dbus_node_info_new_for_xml (LUCHD_XML, NULL);
  luchd_obj = g_dbus_connection_register_object (fake_bus, "/dev/luch/Luch1", node->interfaces[0], &luchd_vtable,
                                                 NULL, NULL, NULL);
  notify_obj = g_dbus_connection_register_object (fake_bus, "/org/freedesktop/Notifications", node->interfaces[1],
                                                  &luchd_vtable, NULL, NULL, NULL);
  notify_name = g_bus_own_name_on_connection (fake_bus, "org.freedesktop.Notifications", 0, NULL, NULL, NULL, NULL);

  /* The tile, made as Phosh makes it, in a window as in Phosh's top panel. */
  tile = g_object_new (g_io_extension_get_type (ext), NULL);
  window = gtk_window_new (GTK_WINDOW_TOPLEVEL);
  gtk_container_add (GTK_CONTAINER (window), tile);
  gtk_widget_show_all (window);
  g_signal_connect (tile, "show-status", G_CALLBACK (on_show_status), NULL);
  g_object_set (tile, "can-show-status", TRUE, NULL);

  g_object_get (tile, "status-icon", &icon, "status-page", &page, NULL);
  g_assert_true (G_TYPE_CHECK_INSTANCE_TYPE (icon, phosh_status_icon_get_type ()));
  g_assert_true (G_TYPE_CHECK_INSTANCE_TYPE (page, phosh_status_page_get_type ()));
  g_object_get (icon, "icon-name", &icon_name, NULL);
  g_object_get (page, "title", &title, NULL);
  g_assert_cmpstr (icon_name, ==, "luch-symbolic");
  g_assert_cmpstr (title, ==, "Show this screen on a TV");
  g_assert_true (gtk_icon_theme_has_icon (gtk_icon_theme_get_default (), "luch-symbolic"));
  g_object_unref (icon);
  g_object_unref (page);

  g_test_message ("luchd not running: said, and a tap starts its unit");
  WAIT_INFO ("Luch’s service is not running");
  g_assert_cmpstr (visible_page (), ==, "empty");
  g_signal_emit_by_name (tile, "clicked");
  WAIT (file_exists, systemctl_marker);
  g_assert_true (g_file_get_contents (systemctl_marker, &systemctl_args, NULL, NULL));
  g_assert_cmpstr (g_strstrip (systemctl_args), ==, "--user start luchd.service");

  g_test_message ("luchd starts: one TV, its name");
  add_tv ("tv1", "Living room");
  luchd_name = g_bus_own_name_on_connection (fake_bus, "dev.luch.Luch1", 0, NULL, NULL, NULL, NULL);
  WAIT_INFO ("Living room");
  WAIT (page_is, "list");
  g_assert_true (active_is (GINT_TO_POINTER (FALSE)));

  g_test_message ("a tap shows the screen the first way this computer captures, a second tap stops it");
  g_signal_emit_by_name (tile, "clicked");
  WAIT (calls_have, "Mirror tv1 monitor\n");
  WAIT (active_is, GINT_TO_POINTER (TRUE));
  g_signal_emit_by_name (tile, "clicked");
  WAIT (calls_have, "StopMirror tv1\n");
  WAIT (active_is, GINT_TO_POINTER (FALSE));

  g_test_message ("a second TV: the count, and the list's own buttons");
  add_tv ("cast:abc", "Kitchen TV");
  emit ("ReceiversChanged", NULL);
  WAIT_INFO ("2 receivers");
  {
    g_autoptr (GPtrArray) buttons = row_buttons ();
    g_assert_cmpuint (buttons->len, ==, 2);
    g_assert_cmpstr (gtk_button_get_label (g_ptr_array_index (buttons, 1)), ==, "Show");
  }
  click_row (1);
  WAIT (calls_have, "Mirror cast:abc monitor\n");
  WAIT_INFO ("Kitchen TV");
  {
    g_autoptr (GPtrArray) buttons = row_buttons ();
    g_assert_cmpstr (gtk_button_get_label (g_ptr_array_index (buttons, 1)), ==, "Stop");
  }
  g_signal_emit_by_name (tile, "clicked");
  WAIT (calls_have, "StopMirror cast:abc\n");
  WAIT (active_is, GINT_TO_POINTER (FALSE));

  g_test_message ("the TV shown last is the one a tap shows");
  g_string_truncate (calls, 0);
  g_signal_emit_by_name (tile, "clicked");
  WAIT (calls_have, "Mirror cast:abc monitor\n");
  WAIT (active_is, GINT_TO_POINTER (TRUE));
  click_row (1);
  WAIT (calls_have, "StopMirror cast:abc\n");
  WAIT (active_is, GINT_TO_POINTER (FALSE));

  g_test_message ("a show on its way (luchd lists it as mirroring) says its step, then the TV alone");
  tv ("tv1")->mirroring = TRUE;
  emit ("ReceiversChanged", NULL);
  WAIT_INFO ("Living room");
  emit ("MirrorProgress", g_variant_new ("(ss)", "tv1", "{\"step\":\"allow\",\"say\":\"Waiting for Allow on the TV\"}"));
  WAIT_INFO ("Living room \u00b7 Waiting for Allow on the TV");
  emit ("MirrorProgress", g_variant_new ("(ss)", "tv1", "{\"step\":\"on\",\"say\":\"On\"}"));
  WAIT_INFO ("Living room");
  g_test_message ("a step left by a show stopped on its way is forgotten");
  emit ("MirrorProgress", g_variant_new ("(ss)", "tv1", "{\"step\":\"asking\",\"say\":\"Asking the TV\u2026\"}"));
  WAIT_INFO ("Living room \u00b7 Asking the TV\u2026");
  tv ("tv1")->mirroring = FALSE;
  emit ("ReceiversChanged", NULL);
  WAIT_INFO ("2 receivers");
  tv ("tv1")->mirroring = TRUE;
  emit ("ReceiversChanged", NULL);
  WAIT_INFO ("Living room");
  tv ("tv1")->mirroring = FALSE;
  emit ("ReceiversChanged", NULL);
  WAIT_INFO ("2 receivers");

  g_test_message ("on the lock screen: no list, no show; a show can be stopped");
  g_string_truncate (calls, 0);
  g_object_set (tile, "can-show-status", FALSE, NULL);
  g_signal_emit_by_name (tile, "clicked");
  g_signal_emit_by_name (tile, "long-pressed");
  click_row (0);
  for (int i = 0; i < 300; i++) {
    g_main_context_iteration (NULL, FALSE);
    g_usleep (1000);
  }
  g_assert_cmpstr (calls->str, ==, "");
  g_assert_cmpint (show_status_count, ==, 0);
  tv ("tv1")->mirroring = TRUE;
  emit ("ReceiversChanged", NULL);
  WAIT (active_is, GINT_TO_POINTER (TRUE));
  g_signal_emit_by_name (tile, "clicked");
  WAIT (calls_have, "StopMirror tv1\n");
  WAIT (active_is, GINT_TO_POINTER (FALSE));
  g_object_set (tile, "can-show-status", TRUE, NULL);

  g_test_message ("a show that failed later, and a refusal, are told");
  emit ("MirrorFailed", g_variant_new ("(ss)", "tv1", "the portal refused"));
  WAIT (notes_have, "Living room: didn’t work|the portal refused\n");
  add_tv ("bad", "Broken TV");
  emit ("ReceiversChanged", NULL);
  WAIT_INFO ("3 receivers");
  click_row (2);
  WAIT (notes_have, "Broken TV: didn’t work|bad TV refused\n");

  g_test_message ("the screen picker closed by the person: nothing told");
  add_tv ("cancel", "Cancel TV");
  emit ("ReceiversChanged", NULL);
  WAIT_INFO ("4 receivers");
  click_row (3);
  WAIT (calls_have, "Mirror cancel monitor\n");
  for (int i = 0; i < 300; i++) {
    g_main_context_iteration (NULL, FALSE);
    g_usleep (1000);
  }
  g_assert_null (strstr (notes->str, "Cancel TV"));

  g_test_message ("a TV that asks for its code: Luch's window, which asks for it");
  add_tv ("pair", "Pair TV");
  emit ("ReceiversChanged", NULL);
  WAIT_INFO ("5 receivers");
  click_row (4);
  WAIT (file_exists, gui_marker);
  WAIT (notes_have, "Pair TV: didn’t work|Type the code the TV shows in Luch’s window\n");

  g_test_message ("a long press opens the list; the list opened looks again");
  g_signal_emit_by_name (tile, "long-pressed");
  g_assert_cmpint (show_status_count, ==, 1);
  g_object_set (tile, "showing-status", TRUE, NULL);
  WAIT (calls_have, "Refresh\n");
  WAIT (calls_have, "RefreshLevels\n");

  g_test_message ("luchd goes away: said again");
  g_bus_unown_name (luchd_name);
  WAIT_INFO ("Luch’s service is not running");
  WAIT (page_is, "empty");

  g_test_message ("the tile goes away; luchd's later signals reach nothing");
  gtk_widget_destroy (window);
  luchd_name = g_bus_own_name_on_connection (fake_bus, "dev.luch.Luch1", 0, NULL, NULL, NULL, NULL);
  emit ("ReceiversChanged", NULL);
  for (int i = 0; i < 200; i++) {
    g_main_context_iteration (NULL, FALSE);
    g_usleep (1000);
  }

  g_bus_unown_name (luchd_name);
  g_bus_unown_name (notify_name);
  g_dbus_connection_unregister_object (fake_bus, luchd_obj);
  g_dbus_connection_unregister_object (fake_bus, notify_obj);
  g_dbus_connection_close_sync (fake_bus, NULL, NULL);
  g_clear_object (&fake_bus);
  g_test_dbus_down (bus);
  g_print ("1..1\nok 1 /luch/plugin/loaded-as-phosh-loads-it\n");
  return 0;
}
