// The rows of buttons in a TV's options in the Quick Settings menu: how to show it, what to send, the TV's own
// actions, and how it is reached (every way to that TV as one line, the one in use marked; ways.js decides what).
// SPDX-License-Identifier: GPL-3.0-or-later
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Clutter from 'gi://Clutter';
import Pango from 'gi://Pango';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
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

/** A hint under a button while the pointer rests on it or it has the keyboard's focus: the Shell's own tooltip. */
function addTooltip(button, text) {
    let label = null;
    let timer = 0;
    const stop = () => {
        if (timer)
            GLib.source_remove(timer);
        timer = 0;
    };
    const hide = () => {
        stop();
        label?.destroy();
        label = null;
    };
    const show = () => {
        timer = 0;
        if (label || !button.mapped)
            return GLib.SOURCE_REMOVE;
        label = new St.Label({style_class: 'dash-label luch-tooltip', text});
        label.clutter_text.line_wrap = true;
        label.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
        Main.layoutManager.uiGroup.add_child(label);
        const [, natural] = label.get_preferred_width(-1);
        label.width = Math.min(natural, 360);
        const [x, y] = button.get_transformed_position();
        const monitor = Main.layoutManager.findMonitorForActor(button) ?? Main.layoutManager.primaryMonitor;
        const left = Math.max(monitor.x, Math.min(x, monitor.x + monitor.width - label.width));
        // Under the button, or over it where the screen ends.
        const below = y + button.height + 4;
        const top = below + label.height > monitor.y + monitor.height ? y - label.height - 4 : below;
        label.set_position(Math.round(left), Math.round(top));
        return GLib.SOURCE_REMOVE;
    };
    button.connect('notify::hover', () => {
        if (button.hover && !timer && !label)
            timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 500, show);
        else if (!button.hover)
            hide();
    });
    button.connect('key-focus-in', () => {
        stop();
        show();
    });
    button.connect('key-focus-out', () => hide());
    button.connect('notify::mapped', () => !button.mapped && hide());
    button.connect('destroy', hide);
}

/**
 * One line of small round buttons in a row's options, each with its icon and its name (said by a screen reader,
 * shown in the line's caption while the pointer or the keyboard is on it). `buttons`: {name, icon (an icon name or
 * a Gio.Icon), hint (a longer tooltip), checked (a toggle: the one in use), run(keyboard)}. The caption says `caption` the
 * rest of the time. Clicking runs `run`; it closes the menu unless `stay`. Arrow keys move between the buttons.
 */
export function addButtons(menu, buttons, {caption = '', stay = false, label = ''} = {}) {
    if (buttons.length === 0)
        return null;
    const item = new PopupMenu.PopupBaseMenuItem({reactive: false, can_focus: false});
    item.add_style_class_name('luch-buttons');
    if (label)
        item.accessible_name = label;
    const box = new St.BoxLayout({style_class: 'luch-button-box', y_align: Clutter.ActorAlign.CENTER});
    item.add_child(box);
    const said = new St.Label({style_class: 'luch-caption', text: caption, x_expand: true,
        y_align: Clutter.ActorAlign.CENTER});
    said.clutter_text.ellipsize = Pango.EllipsizeMode.END;
    said.opacity = 190;
    item.add_child(said);
    const made = [];
    for (const b of buttons) {
        const params = {
            style_class: 'icon-button luch-button', can_focus: true, accessible_name: b.name,
            child: new St.Icon({icon_size: 16, ...(typeof b.icon === 'string' ? {icon_name: b.icon} : {gicon: b.icon})}),
        };
        if (b.checked !== undefined)
            Object.assign(params, {toggle_mode: true, checked: b.checked});
        const button = new St.Button(params);
        const over = () => (said.text = b.name);
        const back = () => (said.text = caption);
        button.connect('notify::hover', () => (button.hover ? over() : !button.has_key_focus() && back()));
        button.connect('key-focus-in', over);
        button.connect('key-focus-out', back);
        if (b.hint && b.hint !== b.name)
            addTooltip(button, b.hint);
        button.connect('clicked', () => {
            // A toggle stays as it was until the menu is drawn again with what was picked.
            if (b.checked !== undefined)
                button.checked = b.checked;
            b.run(button.has_key_focus());
            if (!stay)
                item.activate(Clutter.get_current_event());
        });
        box.add_child(button);
        made.push(button);
    }
    menu.addMenuItem(item);
    return made;
}

/**
 * The end of a row's options: the way to the TV as one line of buttons, the one in use marked and named, each way's
 * words (and what the one in use cannot do) in its tooltip; nothing when there is no choice. Picking a way calls
 * `pick(kind, keyboard)`, the automatic one `pick(null, keyboard)` (`keyboard`: picked from the keyboard, whose focus
 * then stays on it); the menu stays open, drawn again for that way.
 */
export function addWays(menu, view, w, pick) {
    const c = Ways.choice(view, w);
    if (!c)
        return null;
    return addButtons(menu, c.items.map(x => ({
        name: x.name, hint: x.hint, checked: x.chosen, icon: icon(x.way) ?? 'video-display-symbolic',
        run: keyboard => pick(x.pick, keyboard),
    })), {caption: c.label, label: c.label, stay: true});
}
