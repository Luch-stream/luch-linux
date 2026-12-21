// "Update to 0.5.1": luchd's Update property (luchd/src/update.rs) as one menu item. luchd checks once a day and shows
// the one notification itself; the menu offers the update until it is installed. Plain logic here, the D-Bus calls
// and subprocesses in extension.js, so that node can test it.
// SPDX-License-Identifier: GPL-3.0-or-later

import {fill} from './words.js';

/** The words in the language gettext picked (`tr`: {gettext}; the English here, the rest in ../po/*.po). */
export function words({gettext: _}) {
    return {
        update: v => fill(_('Update to %s'), v),
        updateHow: v => fill(_('Update to %s…'), v),
        downloading: (v, pc) => fill(_('Downloading %s… %s%%'), v, pc),
        installing: v => fill(_('Installing %s…'), v),
        waiting: v => fill(_('%s is installed: it starts when the show ends'), v),
        restarting: _('Restarting Luch…'),
        retry: v => fill(_('Update to %s failed: try again'), v),
        failed: _('Luch was not updated'),
        howTitle: v => fill(_('How to update Luch to %s'), v),
        setcap: _('Allow the fast mode again (asks for the password)'),
        setcapTitle: _('Luch was updated: the fast mode needs your password again'),
        setcapBody: _("The update replaced the fast mode's helper, and its permission to read the screen must be given again. The other modes work."),
        setcapAllow: _('Allow'),
        setcapFailed: _('The fast mode is not allowed: the other modes work'),
        setcapNoCopy: _("The fast mode's helper was not found. Install Luch again with install.sh (the line from the site), and it asks for the password itself. The other modes work."),
        check: _('Look for updates'),
    };
}

/** The property's JSON; null from a luchd without it, or anything unreadable. */
export function parse(json) {
    if (!json)
        return null;
    try {
        const u = JSON.parse(json);
        return u && typeof u === 'object' ? u : null;
    } catch (e) {
        return null;
    }
}

/**
 * What the menu shows: {label, active, action} with action 'install' (luchd installs it), 'how' (tell what to do:
 * a package, a Flatpak, a build from source) or none; null when there is nothing to show.
 */
export function item(u, t) {
    if (!u)
        return null;
    const v = u.latest;
    switch (u.state) {
    case 'downloading':
        return {label: t.downloading(v, u.percent ?? 0), active: false};
    case 'installing':
        return {label: t.installing(v), active: false};
    case 'waiting':
        return {label: t.waiting(v), active: false};
    case 'restarting':
        return {label: t.restarting, active: false};
    }
    if (!u.available)
        return null;
    const action = u.can_install ? 'install' : 'how';
    if (u.state === 'failed' && u.can_install)
        return {label: t.retry(v), active: true, action};
    return {label: u.can_install ? t.update(v) : t.updateHow(v), active: true, action};
}

/** Where setcap is: pkexec wants the full path, and a desktop's PATH often lacks /usr/sbin. */
export const SETCAP = ['/usr/sbin/setcap', '/sbin/setcap', '/usr/bin/setcap'];

/** What root runs to make its luch-kms from the user's copy: the same lines as install.sh's KMS_ROOT_SH ($1 the user's
 * copy, $2 root's, $3 setcap). The capability goes only to a file root owns: on the user's own, any program of the
 * user's could rewrite it in place and keep it. */
export const KMS_ROOT_SH = 'set -e; umask 022; case $2 in /usr/local/libexec/luch/luch-kms|/var/lib/luch-kms/luch-kms) ;; *) echo "luch: not a place for luch-kms: $2" >&2; exit 2;; esac; case $3 in setcap|/usr/sbin/setcap|/sbin/setcap|/usr/bin/setcap|/bin/setcap) ;; *) echo "luch: not setcap: $3" >&2; exit 2;; esac; [ -f "$1" ] && [ ! -L "$1" ] || { echo "luch: not a plain file: $1" >&2; exit 2; }; exec 3<"$1"; u=$(stat -L -c %u /dev/fd/3); [ -f /dev/fd/3 ] && [ ! -L "$1" ] && [ "$(stat -L -c %d:%i /dev/fd/3)" = "$(stat -c %d:%i -- "$1")" ] && [ "$u" != 0 ] && [ "$u" = "${PKEXEC_UID:-${SUDO_UID:-$u}}" ] || { echo "luch: $1 is not a file of the user who asked" >&2; exit 2; }; install -d -o root -g root -m 0755 "${2%/*}"; rm -f "$2.new"; cat <&3 >"$2.new"; chown root:root "$2.new"; chmod 0755 "$2.new"; "$3" cap_sys_admin+ep "$2.new"; mv -f "$2.new" "$2"';

/** Root's two places for its luch-kms: the only ones KMS_ROOT_SH writes to. */
export const ROOT_KMS = ['/usr/local/libexec/luch/luch-kms', '/var/lib/luch-kms/luch-kms'];

/** Gives the fast mode its permission back after an update, through polkit's password dialog: root's copy made again
 * from the user's, `from` as luchd names it while it is there (`here.fromThere`), else the user's luch-kms found here
 * (`here.copy`: an older luchd kept only `setcap`, and root's file may never have been made); with neither, setcap on
 * root's own file when it is there (`here.exists`). Null when there is nothing to do: setcap is never run on a file
 * that is not there, nor on one outside root's two places (a file the user owns). */
export function setcapArgv(setcap, path, from, here = {}) {
    if (!ROOT_KMS.includes(path))
        return null;
    const copy = from && here.fromThere ? from : here.copy;
    if (copy)
        return ['pkexec', '/bin/sh', '-c', KMS_ROOT_SH, 'sh', copy, path, setcap];
    if (here.exists)
        return ['pkexec', setcap, 'cap_sys_admin+ep', path];
    return null;
}

/** The system's updater for "how": GNOME Software on its updates page, when it is there. */
export function softwareArgv(kind) {
    return kind === 'package' || kind === 'flatpak' ? ['gnome-software', '--mode=updates'] : null;
}
