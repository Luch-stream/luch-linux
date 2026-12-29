# Слова самого luchd українською. Ключі та { $аргументи } ті самі, що в en.ftl.

## The tray's menu

tray-showing-on = Показ на { $names }
tray-stop = Зупинити показ
tray-stop-on = Зупинити показ на { $name }
tray-stop-all = Зупинити все
tray-open = Відкрити Luch
tray-show-here = Показати екран на
tray-no-tvs = Телевізорів поки не знайдено
tray-ask = Запросити екран…
tray-settings = Налаштування
tray-autostart = Запускати при вході в систему
tray-quit = Вимкнути Luch
tray-allow-fast = Знову дозволити швидкий режим (запитає пароль)

## Updates: what a person does to update, by the way Luch was installed

update-how-atomic = Luch входить до системи: він оновиться з наступним оновленням системи.
update-how-alt = Оновіть його разом із системою: у «Центрі програм» (Оновлення) або в терміналі: sudo apt-get update && sudo apt-get dist-upgrade
update-how-package = Оновіть його так само, як систему: у «Центрі програм» або менеджером пакетів.
update-how-flatpak = Оновіть його в Discover чи «Центрі програм» або в терміналі: flatpak update
update-how-source = Зібраний із вихідного коду: у його теці виконайте git pull && ./install.sh

## A new version, and the start after an update

update-out-title = Вийшов Luch { $version }
update-out-body = Оновлення займе хвилину; показ на ТБ воно не перерве.
update-out-button = Оновити
updated-title = Luch оновлено до { $version }
updated-relogin = Меню у верхній панелі оновиться під час наступного входу в систему.

## The fast mode's password after an update

fast-notice-title = Luch оновився: швидкому режиму знову потрібен пароль
fast-notice-body = Оновлення замінило помічника швидкого режиму, і його право читати екран треба надати знову. Інші режими працюють.
fast-notice-button = Дозволити
fast-failed-no-copy = Помічника швидкого режиму не знайдено. Встановіть Luch знову через install.sh (рядок із сайту): встановлення саме запитає пароль. Інші режими працюють.
fast-failed = Швидкий режим не дозволено: інші режими працюють

## When the TV does not open the show, and when another device stops it

not-shown = ТБ не відкрив плеєр. Відкрийте Luch на ТБ: показ відкриється сам (чекає хвилину). Щоб відкривалося без цього: на ТБ Luch → Налаштування → «Відкривати показ самому».
nobody-opened = Ніхто не відкрив показ на ТБ
stopped-elsewhere-anon = Показ зупинили з іншого пристрою
stopped-elsewhere = { $who } зупинив(-ла) показ

## A show moved to another TV: luch-proto's English words, said again

move-moved = Перенесено на { $to }
move-failed = Не вдалося перенести на { $to }: { $why }.
move-failed-still = Не вдалося перенести на { $to }: { $why }. Залишилося на { $on }.
move-no-start = не почав показувати
move-no-start-30 = не почав показувати за 30 с

## The file managers' menus after an upgrade from the package that carried them

menus-kept-title = Меню Luch «Show on TV» збережено
menus-kept-body = Меню файлового менеджера більше не входить до пакета luch: тепер його встановлено для вас, керувати ним можна в налаштуваннях Luch, «Вбудовування в робочий стіл». Закрийте файловий менеджер один раз, щоб воно з’явилося.
menus-gone-title = Меню Luch «Show on TV» зникло
menus-gone-body = Меню файлового менеджера більше не входить до пакета luch: встановіть { $packages } або меню в налаштуваннях Luch, «Вбудовування в робочий стіл».

## Luch's screen in the car

car-title = Луч
car-status-unnamed = Комп'ютер під'єднано до машини
car-status = Комп'ютер під'єднано: { $car }
car-hint = Торкніться, щоб показати екран комп'ютера
car-hint-moving = Під час руху екран не показується

## Екран іншого пристрою, комп’ютера або телефона, на цьому комп’ютері

ask-pair-first = Спочатку один раз покажіть щось із того пристрою тут
ask-connecting = Запитую { $name }…
ask-waiting = Чекаю відповіді на { $name }
ask-starting = { $name } починає показ
ask-started = { $name } показує екран тут
ask-not-started = { $name }: показ не почався
ask-failed = { $name } не відповідає
ask-no-receiver = Приймання на цьому комп’ютері не запустилося
ask-cancelled = { $name }: запит скасовано
ask-denied = { $name }: відмовлено
ask-denied-retry = { $name }: відмовлено. Знову можна через { $wait }
ask-never = { $name }: у налаштуваннях заборонено показувати екран тут
ask-not-paired = { $name } не знає цей комп’ютер: спочатку один раз покажіть щось із нього тут
ask-busy = { $name } зайнятий іншим запитом
ask-busy-retry = { $name } поки не приймає запити. Знову можна через { $wait }
ask-timeout = На { $name } ніхто не відповів
ask-dismissed = На { $name } закрили запитання
ask-unavailable = { $name } зараз не може показати екран
ask-seconds = { $n } с
ask-minutes = { $n } хв
