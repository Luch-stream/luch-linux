# Automatic crash reports

luchd, luchctl and luch-recv tell the developers by themselves when they crash or when something fails that ends a
session or a feature, so that it gets fixed without anyone filing an issue. The code is `luch-proto/src/crash.rs`
(the `crash` feature); luch-win does the same (its `src/crash.rs`).

## When

- **A panic** on any thread (level `fatal`). The panic hook writes a small file to the spool,
  `~/.config/luch/crashes/`, before the process goes; it is sent at once from a background thread when the process
  lives on, or by the next Luch program that starts.
- **A failure the program lives through** (level `error`): luchd's mirroring session ending with an error
  (`session`), the video capture or encoder failing (`video`), luchd not starting (`startup`); luch-recv's picture or
  sound decoder failing (`picture`, `sound`), a session that cannot start (`session`) and not being able to listen
  (`startup`). luchctl reports its panics only: its other errors are luchd's answers or typing mistakes.

## What is sent

One Sentry event per failure, POSTed as an envelope to the DSN's envelope endpoint
(`https://<host>/api/<project>/envelope/`, `X-Sentry-Auth: Sentry sentry_version=7, sentry_key=<key>,
sentry_client=<prog>/<version>`):

- `level` (`fatal` or `error`), `platform` `native`, `release` `<prog>@<version>` (`luchd@0.4.0`);
- `exception`: the type (`panic`, or the part that failed: `session`, `video`, …), the message, and for a panic the
  stack: function names, source files and lines (of the program's own code and the libraries it is built from);
  `extra.location`: the file and line of the panic;
- `fingerprint`: the kind, the part, the message with its numbers left out and the first three of the program's own
  functions, so that the same failure is one issue;
- tags `prog`, `os`, `os_version`, `arch`, `kind`, `component`, `thread` (the thread's name); contexts `os` (name,
  version, kernel) and `device` (the CPU architecture).

**Not sent**: logs, files, the screen, what was shown, the user's name, the computer's name, the names of the TVs,
phones and computers it talked to, home directories (`/home/<user>`, `C:\Users\<user>`), IP and MAC addresses,
e-mail addresses. They are replaced (`<user>`, `<host>`, `<name>`, `~`, `<ip>`, `<mac>`, `<email>`) before the
report is written to disk. No event carries an id of the computer or the person (no `user`, no `server_name`).

## How often

The same failure at most once an hour, and at most 30 reports a day from one computer; a failure repeating in a
loop is written once. At most 20 reports wait in the spool, none longer than a week. Sending runs in a background
thread with a 10 s timeout and never stops or crashes the program: without a network the report waits for the next
start, a server that says it is busy (HTTP 429, 5xx) is asked again later, one that refuses (other 4xx) gets
nothing more of that report.

## Turning it off

`luchctl reports auto off` (`on` turns it back on, `luchctl reports auto` says which): it writes `off` to
`~/.config/luch/auto-reports`, which every Luch program of this user reads before writing or sending a report, and
drops the reports waiting. On Windows: **Send Crash Reports Automatically** in the tray menu.

## Where reports go

Only a build given a DSN sends anything, the same one as **Send to the developers**: `LUCH_REPORT_DSN=<DSN> cargo
build`, or `LUCH_REPORT_DSN` in the program's environment at run time (empty: nothing is sent and nothing is
written). Release builds of this repository take it from the `REPORT_DSN` secret of the CI; forks and distribution
builds without it send nothing.
