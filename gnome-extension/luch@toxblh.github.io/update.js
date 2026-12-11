// "Update to 0.5.1": luchd's Update property (luchd/src/update.rs) as one menu item. luchd checks once a day and shows
// the one notification itself; the menu offers the update until it is installed. Plain logic here, the D-Bus calls
// and subprocesses in extension.js, so that node can test it.
// SPDX-License-Identifier: GPL-3.0-or-later

/** The words in one language: 'en', 'ru' or 'uk'. */
export function words(lang) {
    return lang === 'ru' ? {
        update: v => `Обновить до ${v}`,
        updateHow: v => `Обновить до ${v}…`,
        downloading: (v, pc) => `Скачиваю ${v}… ${pc} %`,
        installing: v => `Устанавливаю ${v}…`,
        waiting: v => `${v} установлен: включится, когда показ закончится`,
        restarting: 'Перезапускаю Луч…',
        retry: v => `Не обновилось до ${v}: попробовать ещё раз`,
        failed: 'Луч не обновился',
        howTitle: v => `Как обновить Луч до ${v}`,
        setcap: 'Разрешить быстрый режим снова (спросит пароль)',
        setcapTitle: 'Луч обновился: быстрому режиму снова нужен пароль',
        setcapBody: 'Обновление заменило помощника быстрого режима, и его право читать экран нужно дать снова. Остальные режимы работают.',
        setcapAllow: 'Разрешить',
        setcapFailed: 'Быстрый режим не разрешён: остальные режимы работают',
        setcapNoCopy: 'Помощник быстрого режима не найден. Установите Луч заново через install.sh (строка с сайта): установка сама спросит пароль. Остальные режимы работают.',
        check: 'Проверять обновления',
    } : lang === 'uk' ? {
        update: v => `Оновити до ${v}`,
        updateHow: v => `Оновити до ${v}…`,
        downloading: (v, pc) => `Завантажую ${v}… ${pc} %`,
        installing: v => `Встановлюю ${v}…`,
        waiting: v => `${v} встановлено: запрацює, коли показ закінчиться`,
        restarting: 'Перезапускаю Luch…',
        retry: v => `Не вдалося оновити до ${v}: спробувати ще раз`,
        failed: 'Luch не оновився',
        howTitle: v => `Як оновити Luch до ${v}`,
        setcap: 'Знову дозволити швидкий режим (запитає пароль)',
        setcapTitle: 'Luch оновився: швидкому режиму знову потрібен пароль',
        setcapBody: 'Оновлення замінило помічника швидкого режиму, і його право читати екран треба надати знову. Інші режими працюють.',
        setcapAllow: 'Дозволити',
        setcapFailed: 'Швидкий режим не дозволено: інші режими працюють',
        setcapNoCopy: 'Помічника швидкого режиму не знайдено. Встановіть Luch знову через install.sh (рядок із сайту): встановлення саме запитає пароль. Інші режими працюють.',
        check: 'Перевіряти оновлення',
    } : {
        update: v => `Update to ${v}`,
        updateHow: v => `Update to ${v}…`,
        downloading: (v, pc) => `Downloading ${v}… ${pc}%`,
        installing: v => `Installing ${v}…`,
        waiting: v => `${v} is installed: it starts when the show ends`,
        restarting: 'Restarting Luch…',
        retry: v => `Update to ${v} failed: try again`,
        failed: 'Luch was not updated',
        howTitle: v => `How to update Luch to ${v}`,
        setcap: 'Allow the fast mode again (asks for the password)',
        setcapTitle: 'Luch was updated: the fast mode needs your password again',
        setcapBody: 'The update replaced the fast mode\'s helper, and its permission to read the screen must be given again. The other modes work.',
        setcapAllow: 'Allow',
        setcapFailed: 'The fast mode is not allowed: the other modes work',
        setcapNoCopy: 'The fast mode\'s helper was not found. Install Luch again with install.sh (the line from the site), and it asks for the password itself. The other modes work.',
        check: 'Look for updates',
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
