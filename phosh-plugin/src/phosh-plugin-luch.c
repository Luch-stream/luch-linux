/*
 * The module Phosh loads from its plugins directory: it adds the Luch tile to the quick-setting extension point.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

#include "luch-quick-setting.h"

#include <gio/gio.h>

/* Phosh's phosh-plugin.h names it so; it is copied here to build without Phosh's headers. */
#define PHOSH_PLUGIN_EXTENSION_POINT_QUICK_SETTING_WIDGET "phosh-quick-setting-widget"

G_MODULE_EXPORT void g_io_module_load (GIOModule *module);
G_MODULE_EXPORT void g_io_module_unload (GIOModule *module);
G_MODULE_EXPORT char **g_io_phosh_plugin_luch_quick_setting_query (void);

void
g_io_module_load (GIOModule *module)
{
  GType type = luch_quick_setting_get_type ();

  /* Phosh's types are not there (another program scanning the directory): nothing to add. */
  if (type == G_TYPE_INVALID)
    return;

  /* The type stays registered, so the code must stay loaded. */
  g_type_module_use (G_TYPE_MODULE (module));
  g_io_extension_point_implement (PHOSH_PLUGIN_EXTENSION_POINT_QUICK_SETTING_WIDGET, type, PLUGIN_NAME, 10);
}

void
g_io_module_unload (GIOModule *module)
{
}

char **
g_io_phosh_plugin_luch_quick_setting_query (void)
{
  char *extension_points[] = { PHOSH_PLUGIN_EXTENSION_POINT_QUICK_SETTING_WIDGET, NULL };

  return g_strdupv (extension_points);
}
