// How a TV is reached, in the Quick Settings menu: the way's icon on the row, small badges for what it can do, and
// in the row's menu every way to that TV with one line on what it is, the one in use marked (ways.js decides what).
// SPDX-License-Identifier: GPL-3.0-or-later
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Clutter from 'gi://Clutter';
import Pango from 'gi://Pango';
import St from 'gi://St';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import * as Ways from './ways.js';

let DIR = null;
const ICONS = new Map();

/** Where the icons are: the extension's icons/ folder. Called from enable(). */
export function init(path) {
    DIR = path ? `${path}/icons` : null;
    ICONS.clear();
}

/** The icon of a way or a badge, or null for a way the extension has no picture of. */
export function icon(what, isBadge = false) {
    if (!what || !DIR)
        return null;
    const name = Ways.iconName(what, isBadge);
    if (!ICONS.has(name))
        ICONS.set(name, Gio.icon_new_for_string(`${DIR}/${name}`));
    return ICONS.get(name);
}

/** A name over its line in smaller type, for one way in the list; the line wraps rather than loses its end. */
function twoLines(label, name, line) {
    label.clutter_text.line_wrap = true;
    label.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
    const text = GLib.markup_escape_text(name, -1) +
        (line ? `\n<small>${GLib.markup_escape_text(line, -1)}</small>` : '');
    label.clutter_text.set_markup(text);
}

/** The row's badges, small and dim after its name: low delay, the screen, videos, sound only, a speaker. */
export function addBadges(item, view) {
    if (view.badges.length === 0)
        return;
    const box = new St.BoxLayout({y_align: Clutter.ActorAlign.CENTER, style: 'spacing: 4px; margin: 0 6px;'});
    for (const b of view.badges)
        box.add_child(new St.Icon({gicon: icon(b, true), icon_size: 12, opacity: 170}));
    item.insert_child_above(box, item.label);
}

/**
 * The end of a row's menu: every way to the TV, each with its icon and one line, the automatic one said so and the
 * one in use marked; what the way in use cannot do, greyed with why. Picking a way calls `pick(kind)`, the
 * automatic one `pick(null)`.
 */
export function addWays(menu, view, w, pick) {
    menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem(view.ways.length > 1 ? w.otherWays : w.ways));
    for (const x of view.ways) {
        const item = new PopupMenu.PopupImageMenuItem(x.name, icon(x.way) ?? 'video-display-symbolic');
        twoLines(item.label, x.auto ? `${x.name} · ${w.auto}` : x.name, x.line);
        if (view.ways.length > 1) {
            item.setOrnament(x.chosen ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE);
            item.connect('activate', () => pick(x.auto ? null : x.kind));
        } else {
            item.reactive = false;
        }
        menu.addMenuItem(item);
    }
    for (const why of Ways.missing(view, w)) {
        const item = new PopupMenu.PopupMenuItem(why, {reactive: false});
        item.setSensitive(false);
        menu.addMenuItem(item);
    }
}
