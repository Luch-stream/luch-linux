#!/bin/bash
# Luch for the Steam Deck, step one: download the Luch Flatpak and start its installer (luch-setup).
# This is what the "Install Luch" shortcut from the site runs. Sources are tried in turn: ALS first, GitHub if ALS
# does not answer (LUCH_SOURCES="github als" turns that round).
set -u
APP=toxblh.luch.Luch
SOURCES=${LUCH_SOURCES:-"als github"}
URL_als=https://altlinux.space/plafonlinux/luch-linux/releases/download/deck-latest
URL_github=https://github.com/plafonlinux/luch-linux/releases/download/deck-latest

case "${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}" in ru*) RU=1 ;; *) RU=0 ;; esac
t() { if [ "$RU" = 1 ]; then echo "$2"; else echo "$1"; fi; }
kd() { command -v kdialog >/dev/null && kdialog --title "$(t Luch Луч)" "$@"; }
die() { kd --error "$1" || echo "$1" >&2; exit 1; }

command -v flatpak >/dev/null || die "$(t 'Flatpak is not installed on this system.' 'В системе нет Flatpak.')"
# A Steam Deck's user has no password until one is set, and the setup asks for it once (Decky's folder belongs to root).
if [ "$(passwd -S "$(id -un)" 2>/dev/null | cut -d' ' -f2)" = NP ]; then
    die "$(t 'Set a password for this user first: open Konsole, type passwd, choose a password, then open this shortcut again.' \
             'Сначала задайте пароль пользователя: откройте Konsole, наберите passwd, придумайте пароль и откройте этот ярлык снова.')"
fi
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT

# Run again from the shortcut when Luch is already there: ask whether to reinstall it (the latest version is downloaded) or remove it.
if command -v kdialog >/dev/null && flatpak info --user "$APP" >/dev/null 2>&1 && grep -qs '"name": *"Luch' "$HOME"/homebrew/plugins/*/plugin.json; then
    kd --yes-label "$(t Reinstall Переустановить)" --no-label "$(t Remove Удалить)" --cancel-label "$(t Close Закрыть)" \
        --yesnocancel "$(t 'Luch is already installed on this Steam Deck.' 'Луч уже установлен на этом Steam Deck.')"$'\n\n'"$(t 'Reinstall it (the latest version is downloaded), or remove it?' 'Переустановить (скачается последняя версия) или удалить?')"
    case $? in
        0) ;;                                                    # reinstall: go on to the download
        1) flatpak run --command=luch-setup "$APP" --remove &&
               kd --msgbox "$(t 'Luch has been removed.' 'Луч удалён.')"; exit 0 ;;
        *) exit 0 ;;
    esac
fi

ref=$(kd --progressbar "$(t 'Downloading the Luch installer...' 'Скачиваем установщик Луча...')" 0)   # 0: a busy bar
close() { [ -n "$ref" ] && qdbus6 $ref close >/dev/null 2>&1 || true; }

got=
for src in $SOURCES; do
    base=URL_$src; base=${!base}
    if curl -fsSL -m 120 -o "$tmp/luch.flatpak" "$base/luch.flatpak" && curl -fsSL -m 20 -o "$tmp/luch.flatpak.sha256" "$base/luch.flatpak.sha256" &&
        (cd "$tmp" && sha256sum -c --status luch.flatpak.sha256); then got=$src; break; fi
    echo "luch-install: $src did not give a good file, trying the next source" >&2
done
[ -n "$got" ] || { close; die "$(t 'Could not download the installer (tried ALS and GitHub). Check the network and try again.' 'Не удалось скачать установщик (пробовали ALS и GitHub). Проверьте сеть и повторите.')"; }

flatpak install --user --noninteractive -y --reinstall "$tmp/luch.flatpak" >"$tmp/flatpak.log" 2>&1 ||
    { close; die "$(t 'The Flatpak did not install:' 'Flatpak не установился:')"$'\n'"$(tail -n 5 "$tmp/flatpak.log")"; }
close
exec flatpak run --command=luch-setup "$APP"
