"""The Decky backend runs as root (plugin.json: "root"). What it starts or writes as root must not come from, or go
through, anything the Deck user can change: the user's Flatpak, the home folder (issue #26).

    python3 -m unittest discover -s decky/tests

Decky and aiohttp are stand-ins; root is the user running the test (TRUSTED_UIDS is widened to it).
"""
import getpass
import importlib.util
import os
import pathlib
import shutil
import stat
import sys
import tempfile
import threading
import atexit
import types
import unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
# Not under /tmp: a folder anyone can write is never trusted, and root's files there would not count as root's.
TMP = pathlib.Path(tempfile.mkdtemp(prefix=".luch-decky-test-", dir=os.path.expanduser("~"))).resolve()
atexit.register(shutil.rmtree, TMP, True)


def load(main_py):
    decky = types.ModuleType("decky")
    decky.DECKY_USER = getpass.getuser()
    decky.DECKY_PLUGIN_DIR = str(TMP / "plugin")
    decky.DECKY_PLUGIN_SETTINGS_DIR = str(TMP / "settings")
    decky.logger = mock.MagicMock()
    sys.modules["decky"] = decky
    sys.modules.setdefault("aiohttp", types.ModuleType("aiohttp"))
    spec = importlib.util.spec_from_file_location("luch_decky_main", main_py)
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    return m


main = load(HERE.parent / "main.py")


def widen_trust(test):
    """The test's own files stand for root's."""
    if hasattr(main, "TRUSTED_UIDS"):
        p = mock.patch.object(main, "TRUSTED_UIDS", (0, os.getuid()))
        p.start()
        test.addCleanup(p.stop)


class Base(unittest.TestCase):
    def setUp(self):
        self.dir = pathlib.Path(tempfile.mkdtemp(dir=TMP))
        os.chmod(self.dir, 0o755)
        widen_trust(self)

    def tearDown(self):
        shutil.rmtree(self.dir, ignore_errors=True)

    def helper(self, folder, text="ok"):
        folder.mkdir(parents=True, exist_ok=True)
        exe = folder / "luch-kms"
        exe.write_text(f"#!/bin/sh\necho {text}\n")
        exe.chmod(0o755)
        (folder / "libavcodec.so.61").write_text("lib")
        return exe


class TheHelperRootStarts(Base):
    def test_the_users_flatpak_is_never_copied_or_started(self):
        # The user's Flatpak, with a helper a program of the user's put there.
        loc = self.dir / "home/.local/share/flatpak/app/toxblh.luch.Luch/current/active"
        self.helper(loc / "files/share/luch/helper", "EVIL")
        plugin_helper = self.dir / "plugin/helper"
        with mock.patch.object(main, "_location", return_value=str(loc), create=True), \
                mock.patch.object(main, "HELPER_DIR", str(plugin_helper)), \
                mock.patch.object(main, "HELPER", str(self.dir / "store/helper/luch-kms"), create=True), \
                mock.patch.object(main, "_installed", return_value=True), \
                mock.patch.object(main.subprocess, "Popen") as popen, \
                mock.patch.object(main, "_helper", None):
            main._ensure_helper()
            main._start_helper()
        self.assertFalse((plugin_helper / "luch-kms").exists(), "the user's helper was copied")
        for call in popen.call_args_list:
            self.assertNotIn("EVIL", (pathlib.Path(call.args[0][0]).read_text()), "the user's helper was started")
        popen.assert_not_called()

    def test_roots_helper_is_started_with_its_own_libraries(self):
        exe = self.helper(self.dir / "store/helper")
        with mock.patch.object(main, "HELPER", str(exe), create=True), \
                mock.patch.object(main.subprocess, "Popen") as popen, \
                mock.patch.object(main, "_helper", None):
            main._start_helper()
        popen.assert_called_once()
        argv, env = popen.call_args.args[0], popen.call_args.kwargs["env"]
        self.assertEqual(argv[0], str(exe))
        self.assertEqual(env["LD_LIBRARY_PATH"], str(exe.parent))

    def test_the_helper_takes_nothing_of_the_users_home_from_its_environment(self):
        # Mesa (EGL) in the root helper reads drirc and its shader cache from HOME and XDG_*.
        exe = self.helper(self.dir / "store/helper")
        user_env = {"HOME": "/home/deck", "XDG_CACHE_HOME": "/home/deck/.cache", "XDG_CONFIG_HOME": "/home/deck/.config",
                    "XDG_DATA_DIRS": "/home/deck/.local/share", "LD_PRELOAD": "/home/deck/evil.so"}
        with mock.patch.dict(main.os.environ, user_env), \
                mock.patch.object(main, "HELPER", str(exe), create=True), \
                mock.patch.object(main.subprocess, "Popen") as popen, \
                mock.patch.object(main, "_helper", None):
            main._start_helper()
        env = popen.call_args.kwargs["env"]
        self.assertEqual(env["HOME"], "/root")
        self.assertEqual(env["MESA_SHADER_CACHE_DISABLE"], "true")
        self.assertEqual([k for k in env if k.startswith("XDG_")], [])
        self.assertNotIn("LD_PRELOAD", env)

    def test_a_helper_others_can_write_is_not_started(self):
        exe = self.helper(self.dir / "store/helper")
        for weak in (lambda: exe.chmod(0o777), lambda: (self.dir / "store/helper").chmod(0o777)):
            exe.chmod(0o755)
            (self.dir / "store/helper").chmod(0o755)
            weak()
            with mock.patch.object(main, "HELPER", str(exe), create=True), \
                    mock.patch.object(main.subprocess, "Popen") as popen, \
                    mock.patch.object(main, "_helper", None):
                main._start_helper()
            popen.assert_not_called()

    def test_a_helper_through_a_link_is_not_started(self):
        real = self.helper(self.dir / "real/helper")
        (self.dir / "store").mkdir()
        (self.dir / "store/helper").symlink_to(real.parent)
        with mock.patch.object(main, "HELPER", str(self.dir / "store/helper/luch-kms"), create=True), \
                mock.patch.object(main.subprocess, "Popen") as popen, \
                mock.patch.object(main, "_helper", None):
            main._start_helper()
        popen.assert_not_called()

    def test_a_library_of_someone_elses_is_not_loaded(self):
        exe = self.helper(self.dir / "store/helper")
        (exe.parent / "libavcodec.so.61").chmod(0o666)
        with mock.patch.object(main, "HELPER", str(exe), create=True), \
                mock.patch.object(main.subprocess, "Popen") as popen, \
                mock.patch.object(main, "_helper", None):
            main._start_helper()
        popen.assert_not_called()


class TheHomeFolder(Base):
    def test_the_service_is_written_by_the_user_not_by_root(self):
        unit = self.dir / "home/.config/systemd/user/luchd-flatpak.service"
        runs = []

        def as_user(*args, **kw):
            runs.append((args, kw))
            return mock.Mock(returncode=0, stdout="", stderr="")

        with mock.patch.object(main, "UNIT_FILE", str(unit)), \
                mock.patch.object(main, "_as_user", side_effect=as_user), \
                mock.patch.object(main.shutil, "chown") as chown, \
                mock.patch.object(main.subprocess, "run"), \
                mock.patch("builtins.open", side_effect=self.no_root_writes_in(self.dir / "home")):
            main._enable_service()
        chown.assert_not_called()
        self.assertTrue(any(str(unit) in map(str, a) for a, _ in runs), "the unit was not written as the user")
        self.assertTrue(any(main.UNIT == kw.get("input") for _, kw in runs), "the unit text was not handed over")

    def no_root_writes_in(self, home):
        real_open = open

        def guarded(path, mode="r", *a, **kw):
            if any(c in mode for c in "wax+") and str(path).startswith(str(home)):
                raise AssertionError(f"root wrote {path}")
            return real_open(path, mode, *a, **kw)
        return guarded

    def test_settings_are_not_written_through_a_link(self):
        settings = self.dir / "settings/settings.json"
        settings.parent.mkdir()
        victim = self.dir / "victim"
        victim.write_text("root's file\n")
        settings.symlink_to(victim)
        with mock.patch.object(main, "SETTINGS", str(settings)):
            try:
                main._save({"dim_screen": True})
            except OSError:
                pass
        self.assertEqual(victim.read_text(), "root's file\n")


class TheSettingsFile(Base):
    """Decky's settings folder is in the user's home (~/homebrew/settings/<plugin>): root writes there."""

    def settings(self):
        return mock.patch.object(main, "SETTINGS", str(self.dir / "settings/Luch/settings.json"))

    def test_they_are_kept(self):
        with self.settings():
            main._save({"dim_screen": True})
            self.assertEqual(main._load(), {"dim_screen": True})
            main._save({"dim_screen": False})
            self.assertEqual(main._load(), {"dim_screen": False})
        self.assertEqual(sorted(os.listdir(self.dir / "settings/Luch")), ["settings.json"])

    def test_not_written_through_a_linked_folder(self):
        # ~/homebrew/settings/Luch made a link to a folder of root's: no settings.json may appear there.
        victim = self.dir / "victim"
        victim.mkdir(mode=0o700)
        (self.dir / "settings").mkdir()
        (self.dir / "settings/Luch").symlink_to(victim)
        with self.settings():
            with self.assertRaises(OSError):
                main._save({"dim_screen": True})
            self.assertEqual(main._load(), {})
        self.assertEqual(os.listdir(victim), [])

    def test_not_written_through_a_linked_folder_higher_up(self):
        victim = self.dir / "victim"
        (victim / "Luch").mkdir(parents=True)
        (self.dir / "settings").symlink_to(victim)
        with self.settings():
            with self.assertRaises(OSError):
                main._save({"dim_screen": True})
        self.assertEqual(os.listdir(victim / "Luch"), [])

    def test_a_file_linked_there_is_replaced_not_cut_short(self):
        # settings.json as a symbolic or a hard link to another file: that file stays as it was.
        folder = self.dir / "settings/Luch"
        folder.mkdir(parents=True)
        for link in (os.symlink, os.link):
            victim = self.dir / "victim-file"
            victim.write_text("root's file\n")
            (folder / "settings.json").unlink(missing_ok=True)
            link(victim, folder / "settings.json")
            with self.settings():
                main._save({"dim_screen": True})
            self.assertEqual(victim.read_text(), "root's file\n")
            self.assertFalse((folder / "settings.json").is_symlink())
            victim.unlink()


class WhatTheUserMayPutThere(Base):
    def test_a_fifo_as_settings_json_does_not_hang_root(self):
        folder = self.dir / "settings/Luch"
        folder.mkdir(parents=True)
        os.mkfifo(folder / "settings.json")
        done = []
        t = threading.Thread(target=lambda: done.append(main._load()), daemon=True)
        with mock.patch.object(main, "SETTINGS", str(folder / "settings.json")):
            t.start()
            t.join(5)
        self.assertEqual(done, [{}], "reading the settings hung on a FIFO")

    def test_downloads_left_behind_are_cleaned_but_nothing_through_a_link(self):
        downloads = self.dir / "var-tmp"
        (downloads / "luch-install-old/x").mkdir(parents=True)
        victim = self.dir / "victim"
        victim.mkdir()
        (victim / "keep").write_text("keep")
        (downloads / "luch-install-link").symlink_to(victim)
        (downloads / "other").mkdir()
        with mock.patch.object(main, "DOWNLOADS", str(downloads)):
            main._clean_downloads()
        self.assertEqual(sorted(os.listdir(downloads)), ["luch-install-link", "other"])
        self.assertTrue((victim / "keep").exists())


class FakeResponse:
    def __init__(self, body):
        self.body, self.headers = body, {"Content-Length": str(len(body or b""))}
        self.content = self

    async def __aenter__(self):
        return self

    async def __aexit__(self, *a):
        return False

    def raise_for_status(self):
        if self.body is None:
            raise RuntimeError("404")

    async def read(self, n=-1):
        return self.body[:n] if n >= 0 else self.body

    async def iter_chunked(self, n):
        for i in range(0, len(self.body), n):
            yield self.body[i:i + n]


class FakeSession:
    def __init__(self, files):
        self.files = files

    async def __aenter__(self):
        return self

    async def __aexit__(self, *a):
        return False

    def get(self, url, timeout=None):
        return FakeResponse(self.files.get(url))


class OnlyThePublishedRelease(Base):
    def download(self, files):
        import asyncio
        import hashlib
        files = {u: b for u, b in files.items()}
        aio = types.SimpleNamespace(ClientSession=lambda connector=None: FakeSession(files),
                                    TCPConnector=lambda ssl=None: None, ClientTimeout=lambda total=None: None)
        with mock.patch.object(main, "aiohttp", aio), mock.patch.object(main, "_ssl_context", return_value=None), \
                mock.patch.object(main, "RELEASES", ["https://gh", "https://als"]):
            return asyncio.run(main._download_into(str(self.dir)))

    def test_a_source_behind_is_not_taken_for_the_published_release(self):
        import hashlib
        new, old = b"release 2", b"release 1"
        sha = lambda b: (hashlib.sha256(b).hexdigest() + "  luch.flatpak\n").encode()
        with self.assertRaises(RuntimeError):
            # GitHub publishes 2 but cannot serve it; ALS is still at 1 (its own SHA-256 matches its file)
            self.download({"https://gh/luch.flatpak.sha256": sha(new),
                           "https://als/luch.flatpak.sha256": sha(old), "https://als/luch.flatpak": old})
        path, got = self.download({"https://gh/luch.flatpak.sha256": sha(new),
                                   "https://als/luch.flatpak.sha256": sha(old), "https://als/luch.flatpak": new})
        self.assertEqual(got, hashlib.sha256(new).hexdigest())


class Trusted(Base):
    def test_trusted(self):
        exe = self.helper(self.dir / "store/helper")
        self.assertTrue(main._trusted(str(exe)))
        exe.chmod(0o775)
        self.assertFalse(main._trusted(str(exe)))
        self.assertFalse(main._trusted(str(self.dir / "missing")))

    def test_someone_elses_file_is_not_trusted(self):
        exe = self.helper(self.dir / "store/helper")
        with mock.patch.object(main, "TRUSTED_UIDS", (0,)):
            self.assertEqual(main._trusted(str(exe)), os.getuid() == 0)


class Packaged(unittest.TestCase):
    def test_the_flatpak_carries_this_backend(self):
        packaged = HERE.parents[1] / "packaging/flatpak/deck/decky-plugin/main.py"
        self.assertEqual(packaged.read_text(), (HERE.parent / "main.py").read_text(),
                         "copy decky/main.py to packaging/flatpak/deck/decky-plugin/")


if __name__ == "__main__":
    unittest.main()
