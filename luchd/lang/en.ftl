# luchd's own words in English: the tray's menu, its notifications, the car's screen. Every other language has the
# same ids with the same { $arguments }; what one lacks is said in English.

## The tray's menu

tray-showing-on = Showing on { $names }
tray-stop = Stop showing
tray-stop-on = Stop showing on { $name }
tray-stop-all = Stop all
tray-open = Open Luch
tray-show-here = Show this screen on
tray-no-tvs = No TVs found yet
tray-ask = Ask for the screen…
tray-settings = Settings
tray-autostart = Start at login
tray-quit = Quit Luch
tray-allow-fast = Allow the fast mode again (asks for the password)

## Updates: what a person does to update, by the way Luch was installed

update-how-atomic = Luch comes with the system: it is updated with the next system update.
update-how-alt = Update it with the system: in Software (Updates), or in a terminal: sudo apt-get update && sudo apt-get dist-upgrade
update-how-package = Update it the way you update the system: the Software app or the package manager.
update-how-flatpak = Update it in Discover or Software, or in a terminal: flatpak update
update-how-source = Built from source: in its folder run git pull && ./install.sh

## A new version, and the start after an update

update-out-title = Luch { $version } is out
update-out-body = Updating takes a minute and does not interrupt a show on the TV.
update-out-button = Update
updated-title = Luch is updated to { $version }
updated-relogin = The menu in the top bar updates at your next login.

## The fast mode's password after an update

fast-notice-title = Luch was updated: the fast mode needs your password again
fast-notice-body = The update replaced the fast mode's helper, and its permission to read the screen must be given again. The other modes work.
fast-notice-button = Allow
fast-failed-no-copy = The fast mode's helper was not found. Install Luch again with install.sh (the line from the site), and it asks for the password itself. The other modes work.
fast-failed = The fast mode is not allowed: the other modes work

## When the TV does not open the show, and when another device stops it

not-shown = The TV did not open the player. Open Luch on the TV and the show opens (it waits a minute). To have it open by itself: Luch's settings on the TV, "Open shows by itself".
nobody-opened = Nobody opened the show on the TV
stopped-elsewhere-anon = Another device stopped the show
stopped-elsewhere = { $who } stopped the show

## A show moved to another TV: luch-proto's English words, said again

move-moved = Moved to { $to }
move-failed = Could not move to { $to }: { $why }.
move-failed-still = Could not move to { $to }: { $why }. Still on { $on }.
move-no-start = it did not start
move-no-start-30 = it did not start within 30 s

## The file managers' menus after an upgrade from the package that carried them

menus-kept-title = Luch's "Show on TV" menu is kept
menus-kept-body = The file manager's menu no longer comes with the luch package: it is installed for you now, and in Luch's Settings, Desktop integration. Close the file manager once to see it.
menus-gone-title = Luch's "Show on TV" menu is gone
menus-gone-body = The file manager's menu no longer comes with the luch package: install { $packages }, or the menu in Luch's Settings, Desktop integration.

## Luch's screen in the car

car-title = Luch
car-status-unnamed = This computer is connected to the car
car-status = This computer is connected: { $car }
car-hint = Tap to show this computer's screen
car-hint-moving = The screen is not shown while driving

## Asking another device, a computer or a phone, for its screen, to be shown here

ask-pair-first = Show something from that device here once first
ask-connecting = Asking { $name }…
ask-waiting = Waiting for the answer on { $name }
ask-starting = { $name } is starting
ask-started = { $name } is shown here
ask-not-started = { $name } did not start
ask-failed = { $name } does not answer
ask-no-receiver = Receiving on this computer did not start
ask-cancelled = { $name } is no longer asked
ask-denied = { $name }: refused
ask-denied-retry = { $name }: refused. Ask again in { $wait }
ask-never = { $name } is set to never show its screen here
ask-not-paired = { $name } does not know this computer: show something from it here once first
ask-busy = { $name } is busy with another request
ask-busy-retry = { $name } takes no more requests now. Ask again in { $wait }
ask-timeout = Nobody answered on { $name }
ask-dismissed = The question was closed on { $name }
ask-unavailable = { $name } cannot show its screen now
ask-seconds = { $n } s
ask-minutes = { $n } min
