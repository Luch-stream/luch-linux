/*
 * What the Luch quick setting shows and does (luch-tile.h). The choices follow the GNOME extension's tile and menu
 * (gnome-extension/luch@toxblh.github.io/rows.js and extension.js), checked against the same cases.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

#include "luch-tile.h"

#include <json-glib/json-glib.h>
#include <string.h>

static const LuchWords EN = {
  .title = "Luch",
  .header = "Show this screen on a TV",
  .no_daemon = "Luch’s service is not running",
  .start_daemon = "Start Luch’s service",
  .first_run = "Open Luch on the TV: it shows up here",
  .show = "Show",
  .sound = "Play sound",
  .stop = "Stop",
  .open = "Open",
  .mirroring_now = "mirroring",
  .speaker = "speaker",
  .open_app = "Open Luch",
  .search = "Search again",
  .pair_in_app = "Type the code the TV shows in Luch’s window",
  .receivers_none = "No receivers",
  .receivers_n = "%u receivers",
  .failed = "%s: didn’t work",
};

static const LuchWords RU = {
  .title = "Луч",
  .header = "Показ экрана на ТВ",
  .no_daemon = "Служба Луча не запущена",
  .start_daemon = "Запустить службу Луча",
  .first_run = "Откройте Луч на телевизоре: телевизор появится здесь",
  .show = "Показать",
  .sound = "Звук сюда",
  .stop = "Остановить",
  .open = "Открыть",
  .mirroring_now = "идёт показ",
  .speaker = "колонка",
  .open_app = "Открыть Луч",
  .search = "Искать снова",
  .pair_in_app = "Введите код с экрана ТВ в окне Луча",
  .receivers_none = "Приёмников нет",
  .receivers_n = "Приёмников: %u",
  .failed = "%s: не получилось",
};

static const LuchWords UK = {
  .title = "Luch",
  .header = "Показ екрана на ТБ",
  .no_daemon = "Служба Luch не запущена",
  .start_daemon = "Запустити службу Luch",
  .first_run = "Відкрийте Luch на телевізорі: він з’явиться тут",
  .show = "Показати",
  .sound = "Звук сюди",
  .stop = "Зупинити",
  .open = "Відкрити",
  .mirroring_now = "іде показ",
  .speaker = "колонка",
  .open_app = "Відкрити Luch",
  .search = "Шукати знову",
  .pair_in_app = "Введіть код з екрана ТБ у вікні Luch",
  .receivers_none = "Приймачів немає",
  .receivers_n = "Приймачів: %u",
  .failed = "%s: не вийшло",
};

const LuchWords *
luch_words_for (const char *const *langs)
{
  for (guint i = 0; langs && langs[i]; i++) {
    if (g_str_has_prefix (langs[i], "ru"))
      return &RU;
    if (g_str_has_prefix (langs[i], "uk"))
      return &UK;
    if (g_str_has_prefix (langs[i], "en"))
      return &EN;
  }
  return &EN;
}

void
luch_row_free (LuchRow *row)
{
  if (row == NULL)
    return;
  g_free (row->id);
  g_free (row->name);
  g_free (row->model);
  g_free (row->levels);
  g_free (row->step);
  g_free (row);
}

void
luch_action_clear (LuchAction *action)
{
  g_clear_pointer (&action->id, g_free);
  g_clear_pointer (&action->source, g_free);
  action->what = LUCH_DO_NOTHING;
}

/* A TV without Luch: luchd's ids say the way (the GNOME extension's isTv). */
static gboolean
is_other_tv (const char *id)
{
  return g_str_has_prefix (id, "cast:") || g_str_has_prefix (id, "dlna:") || g_str_has_prefix (id, "airplay:") ||
         g_str_has_prefix (id, "miracast:");
}

static JsonObject *
device_of (JsonArray *devices, const char *id)
{
  for (guint i = 0; devices && i < json_array_get_length (devices); i++) {
    JsonNode *n = json_array_get_element (devices, i);
    JsonObject *o;

    if (!JSON_NODE_HOLDS_OBJECT (n))
      continue;
    o = json_node_get_object (n);
    if (g_strcmp0 (json_object_get_string_member_with_default (o, "id", NULL), id) == 0)
      return o;
  }
  return NULL;
}

static gboolean
array_has (JsonObject *o, const char *member, const char *value)
{
  JsonNode *n = json_object_get_member (o, member);
  JsonArray *a;

  if (n == NULL || !JSON_NODE_HOLDS_ARRAY (n))
    return FALSE;
  a = json_node_get_array (n);
  for (guint i = 0; i < json_array_get_length (a); i++) {
    JsonNode *e = json_array_get_element (a, i);
    if (JSON_NODE_HOLDS_VALUE (e) && json_node_get_value_type (e) == G_TYPE_STRING &&
        g_strcmp0 (json_node_get_string (e), value) == 0)
      return TRUE;
  }
  return FALSE;
}

static void
fill_from_device (LuchRow *row, JsonObject *d)
{
  JsonNode *mirror = json_object_get_member (d, "mirror");
  JsonNode *screen = json_object_get_member (d, "screen");
  JsonNode *levels = json_object_get_member (d, "levels");

  if (mirror)
    row->can_mirror = !JSON_NODE_HOLDS_NULL (mirror);
  if (screen && JSON_NODE_HOLDS_VALUE (screen) && json_node_get_value_type (screen) == G_TYPE_BOOLEAN)
    row->screen = json_node_get_boolean (screen);
  row->can_audio = array_has (d, "can", "audio");
  if (levels && JSON_NODE_HOLDS_OBJECT (levels)) {
    const char *text = json_object_get_string_member_with_default (json_node_get_object (levels), "text", NULL);
    if (text && *text)
      row->levels = g_strdup (text);
  }
}

GPtrArray *
luch_rows_parse (GVariant *receivers, const char *devices_json)
{
  GPtrArray *rows = g_ptr_array_new_with_free_func ((GDestroyNotify) luch_row_free);
  g_autoptr (JsonParser) parser = json_parser_new ();
  g_autoptr (GVariant) list = NULL;
  JsonArray *devices = NULL;
  GVariantIter iter;
  const char *id, *name, *model;
  gboolean mirroring;

  if (receivers == NULL)
    return rows;
  if (g_variant_is_of_type (receivers, G_VARIANT_TYPE ("(a(sssssqbb))")))
    list = g_variant_get_child_value (receivers, 0);
  else if (g_variant_is_of_type (receivers, G_VARIANT_TYPE ("a(sssssqbb)")))
    list = g_variant_ref (receivers);
  else
    return rows;

  if (devices_json && json_parser_load_from_data (parser, devices_json, -1, NULL)) {
    JsonNode *root = json_parser_get_root (parser);
    if (root && JSON_NODE_HOLDS_ARRAY (root))
      devices = json_node_get_array (root);
  }

  g_variant_iter_init (&iter, list);
  while (g_variant_iter_next (&iter, "(&s&s&s&s&sqbb)", &id, &name, &model, NULL, NULL, NULL, NULL, &mirroring)) {
    LuchRow *row = g_new0 (LuchRow, 1);
    JsonObject *d = device_of (devices, id);

    row->id = g_strdup (id);
    row->name = g_strdup (name);
    row->model = g_strdup (model);
    row->mirroring = mirroring;
    row->screen = TRUE;
    /* Without Devices (an older luchd) the id tells: every way mirrors but DLNA, which plays files only. */
    row->can_mirror = !g_str_has_prefix (id, "dlna:");
    row->can_audio = !g_str_has_prefix (id, "dlna:") && !g_str_has_prefix (id, "miracast:");
    row->airplay = g_str_has_prefix (id, "airplay:");
    row->miracast = g_str_has_prefix (id, "miracast:");
    if (d)
      fill_from_device (row, d);
    g_ptr_array_add (rows, row);
  }
  return rows;
}

gboolean
luch_rows_mirroring (GPtrArray *rows)
{
  for (guint i = 0; rows && i < rows->len; i++)
    if (((LuchRow *) g_ptr_array_index (rows, i))->mirroring)
      return TRUE;
  return FALSE;
}

GStrv
luch_row_sources (const LuchRow *row)
{
  GStrvBuilder *b = g_strv_builder_new ();
  GStrv ways;

  /* A speaker takes this computer's sound only. */
  if (!row->screen) {
    g_strv_builder_add (b, "audio");
  } else if (row->airplay) {
    g_strv_builder_add_many (b, "fast", "monitor", "window", "audio", NULL);
  } else if (!row->can_mirror) {
    /* A TV that shows no screen may still play this computer's sound (DLNA, as a live stream). */
    if (row->can_audio)
      g_strv_builder_add (b, "audio");
  } else {
    g_strv_builder_add_many (b, "fast", "monitor", "window", "virtual", NULL);
    if (!row->miracast)
      g_strv_builder_add (b, "audio");
  }
  ways = g_strv_builder_end (b);
  g_strv_builder_unref (b);
  return ways;
}

char *
luch_row_source (const LuchRow *row, const char *const *usable)
{
  g_auto (GStrv) ways = luch_row_sources (row);

  for (guint i = 0; ways[i]; i++) {
    if (usable == NULL || g_str_equal (ways[i], "audio") || g_strv_contains (usable, ways[i]))
      return g_strdup (ways[i]);
  }
  return NULL;
}

const LuchRow *
luch_rows_target (GPtrArray *rows, const char *last_id)
{
  for (guint i = 0; last_id && rows && i < rows->len; i++) {
    LuchRow *r = g_ptr_array_index (rows, i);
    if (g_str_equal (r->id, last_id))
      return r;
  }
  for (guint i = 0; rows && i < rows->len; i++) {
    LuchRow *r = g_ptr_array_index (rows, i);
    if (!is_other_tv (r->id))
      return r;
  }
  /* A TV with Cast or AirPlay when there is no other; never a speaker, it has no screen. */
  for (guint i = 0; rows && i < rows->len; i++) {
    LuchRow *r = g_ptr_array_index (rows, i);
    if (!g_str_has_prefix (r->id, "dlna:") && r->screen)
      return r;
  }
  return NULL;
}

LuchAction
luch_tile_tap (GPtrArray *rows, gboolean daemon, const char *last_id, const char *const *usable)
{
  LuchAction a = { LUCH_DO_NOTHING, NULL, NULL };
  const LuchRow *target;

  if (!daemon) {
    a.what = LUCH_DO_START_DAEMON;
    return a;
  }
  if (luch_rows_mirroring (rows)) {
    a.what = LUCH_DO_STOP;
    return a;
  }
  target = luch_rows_target (rows, last_id);
  if (target)
    a.source = luch_row_source (target, usable);
  if (a.source == NULL) {
    a.what = LUCH_DO_OPEN;
    return a;
  }
  a.what = LUCH_DO_MIRROR;
  a.id = g_strdup (target->id);
  return a;
}

LuchAction
luch_row_tap (const LuchRow *row, const char *const *usable)
{
  LuchAction a = { LUCH_DO_NOTHING, NULL, NULL };

  if (row->mirroring) {
    a.what = LUCH_DO_STOP;
    a.id = g_strdup (row->id);
    return a;
  }
  a.source = luch_row_source (row, usable);
  if (a.source == NULL) {
    /* Files only, or no way this computer captures: Luch's window has the rest. */
    a.what = LUCH_DO_APP;
    return a;
  }
  a.what = LUCH_DO_MIRROR;
  a.id = g_strdup (row->id);
  return a;
}

char *
luch_tile_label (GPtrArray *rows, gboolean daemon, const char *note, const LuchWords *w)
{
  guint n = rows ? rows->len : 0;

  for (guint i = 0; i < n; i++) {
    LuchRow *r = g_ptr_array_index (rows, i);
    if (r->mirroring)
      return r->step ? g_strdup_printf ("%s \u00b7 %s", r->name, r->step) : g_strdup (r->name);
  }
  if (!daemon)
    return g_strdup (w->no_daemon);
  if (note && *note)
    return g_strdup (note);
  if (n == 1)
    return g_strdup (((LuchRow *) g_ptr_array_index (rows, 0))->name);
  if (n == 0)
    return g_strdup (w->receivers_none);
  return g_strdup_printf (w->receivers_n, n);
}

char *
luch_row_subtitle (const LuchRow *row, const LuchWords *w)
{
  GPtrArray *parts = g_ptr_array_new ();
  char *line;

  if (row->model && *row->model)
    g_ptr_array_add (parts, row->model);
  else if (!row->screen)
    g_ptr_array_add (parts, (gpointer) w->speaker);
  if (row->mirroring)
    g_ptr_array_add (parts, row->step ? row->step : (gpointer) w->mirroring_now);
  if (row->levels)
    g_ptr_array_add (parts, row->levels);
  g_ptr_array_add (parts, NULL);
  line = g_strjoinv (" · ", (char **) parts->pdata);
  g_ptr_array_free (parts, TRUE);
  return line;
}

const char *
luch_row_button (const LuchRow *row, const char *const *usable, const LuchWords *w)
{
  g_autofree char *source = NULL;

  if (row->mirroring)
    return w->stop;
  source = luch_row_source (row, usable);
  if (source == NULL)
    return w->open;
  return g_str_equal (source, "audio") ? w->sound : w->show;
}

gboolean
luch_was_cancelled (const char *reason)
{
  return reason && g_regex_match_simple ("portal.*cancel|cancelled by the user", reason, G_REGEX_CASELESS, 0);
}

gboolean
luch_asks_for_pairing (const char *reason)
{
  return reason && strstr (reason, "asks for pairing") != NULL;
}

char *
luch_reason (const char *message)
{
  const char *space;

  if (message == NULL)
    return g_strdup ("");
  /* "GDBus.Error:org.freedesktop.DBus.Error.Failed: text" */
  if (g_str_has_prefix (message, "GDBus.Error:") && (space = strchr (message, ' ')))
    return g_strdup (space + 1);
  return g_strdup (message);
}
