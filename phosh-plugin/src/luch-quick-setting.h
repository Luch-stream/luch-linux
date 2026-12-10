/*
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

#pragma once

#include <glib-object.h>

G_BEGIN_DECLS

/*
 * The Luch tile, a PhoshQuickSetting. Its type is made at run time from Phosh's own (sizes asked from GType, every
 * property set by name), so the plugin builds without Phosh's private headers and loads in any Phosh whose quick
 * settings take plugins. G_TYPE_INVALID when Phosh's types are not in this process.
 */
GType luch_quick_setting_get_type (void);

G_END_DECLS
