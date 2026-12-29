# Слова самого luchd по-русски. Ключи и { $аргументы } те же, что в en.ftl.

## The tray's menu

tray-showing-on = Идёт показ на { $names }
tray-stop = Остановить показ
tray-stop-on = Остановить показ на { $name }
tray-stop-all = Остановить всё
tray-open = Открыть Луч
tray-show-here = Показать экран на
tray-no-tvs = Телевизоры пока не найдены
tray-ask = Запросить экран…
tray-settings = Настройки
tray-autostart = Запускать при входе в систему
tray-quit = Выйти из Луча
tray-allow-fast = Разрешить быстрый режим снова (спросит пароль)

## Updates: what a person does to update, by the way Luch was installed

update-how-atomic = Луч входит в систему: он обновится со следующим обновлением системы.
update-how-alt = Обновите его вместе с системой: в «Центре приложений» (Обновления) или в терминале: sudo apt-get update && sudo apt-get dist-upgrade
update-how-package = Обновите его так же, как систему: в «Центре приложений» или менеджером пакетов.
update-how-flatpak = Обновите его в Discover или «Центре приложений», или в терминале: flatpak update
update-how-source = Собран из исходников: в его папке выполните git pull && ./install.sh

## A new version, and the start after an update

update-out-title = Вышел Луч { $version }
update-out-body = Обновление займёт минуту; показ на ТВ оно не прервёт.
update-out-button = Обновить
updated-title = Луч обновлён до { $version }
updated-relogin = Меню в верхней панели обновится при следующем входе в систему.

## The fast mode's password after an update

fast-notice-title = Луч обновился: быстрому режиму снова нужен пароль
fast-notice-body = Обновление заменило помощника быстрого режима, и его право читать экран нужно дать снова. Остальные режимы работают.
fast-notice-button = Разрешить
fast-failed-no-copy = Помощник быстрого режима не найден. Установите Луч заново через install.sh (строка с сайта): установка сама спросит пароль. Остальные режимы работают.
fast-failed = Быстрый режим не разрешён: остальные режимы работают

## When the TV does not open the show, and when another device stops it

not-shown = ТВ не открыл плеер. Откройте Луч на ТВ: показ откроется сам (ждёт минуту). Чтобы открывалось без этого: на ТВ Луч → Настройки → «Открывать показ самому».
nobody-opened = Никто не открыл показ на ТВ
stopped-elsewhere-anon = Показ остановили с другого устройства
stopped-elsewhere = { $who } остановил(а) показ

## A show moved to another TV: luch-proto's English words, said again

move-moved = Перенесено на { $to }
move-failed = Не получилось перенести на { $to }: { $why }.
move-failed-still = Не получилось перенести на { $to }: { $why }. Осталось на { $on }.
move-no-start = не начало показывать
move-no-start-30 = не начало показывать за 30 с

## The file managers' menus after an upgrade from the package that carried them

menus-kept-title = Меню «Показать на ТВ» Луча сохранено
menus-kept-body = Меню файлового менеджера больше не входит в пакет luch: теперь оно установлено для вас, управлять им можно в настройках Луча, «Встраивание в рабочий стол». Закройте файловый менеджер один раз, чтобы оно появилось.
menus-gone-title = Меню «Показать на ТВ» Луча пропало
menus-gone-body = Меню файлового менеджера больше не входит в пакет luch: установите { $packages } или меню в настройках Луча, «Встраивание в рабочий стол».

## Luch's screen in the car

car-title = Луч
car-status-unnamed = Компьютер подключён к машине
car-status = Компьютер подключён: { $car }
car-hint = Коснитесь, чтобы показать экран компьютера
car-hint-moving = Во время движения экран не показывается

## Экран другого устройства, компьютера или телефона, на этом компьютере

ask-pair-first = Сначала один раз покажите что-нибудь с того устройства здесь
ask-connecting = Запрашиваю { $name }…
ask-waiting = Жду ответа на { $name }
ask-starting = { $name } начинает показ
ask-started = { $name } показывает экран здесь
ask-not-started = { $name }: показ не начался
ask-failed = { $name } не отвечает
ask-no-receiver = Приём на этом компьютере не запустился
ask-cancelled = { $name }: запрос отменён
ask-denied = { $name }: отказано
ask-denied-retry = { $name }: отказано. Снова можно через { $wait }
ask-never = { $name }: в настройках запрещено показывать экран здесь
ask-not-paired = { $name } не знает этот компьютер: сначала один раз покажите что-нибудь с него здесь
ask-busy = { $name } занят другим запросом
ask-busy-retry = { $name } пока не принимает запросы. Снова можно через { $wait }
ask-timeout = На { $name } никто не ответил
ask-dismissed = На { $name } закрыли вопрос
ask-unavailable = { $name } сейчас не может показать экран
ask-seconds = { $n } с
ask-minutes = { $n } мин
