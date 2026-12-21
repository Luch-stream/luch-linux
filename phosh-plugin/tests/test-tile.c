/*
 * The tile's choices without Phosh: the cases shared with the GNOME tile (tile-cases.json), then the status page's
 * rows and the words.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

#include "luch-tile.h"

#include <json-glib/json-glib.h>
#include <locale.h>

static const char *const EN[] = { "en_US.UTF-8", "en_US", "en", "C", NULL };
static const char *const RU[] = { "ru_RU.UTF-8", "ru_RU", "ru", "C", NULL };
static const char *const UK[] = { "uk_UA.UTF-8", "uk_UA", "uk", "C", NULL };

static GVariant *
receivers_of (JsonArray *rows)
{
  GVariantBuilder b;

  g_variant_builder_init (&b, G_VARIANT_TYPE ("a(sssssqbb)"));
  for (guint i = 0; i < json_array_get_length (rows); i++) {
    JsonObject *r = json_array_get_object_element (rows, i);
    g_variant_builder_add (&b, "(sssssqbb)",
                           json_object_get_string_member (r, "id"),
                           json_object_get_string_member (r, "name"),
                           "", "192.168.1.2", "wlan0", (guint16) 7777, FALSE,
                           json_object_get_boolean_member (r, "mirroring"));
  }
  /* As luchd's reply comes: the array in a tuple. */
  return g_variant_ref_sink (g_variant_new ("(@a(sssssqbb))", g_variant_builder_end (&b)));
}

static char *
json_of (JsonNode *node)
{
  if (node == NULL || JSON_NODE_HOLDS_NULL (node))
    return NULL;
  return json_to_string (node, FALSE);
}

static GStrv
strv_of (JsonNode *node)
{
  GStrvBuilder *b;
  JsonArray *a;
  GStrv v;

  if (node == NULL || JSON_NODE_HOLDS_NULL (node))
    return NULL;
  a = json_node_get_array (node);
  b = g_strv_builder_new ();
  for (guint i = 0; i < json_array_get_length (a); i++)
    g_strv_builder_add (b, json_array_get_string_element (a, i));
  v = g_strv_builder_end (b);
  g_strv_builder_unref (b);
  return v;
}

static const char *
str_or_null (JsonObject *o, const char *member)
{
  JsonNode *n = json_object_get_member (o, member);

  return n == NULL || JSON_NODE_HOLDS_NULL (n) ? NULL : json_node_get_string (n);
}

static const char *
do_name (LuchDo what)
{
  switch (what) {
  case LUCH_DO_START_DAEMON: return "start-daemon";
  case LUCH_DO_STOP: return "stop";
  case LUCH_DO_MIRROR: return "mirror";
  case LUCH_DO_OPEN: return "open";
  case LUCH_DO_APP: return "app";
  case LUCH_DO_NOTHING:
  default: return "nothing";
  }
}

static void
test_shared_cases (void)
{
  g_autoptr (JsonParser) parser = json_parser_new ();
  g_autoptr (GError) err = NULL;
  JsonArray *cases;
  const LuchWords *w = luch_words_for (EN);

  g_assert_true (json_parser_load_from_file (parser, TILE_CASES, &err));
  g_assert_no_error (err);
  cases = json_object_get_array_member (json_node_get_object (json_parser_get_root (parser)), "cases");
  g_assert_cmpuint (json_array_get_length (cases), >=, 10);

  for (guint i = 0; i < json_array_get_length (cases); i++) {
    JsonObject *c = json_array_get_object_element (cases, i);
    JsonObject *tap = json_object_get_object_member (c, "phosh_tap");
    g_autoptr (GVariant) receivers = receivers_of (json_object_get_array_member (c, "rows"));
    g_autofree char *devices = json_of (json_object_get_member (c, "devices"));
    g_auto (GStrv) usable = strv_of (json_object_get_member (c, "sources"));
    gboolean daemon = json_object_get_boolean_member (c, "daemon");
    const char *last = str_or_null (c, "last");
    const char *want_target = str_or_null (c, "target");
    g_autoptr (GPtrArray) rows = luch_rows_parse (receivers, devices);
    g_autofree char *label = luch_tile_label (rows, daemon, str_or_null (c, "note"), w);
    const LuchRow *target = luch_rows_target (rows, last);
    LuchAction a = luch_tile_tap (rows, daemon, last, (const char *const *) usable);

    g_test_message ("case: %s", json_object_get_string_member (c, "name"));
    g_assert_cmpint (luch_rows_mirroring (rows), ==, json_object_get_boolean_member (c, "active"));
    g_assert_cmpstr (label, ==, json_object_get_string_member (c, "label"));
    g_assert_cmpstr (target ? target->id : NULL, ==, want_target);
    g_assert_cmpstr (do_name (a.what), ==, json_object_get_string_member (tap, "do"));
    g_assert_cmpstr (a.id, ==, str_or_null (tap, "id"));
    g_assert_cmpstr (a.source, ==, str_or_null (tap, "source"));
    luch_action_clear (&a);
  }
}

static GPtrArray *
one_row (const char *id, gboolean mirroring, const char *device)
{
  g_autoptr (GVariant) r = g_variant_ref_sink (g_variant_new_parsed (
    "[(%s, 'Living room', 'MoGo 4', '192.168.1.2', 'wlan0', uint16 7777, false, %b)]", id, mirroring));

  return luch_rows_parse (r, device);
}

static void
test_ways_as_gnome (void)
{
  /* rows.js `sources`, the GNOME menu's ways */
  struct { const char *id; const char *device; const char *ways; } cases[] = {
    { "tv1", "[{\"id\":\"tv1\",\"mirror\":\"luch\",\"can\":[\"mirror\",\"audio\"]}]", "fast monitor window virtual audio" },
    { "miracast:aa", "[{\"id\":\"miracast:aa\",\"mirror\":\"miracast\",\"can\":[\"mirror\"]}]", "fast monitor window virtual" },
    { "airplay:x", "[{\"id\":\"airplay:x\",\"mirror\":\"airplay\",\"can\":[\"mirror\",\"audio\"]}]", "fast monitor window audio" },
    { "airplay:hp", "[{\"id\":\"airplay:hp\",\"mirror\":null,\"can\":[\"audio\"],\"screen\":false}]", "audio" },
    { "dlna:a", "[{\"id\":\"dlna:a\",\"mirror\":null,\"can\":[\"media\",\"audio\"]}]", "audio" },
    { "dlna:b", "[{\"id\":\"dlna:b\",\"mirror\":null,\"can\":[\"media\"]}]", "" },
    { "dlna:c", NULL, "" },
    { "cast:c", NULL, "fast monitor window virtual audio" },
  };

  for (guint i = 0; i < G_N_ELEMENTS (cases); i++) {
    g_autoptr (GPtrArray) rows = one_row (cases[i].id, FALSE, cases[i].device);
    g_auto (GStrv) ways = luch_row_sources (g_ptr_array_index (rows, 0));
    g_autofree char *joined = g_strjoinv (" ", ways);

    g_assert_cmpstr (joined, ==, cases[i].ways);
  }
}

static void
test_row_tap_and_button (void)
{
  const LuchWords *w = luch_words_for (EN);
  const char *const portal[] = { "monitor", "window", NULL };
  g_autoptr (GPtrArray) tv = one_row ("tv1", FALSE, "[{\"id\":\"tv1\",\"mirror\":\"luch\",\"can\":[\"mirror\"],"
                                      "\"levels\":{\"text\":\"\xf0\x9f\x94\x8a 35%\"}}]");
  g_autoptr (GPtrArray) on = one_row ("tv1", TRUE, NULL);
  g_autoptr (GPtrArray) speaker = one_row ("airplay:hp", FALSE,
                                           "[{\"id\":\"airplay:hp\",\"mirror\":null,\"can\":[\"audio\"],\"screen\":false}]");
  g_autoptr (GPtrArray) files = one_row ("dlna:b", FALSE, "[{\"id\":\"dlna:b\",\"mirror\":null,\"can\":[\"media\"]}]");
  LuchAction a;
  g_autofree char *sub_tv = luch_row_subtitle (g_ptr_array_index (tv, 0), w);
  g_autofree char *sub_on = luch_row_subtitle (g_ptr_array_index (on, 0), w);

  a = luch_row_tap (g_ptr_array_index (tv, 0), portal);
  g_assert_cmpint (a.what, ==, LUCH_DO_MIRROR);
  g_assert_cmpstr (a.source, ==, "monitor");
  luch_action_clear (&a);
  g_assert_cmpstr (luch_row_button (g_ptr_array_index (tv, 0), portal, w), ==, "Show");
  g_assert_cmpstr (sub_tv, ==, "MoGo 4 \xc2\xb7 \xf0\x9f\x94\x8a 35%");

  a = luch_row_tap (g_ptr_array_index (on, 0), portal);
  g_assert_cmpint (a.what, ==, LUCH_DO_STOP);
  g_assert_cmpstr (a.id, ==, "tv1");
  luch_action_clear (&a);
  g_assert_cmpstr (luch_row_button (g_ptr_array_index (on, 0), portal, w), ==, "Stop");
  g_assert_cmpstr (sub_on, ==, "MoGo 4 \xc2\xb7 mirroring");

  a = luch_row_tap (g_ptr_array_index (speaker, 0), portal);
  g_assert_cmpint (a.what, ==, LUCH_DO_MIRROR);
  g_assert_cmpstr (a.source, ==, "audio");
  luch_action_clear (&a);
  g_assert_cmpstr (luch_row_button (g_ptr_array_index (speaker, 0), portal, w), ==, "Play sound");

  /* A TV for files only: Luch's window, where files are sent. */
  a = luch_row_tap (g_ptr_array_index (files, 0), portal);
  g_assert_cmpint (a.what, ==, LUCH_DO_APP);
  luch_action_clear (&a);
  g_assert_cmpstr (luch_row_button (g_ptr_array_index (files, 0), portal, w), ==, "Open");

  /* No way this computer captures (only fast, without luch-kms): the window, not a failing Mirror. */
  {
    const char *const none[] = { NULL };
    g_autoptr (GPtrArray) mc = one_row ("miracast:aa", FALSE,
                                        "[{\"id\":\"miracast:aa\",\"mirror\":\"miracast\",\"can\":[\"mirror\"]}]");
    a = luch_row_tap (g_ptr_array_index (mc, 0), none);
    g_assert_cmpint (a.what, ==, LUCH_DO_APP);
    luch_action_clear (&a);
  }
}

static gboolean locale_set;

/* The language a run checks the words of: LUCH_TEST_LANG (meson's tile-ru and tile-uk), else English. */
static const char *
test_lang (void)
{
  const char *lang = g_getenv ("LUCH_TEST_LANG");

  return lang ? lang : "en";
}

static void
test_words (void)
{
  const char *const ru_then_en[] = { "ru_RU", "en_US", "C", NULL };
  const char *const uk_then_ru[] = { "uk_UA", "ru", "C", NULL };
  const char *const en_then_ru[] = { "en_GB", "ru", "C", NULL };
  const char *const de[] = { "de_DE", "de", "C", NULL };
  const char *lang = test_lang ();
  const char *const *mine = g_str_equal (lang, "ru") ? RU : g_str_equal (lang, "uk") ? UK : EN;
  g_autoptr (GVariant) empty = g_variant_ref_sink (g_variant_new_parsed ("@a(sssssqbb) []"));
  g_autoptr (GPtrArray) none = luch_rows_parse (empty, "[]");
  g_autoptr (GPtrArray) two = NULL;
  g_autofree char *l0 = NULL, *l2 = NULL, *off = NULL;
  g_autoptr (GVariant) r2 = g_variant_ref_sink (g_variant_new_parsed (
    "[('a', 'A', '', '', '', uint16 1, false, false), ('b', 'B', '', '', '', uint16 1, false, false)]"));

  /* gettext translates only in a real locale of the language (a C locale ignores LANGUAGE). */
  if (!g_str_equal (lang, "en") && !locale_set) {
    g_test_skip ("no such locale here: generate it (Debian: locales, localedef)");
    return;
  }

  /* Every language has every word: a field left out would be NULL. */
  const char *const *const all[] = { EN, RU, UK };
  for (guint l = 0; l < G_N_ELEMENTS (all); l++) {
    const LuchWords *w = luch_words_for (all[l]);
    const char *const *fields = (const char *const *) w;

    for (gsize f = 0; f < sizeof *w / sizeof *fields; f++)
      g_assert_nonnull (fields[f]);
  }
  /* English first, or none of the three: English. Russian or Ukrainian first: gettext's words for the process. */
  g_assert_true (luch_words_for (UK) == luch_words_for (uk_then_ru));
  g_assert_true (luch_words_for (UK) == luch_words_for (RU));
  g_assert_true (luch_words_for (RU) == luch_words_for (ru_then_en));
  g_assert_true (luch_words_for (EN) == luch_words_for (en_then_ru));
  g_assert_true (luch_words_for (EN) == luch_words_for (de));
  g_assert_true (luch_words_for (UK) != luch_words_for (EN));
  g_assert_cmpstr (luch_words_for (EN)->title, ==, "Luch");

  two = luch_rows_parse (r2, NULL);
  l0 = luch_tile_label (none, TRUE, NULL, luch_words_for (mine));
  l2 = luch_tile_label (two, TRUE, NULL, luch_words_for (mine));
  off = luch_tile_label (none, FALSE, NULL, luch_words_for (mine));
  /* As the GNOME menu says them. */
  if (g_str_equal (lang, "ru")) {
    g_assert_cmpstr (luch_words_for (RU)->title, ==, "Луч");
    g_assert_cmpstr (l0, ==, "Приёмников нет");
    g_assert_cmpstr (l2, ==, "Приёмников: 2");
    g_assert_cmpstr (off, ==, "Служба Луча не запущена");
  } else if (g_str_equal (lang, "uk")) {
    g_assert_cmpstr (luch_words_for (UK)->title, ==, "Luch");
    g_assert_cmpstr (l0, ==, "Приймачів немає");
    g_assert_cmpstr (l2, ==, "Приймачів: 2");
    g_assert_cmpstr (off, ==, "Служба Luch не запущена");
  } else {
    g_assert_cmpstr (l0, ==, "No receivers");
    g_assert_cmpstr (l2, ==, "2 receivers");
    g_assert_cmpstr (off, ==, "Luch’s service is not running");
  }
}

static void
test_refusals (void)
{
  g_autofree char *r = luch_reason ("GDBus.Error:org.freedesktop.DBus.Error.Failed: sleep is off on the receiver");
  g_autofree char *plain = luch_reason ("no prefix here");

  g_assert_cmpstr (r, ==, "sleep is off on the receiver");
  g_assert_cmpstr (plain, ==, "no prefix here");
  g_assert_true (luch_asks_for_pairing ("Living room TV asks for pairing: enter the code it shows (`luchctl pair tv`)"));
  g_assert_false (luch_asks_for_pairing ("Living room TV refused the connection"));
}

/* A show on its way: its step on the tile and in its row; then the TV alone again. */
static void
test_steps (void)
{
  const LuchWords *w = luch_words_for (EN);
  g_autoptr (GPtrArray) rows = one_row ("tv1", TRUE, NULL);
  LuchRow *row = g_ptr_array_index (rows, 0);
  g_autofree char *label = NULL, *sub = NULL, *plain = NULL;

  row->step = g_strdup ("Waiting for Allow on the TV");
  label = luch_tile_label (rows, TRUE, NULL, w);
  sub = luch_row_subtitle (row, w);
  g_assert_cmpstr (label, ==, "Living room \u00b7 Waiting for Allow on the TV");
  g_assert_cmpstr (sub, ==, "MoGo 4 \u00b7 Waiting for Allow on the TV");
  g_clear_pointer (&row->step, g_free);
  plain = luch_tile_label (rows, TRUE, NULL, w);
  g_assert_cmpstr (plain, ==, "Living room");
}

/* The person closed the screen picker: nothing to tell, as GNOME (gnome-extension/tests/problems.json). */
static void
test_cancelled_as_gnome (void)
{
  g_autoptr (JsonParser) parser = json_parser_new ();
  JsonArray *all;
  guint cancelled = 0;

  g_assert_true (json_parser_load_from_file (parser, PROBLEMS, NULL));
  all = json_node_get_array (json_parser_get_root (parser));
  for (guint i = 0; i < json_array_get_length (all); i++) {
    JsonArray *one = json_array_get_array_element (all, i);
    const char *text = json_array_get_string_element (one, 0);
    gboolean is = g_str_equal (json_array_get_string_element (one, 1), "cancelled");

    cancelled += is;
    g_assert_cmpint (luch_was_cancelled (text), ==, is);
  }
  g_assert_cmpuint (cancelled, >=, 1);
  g_assert_true (luch_was_cancelled ("Screen sharing was CANCELLED BY THE USER"));
}

static void
test_bad_devices_json (void)
{
  g_autoptr (GPtrArray) rows = one_row ("cast:c", FALSE, "{not json");
  g_autoptr (GPtrArray) rows2 = one_row ("cast:c", FALSE, "{\"an\":\"object\"}");

  /* Unreadable: as an older luchd, the id tells the way. */
  g_assert_true (((LuchRow *) g_ptr_array_index (rows, 0))->can_mirror);
  g_assert_true (((LuchRow *) g_ptr_array_index (rows2, 0))->can_mirror);
  {
    g_autoptr (GPtrArray) nothing = luch_rows_parse (NULL, NULL);
    g_assert_cmpuint (nothing->len, ==, 0);
  }
}

int
main (int argc, char **argv)
{
  /* gettext's language, as Phosh's: the environment's (LANGUAGE, LC_ALL...), the catalogs of the build's po/. */
  locale_set = setlocale (LC_ALL, "") != NULL;
  luch_i18n_init (g_getenv ("LUCH_LOCALEDIR") ? g_getenv ("LUCH_LOCALEDIR") : LOCALEDIR);
  g_test_init (&argc, &argv, NULL);
  g_test_add_func ("/luch/tile/shared-cases", test_shared_cases);
  g_test_add_func ("/luch/tile/ways-as-gnome", test_ways_as_gnome);
  g_test_add_func ("/luch/tile/row-tap-and-button", test_row_tap_and_button);
  g_test_add_func ("/luch/tile/words", test_words);
  g_test_add_func ("/luch/tile/refusals", test_refusals);
  g_test_add_func ("/luch/tile/bad-devices-json", test_bad_devices_json);
  g_test_add_func ("/luch/tile/steps", test_steps);
  g_test_add_func ("/luch/tile/cancelled-as-gnome", test_cancelled_as_gnome);
  return g_test_run ();
}
