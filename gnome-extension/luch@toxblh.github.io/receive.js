// "Receive on this computer": luch-recv, the Linux receiver, runs as the user service luch-recv.service
// (contrib/luch-recv.service, installed by install.sh), switched on and off with systemctl. Plain logic here, the
// subprocesses in extension.js, so that node can test it.
// SPDX-License-Identifier: GPL-3.0-or-later

export const UNIT = 'luch-recv.service';

/** Asks systemd how the receiver stands: its unit's LoadState and ActiveState. */
export function stateArgv() {
    return ['systemctl', '--user', 'show', '--property=LoadState,ActiveState', UNIT];
}

/**
 * What `systemctl show` said: true (on, or starting), false (off, or failed), null (not installed: no switch).
 * @param {string} out
 */
export function receiveState(out) {
    const props = Object.fromEntries(out.split('\n')
        .map(l => l.trim().split('='))
        .filter(kv => kv.length === 2));
    if (!props.LoadState || props.LoadState === 'not-found')
        return null;
    return ['active', 'activating', 'reloading'].includes(props.ActiveState);
}

/** On: started now and with every login after; off: stopped and not started again. */
export function toggleArgv(on) {
    return ['systemctl', '--user', on ? 'enable' : 'disable', '--now', UNIT];
}
