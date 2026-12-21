/*
 * What the Luch quick setting shows and does, decided without Phosh or GTK: the TVs luchd lists, the tile's state
 * and label, what a tap does, and what each TV's row in the status page does. Kept apart so it is tested alone
 * (tests/test-tile.c), against the same cases as the GNOME extension's tile (tests/tile-cases.json).
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

#pragma once

#include <glib.h>

G_BEGIN_DECLS

/* One TV (or speaker) of luchd's Receivers(), with what Devices() says of it. */
typedef struct {
  char     *id;
  char     *name;
  char     *model;
  gboolean  mirroring;
  gboolean  screen;      /* FALSE: a speaker (Devices' "screen": false) */
  gboolean  can_mirror;  /* Devices' "mirror" is not null (an older luchd: not a dlna: id) */
  gboolean  can_audio;   /* "audio" in Devices' "can" */
  gboolean  airplay;
  gboolean  miracast;
  char     *levels;      /* Devices' levels.text, NULL when unknown */
  char     *step;        /* a show on its way: MirrorProgress' words (set by the caller), NULL otherwise */
} LuchRow;

void       luch_row_free (LuchRow *row);

/*
 * The rows from luchd's Receivers() reply (a(sssssqbb), or the tuple wrapping it) and Devices() JSON (NULL or
 * unreadable: an older luchd, and the ids tell the way). A GPtrArray of LuchRow, in luchd's order.
 */
GPtrArray *luch_rows_parse (GVariant *receivers, const char *devices_json);

/* The tile is on while something is shown. */
gboolean   luch_rows_mirroring (GPtrArray *rows);

/* The ways of showing a row offers, best first, as the GNOME menu has them (rows.js `sources`). */
GStrv      luch_row_sources (const LuchRow *row);

/*
 * The way a tap shows the row: its first way this computer can capture (luchd's Sources(); NULL: an older luchd,
 * every way), "audio" needing no capture. NULL: none (a TV for files only).
 */
char      *luch_row_source (const LuchRow *row, const char *const *usable);

typedef enum {
  LUCH_DO_NOTHING,
  LUCH_DO_START_DAEMON, /* luchd is not running */
  LUCH_DO_STOP,         /* stop every row that is mirroring */
  LUCH_DO_MIRROR,       /* Mirror(id, source) */
  LUCH_DO_OPEN,         /* open the status page (the list of TVs) */
  LUCH_DO_APP,          /* open Luch's window (a TV for files only) */
} LuchDo;

typedef struct {
  LuchDo  what;
  char   *id;     /* LUCH_DO_MIRROR */
  char   *source; /* LUCH_DO_MIRROR */
} LuchAction;

void       luch_action_clear (LuchAction *action);

/*
 * The TV a tap on the tile shows: the last one shown while it is listed, else the first Luch receiver, else the
 * first TV with a screen that mirrors (as the GNOME tile). NULL: none.
 */
const LuchRow *luch_rows_target (GPtrArray *rows, const char *last_id);

/* A tap on the tile. */
LuchAction luch_tile_tap (GPtrArray *rows, gboolean daemon, const char *last_id, const char *const *usable);

/* A tap on a row's button in the status page. */
LuchAction luch_row_tap (const LuchRow *row, const char *const *usable);

/* The words: English in the code, the translations in po/ (gettext domain GETTEXT_PACKAGE). */
typedef struct {
  const char *title;
  const char *header;
  const char *no_daemon;
  const char *start_daemon;
  const char *first_run;
  const char *show;
  const char *sound;
  const char *stop;
  const char *open;
  const char *mirroring_now;
  const char *speaker;
  const char *open_app;
  const char *search;
  const char *pair_in_app;
  const char *receivers_none;
  const char *receivers_n;   /* printf: %u */
  const char *failed;        /* printf: %s, the TV */
} LuchWords;

/* Where the translations are (LOCALEDIR when the plugin loads; the build's po/ in the tests). */
void       luch_i18n_init (const char *localedir);

/*
 * The words for `langs` (g_get_language_names()): English when the first of English, Russian or Ukrainian named is
 * English, or none is; else gettext's translation for this process' language.
 */
const LuchWords *luch_words_for (const char *const *langs);

/*
 * The tile's line under its icon: the TV shown (and its step while the show is on its way), else `note` (what is
 * happening now), else the only TV's name or how many there are.
 */
char      *luch_tile_label (GPtrArray *rows, gboolean daemon, const char *note, const LuchWords *w);

/* A row's line under its name: its model, "mirroring", its volume and battery. */
char      *luch_row_subtitle (const LuchRow *row, const LuchWords *w);

/* The button of a row: Show, Sound, Stop, or Open (a TV for files only, in Luch's window). */
const char *luch_row_button (const LuchRow *row, const char *const *usable, const LuchWords *w);

/* The person closed the screen picker: nothing to tell them (the GNOME extension's "cancelled" kind). */
gboolean   luch_was_cancelled (const char *reason);

/* luchd's refusal while a TV waits for the code on its screen. */
gboolean   luch_asks_for_pairing (const char *reason);

/* A D-Bus error's message without its GDBus.Error:name prefix (newly allocated). */
char      *luch_reason (const char *message);

G_END_DECLS
