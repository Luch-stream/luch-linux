# Luch browser extension: privacy policy

*Русский текст ниже.*

Last changed: 29 November 2026. It covers the Luch extension for Chrome, Edge, Brave and other Chromium browsers and
for Firefox. The code is open: <https://github.com/Luch-stream/luch-linux/tree/main/browser-extension>.

## In short

The extension sends nothing to its developers or to anyone else. It has no account, no analytics, no ads, no
tracking and no crash reports of its own, and it loads no code from the internet. What it reads from a web page goes
only to the Luch app on the same computer, and from there to the TV or other Luch receiver you chose, on your own
network, when you start a cast.

## What the extension reads, and why

- **Which video and sound files a page loads** (their addresses and types), so that it can find the real video
  behind a page's player. It keeps the last few per tab in memory and forgets them when the tab closes or goes to
  another page.
- **The page you cast from**: its address (sent as the video's `Referer`, which many sites check), its title, the
  video's position, its subtitle tracks and poster image link. Only when you press *To TV* or *Send this page's
  video*.
- **The site's cookies for the video's address**, only for a cast, and only in two cases: when the video is
  fetched through this computer (the Luch app fetches it with them and they stay on the computer), or when you have
  ticked *my TV* for that receiver (then the TV fetches the video itself and gets them). The TV gets none otherwise.
- **The video's bytes**, when it is cast *through the browser*: the browser fetches the video the way it fetched
  the page and passes it to the Luch app on this computer, which passes it to the TV.

## Where it goes

- **To the Luch app on this computer**, through the browser's native messaging (a pipe between two programs on the
  same computer; nothing goes over a network).
- **From the Luch app to the receiver you chose** (a TV, projector, tablet or computer with Luch) on your local
  network: the video's address with the page's address, and cookies only as said above. The receiver then fetches the
  video from the site, as any player would.
- **Nowhere else.** The extension never contacts the developers' or any third party's servers. The only internet
  requests it makes are the ones a cast needs: to the site of the video you cast (for example a one-byte request to
  see which qualities of the video exist, or the video itself when it is passed on through the browser).

## What it keeps

In the browser's own extension storage, on this computer only: the receiver you chose last, the receivers you
marked as *my TV*, and how links travel (for every site and per site). Removing the extension removes them.

## The Luch apps

The desktop apps (Luch for Windows, Mac and Linux) are separate programs with their own documentation. They can send
automatic crash reports to the developers, which hold the program's version, the failure and the operating system,
and never the pages, videos, links, cookies, names or addresses you used; see
<https://github.com/Luch-stream/luch-linux/blob/main/docs/crash-reports.md>, and turn them off with
`luchctl reports auto off` or, on Windows, in the tray menu. The extension itself sends no reports.

## Sharing and selling

None of this is sold, shared with third parties, used for advertising, or used for anything but playing the video
you asked for on the receiver you chose.

## Contact

Questions and requests: <https://github.com/Luch-stream/luch-linux/issues>.

---

# Расширение Luch для браузера: конфиденциальность

Изменено 29 ноября 2026. Касается расширения Luch для Chrome, Edge, Brave и других браузеров на Chromium и для
Firefox. Код открыт: <https://github.com/Luch-stream/luch-linux/tree/main/browser-extension>.

## Коротко

Расширение ничего не отправляет ни разработчикам, ни кому-либо ещё. В нём нет учётной записи, аналитики, рекламы,
слежки и собственных отчётов о сбоях, и оно не загружает код из интернета. То, что оно прочитало на странице, уходит
только в программу Luch на этом же компьютере, а оттуда на выбранный вами ТВ или другой приёмник Luch в вашей сети,
когда вы сами запускаете показ.

## Что расширение читает и зачем

- **Какие видео- и аудиофайлы загружает страница** (их адреса и типы), чтобы найти настоящее видео за плеером
  страницы. Несколько последних на вкладку хранятся в памяти и забываются, когда вкладку закрыли или ушли на другую
  страницу.
- **Страницу, с которой вы показываете**: её адрес (уходит как `Referer` видео, его проверяют многие сайты),
  заголовок, позицию видео, его субтитры и ссылку на обложку. Только когда вы нажали *На ТВ* или *Показать видео этой
  страницы*.
- **Cookies сайта для адреса видео** — только при показе и только в двух случаях: когда видео идёт через этот
  компьютер (программа Luch скачивает его с ними, и они остаются на компьютере) или когда вы отметили у приёмника
  *мой ТВ* (тогда видео скачивает сам ТВ и получает их). Иначе ТВ их не получает.
- **Само видео**, когда оно идёт *через браузер*: браузер скачивает его так же, как страницу, и передаёт программе
  Luch на этом компьютере, а она — на ТВ.

## Куда это уходит

- **В программу Luch на этом компьютере** через native messaging браузера (канал между двумя программами на одном
  компьютере, без сети).
- **Из программы Luch на выбранный приёмник** (ТВ, проектор, планшет или компьютер с Luch) в вашей локальной сети:
  адрес видео вместе с адресом страницы, cookies — только как сказано выше. Дальше приёмник сам скачивает видео с
  сайта, как любой плеер.
- **Больше никуда.** Расширение не обращается к серверам разработчиков или третьих сторон. В интернет оно ходит
  только за тем, что нужно для показа: на сайт показываемого видео (например, запрос в один байт, чтобы узнать, в
  каких качествах есть видео, или само видео, когда оно идёт через браузер).

## Что хранится

В хранилище расширения в самом браузере, только на этом компьютере: последний выбранный приёмник, приёмники с
отметкой *мой ТВ* и как идут ссылки (для всех сайтов и по сайтам). Удаление расширения удаляет и это.

## Программы Luch

Программы для компьютера (Luch для Windows, Mac и Linux) — отдельные программы со своей документацией. Они могут
сами отправлять разработчикам отчёты о сбоях: версию программы, что сломалось и какая ОС, и никогда — страницы,
видео, ссылки, cookies, имена и адреса; подробно:
<https://github.com/Luch-stream/luch-linux/blob/main/docs/crash-reports.md>, выключаются командой
`luchctl reports auto off` или, в Windows, в меню значка у часов. Само расширение отчётов не отправляет.

## Передача и продажа

Ничего из этого не продаётся, не передаётся третьим сторонам, не используется для рекламы и ни для чего, кроме
показа выбранного вами видео на выбранном вами приёмнике.

## Связь

Вопросы и просьбы: <https://github.com/Luch-stream/luch-linux/issues>.
