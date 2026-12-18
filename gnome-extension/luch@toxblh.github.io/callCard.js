// The call card: a small panel over everything (full-screen windows too), from the moment a phone's call rings
// until it ends. Ringing: Decline and Answer. In a call: Mute, Keypad (tones) and Hang up, with the time talked.
// Not a notification: GNOME shows those one at a time, and a call's would wait behind another. It can be dragged
// anywhere; it stays where it was put until the session ends. The logic is call.js's.
// SPDX-License-Identifier: GPL-3.0-or-later
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Call from './call.js';
import {vbox} from './box.js';

const IFACE = `<node>
  <interface name="dev.luch.Calls1">
    <method name="Calls"><arg type="s" direction="out"/></method>
    <method name="Answer"><arg name="phone" type="s" direction="in"/><arg name="call" type="s" direction="in"/></method>
    <method name="Decline"><arg name="phone" type="s" direction="in"/><arg name="call" type="s" direction="in"/></method>
    <method name="Hangup"><arg name="phone" type="s" direction="in"/><arg name="call" type="s" direction="in"/></method>
    <method name="SendTones"><arg name="phone" type="s" direction="in"/><arg name="call" type="s" direction="in"/><arg name="tones" type="s" direction="in"/></method>
    <method name="Mute"><arg name="phone" type="s" direction="in"/><arg name="on" type="b" direction="in"/></method>
    <signal name="CallsChanged"><arg name="calls" type="s"/></signal>
  </interface>
</node>`;
const CallsProxy = Gio.DBusProxy.makeProxyWrapper(IFACE);

const ICONS = {
    answer: 'call-start-symbolic', decline: 'call-stop-symbolic', hangup: 'call-stop-symbolic',
    mute: 'microphone-sensitivity-muted-symbolic', keypad: 'input-dialpad-symbolic',
};

export default class CallCard {
    /** @param lang  'en', 'ru' or 'uk' */
    constructor(lang) {
        this.w = Call.words(lang);
        this.talk = new Call.Talk();
        this.json = '[]';
        this.keypad = false;
        this.placed = null;
        this.actor = null;
        this.proxy = new CallsProxy(Gio.DBus.session, 'dev.luch.Luch1', '/dev/luch/Calls1', (proxy, error) => {
            if (error)
                return;
            this.signal = proxy.connectSignal('CallsChanged', (_p, _s, [calls]) => this.update(calls));
            this.ownerId = proxy.connect('notify::g-name-owner', () => this.fetch());
            this.fetch();
        }, null, Gio.DBusProxyFlags.DO_NOT_AUTO_START);
    }

    fetch() {
        if (!this.proxy?.g_name_owner) {
            this.update('[]');
            return;
        }
        this.proxy.CallsAsync().then(([calls]) => this.update(calls)).catch(() => {});
    }

    /** luchd's Calls: the card as they say, made, changed or taken away. */
    update(json) {
        this.json = json;
        const v = Call.view(json, this.talk, Date.now(), this.w);
        if (!v) {
            this.hide();
            return;
        }
        if (v.state === 'ringing')
            this.keypad = false;
        this.draw(v);
        // The timer: once a second while a call is talked in.
        if (v.state === 'active' && !this.tick)
            this.tick = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 1, () => {
                const again = Call.view(this.json, this.talk, Date.now(), this.w);
                if (again?.state !== 'active') {
                    this.tick = 0;
                    return GLib.SOURCE_REMOVE;
                }
                this.statusLabel?.set_text(again.status);
                return GLib.SOURCE_CONTINUE;
            });
    }

    act(what, v, arg) {
        const p = this.proxy;
        const done = {
            answer: () => p.AnswerAsync(v.phone, v.id),
            decline: () => p.DeclineAsync(v.phone, v.id),
            hangup: () => p.HangupAsync(v.phone, v.id),
            mute: () => p.MuteAsync(v.phone, !v.muted),
            tone: () => p.SendTonesAsync(v.phone, v.id, arg),
        }[what]?.();
        done?.catch(e => Main.notifyError('Luch', `${e.message ?? e}`.replace(/^GDBus\.Error:[^:]*:\s*/, '')));
    }

    button(what, v) {
        const label = what === 'mute' && v.muted ? this.w.unmute : this.w[what];
        const b = new St.Button({
            style_class: `luch-call-button luch-call-${what}${what === 'mute' && v.muted ? ' luch-call-on' : ''}` +
                `${what === 'keypad' && this.keypad ? ' luch-call-on' : ''}`,
            can_focus: true, reactive: true, accessible_name: label,
        });
        const inside = vbox({x_align: Clutter.ActorAlign.CENTER});
        inside.add_child(new St.Icon({icon_name: ICONS[what], style_class: 'luch-call-icon'}));
        inside.add_child(new St.Label({text: label, style_class: 'luch-call-button-label'}));
        b.set_child(inside);
        b.connect('clicked', () => {
            if (what === 'keypad') {
                this.keypad = !this.keypad;
                this.update(this.json);
            } else {
                this.act(what, v);
            }
        });
        return b;
    }

    draw(v) {
        if (!this.actor) {
            this.actor = vbox({style_class: 'luch-call-card', reactive: true});
            Main.layoutManager.addTopChrome(this.actor, {affectsInputRegion: true, trackFullscreen: false});
            this.drag();
        }
        this.actor.destroy_all_children();
        const top = vbox({style_class: 'luch-call-top'});
        top.add_child(new St.Label({text: v.who, style_class: 'luch-call-who'}));
        if (v.second)
            top.add_child(new St.Label({text: v.second, style_class: 'luch-call-second'}));
        this.statusLabel = new St.Label({text: v.status, style_class: 'luch-call-status'});
        top.add_child(this.statusLabel);
        const where = [v.where, v.voice, v.more].filter(Boolean).join(' · ');
        if (where)
            top.add_child(new St.Label({text: where, style_class: 'luch-call-where'}));
        this.actor.add_child(top);
        if (this.keypad && v.state !== 'ringing') {
            const pad = vbox({style_class: 'luch-call-pad'});
            for (const row of Call.KEYS) {
                const line = new St.BoxLayout({style_class: 'luch-call-pad-row', x_align: Clutter.ActorAlign.CENTER});
                for (const k of row) {
                    const key = new St.Button({label: k, style_class: 'luch-call-key', can_focus: true});
                    key.connect('clicked', () => this.act('tone', v, k));
                    line.add_child(key);
                }
                pad.add_child(line);
            }
            this.actor.add_child(pad);
        }
        const row = new St.BoxLayout({style_class: 'luch-call-buttons', x_align: Clutter.ActorAlign.CENTER});
        for (const what of v.buttons)
            row.add_child(this.button(what, v));
        this.actor.add_child(row);
        this.place();
    }

    /** Where it was dragged to, else the top right corner of the main monitor, under the panel. */
    place() {
        const m = Main.layoutManager.primaryMonitor;
        if (!m || !this.actor)
            return;
        const [, w] = this.actor.get_preferred_width(-1);
        const [, h] = this.actor.get_preferred_height(w);
        let [x, y] = this.placed ?? [m.x + m.width - w - 16, m.y + Main.panel.height + 12];
        x = Math.max(m.x, Math.min(x, m.x + m.width - w));
        y = Math.max(m.y, Math.min(y, m.y + m.height - h));
        this.actor.set_position(Math.round(x), Math.round(y));
    }

    drag() {
        let from = null;
        this.actor.connect('button-press-event', (_a, e) => {
            const [ex, ey] = e.get_coords();
            from = [ex - this.actor.x, ey - this.actor.y];
            return Clutter.EVENT_PROPAGATE;
        });
        this.actor.connect('motion-event', (_a, e) => {
            if (!from || !(e.get_state() & Clutter.ModifierType.BUTTON1_MASK))
                return Clutter.EVENT_PROPAGATE;
            const [ex, ey] = e.get_coords();
            this.placed = [ex - from[0], ey - from[1]];
            this.place();
            return Clutter.EVENT_STOP;
        });
        this.actor.connect('button-release-event', () => {
            from = null;
            return Clutter.EVENT_PROPAGATE;
        });
    }

    hide() {
        if (this.tick) {
            GLib.source_remove(this.tick);
            this.tick = 0;
        }
        this.keypad = false;
        if (this.actor) {
            Main.layoutManager.removeChrome(this.actor);
            this.actor.destroy();
            this.actor = null;
        }
    }

    destroy() {
        this.hide();
        if (this.proxy) {
            if (this.signal)
                this.proxy.disconnectSignal(this.signal);
            if (this.ownerId)
                this.proxy.disconnect(this.ownerId);
            this.proxy = null;
        }
    }
}
