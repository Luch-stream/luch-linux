# SPDX-License-Identifier: GPL-3.0-or-later
"""The outputs build.py committed: every id has each platform's copy, and the tray's idle mark is the Mac's.

    python3 -m unittest discover -s assets/transports -p 'test_*.py'
"""
import json
import pathlib
import re
import struct
import unittest

HERE = pathlib.Path(__file__).resolve().parent
ICONS = json.loads((HERE / "icons.json").read_text())
IDS = (
    [f"tray-{t}" for t in ICONS["tray"]]
    + [f"kind-{k}" for k in ICONS["kinds"]]
    + [f"state-{s}" for s in ICONS["states"]]
)


def paths(svg):
    return re.findall(r'<path d="([^"]+)"', svg.read_text())


class Outputs(unittest.TestCase):
    def test_every_id_has_every_platform_copy(self):
        for i in IDS:
            self.assertTrue((HERE / "symbolic" / f"{i}-symbolic.svg").exists(), i)
            self.assertTrue((HERE / "android" / f"ic_{i.replace('-', '_')}.xml").exists(), i)
            for ink in ["template", "white"]:
                for size in [16, 20, 24, 32, 48]:
                    self.assertTrue((HERE / "png" / f"{i}-{ink}-{size}.png").exists(), (i, ink, size))

    def test_the_tray_at_rest_is_the_mac_menu_bar_mark(self):
        # The Mac draws way-luch in its menu bar (luch-mac AppDelegate): the idle tray is that drawing, unchanged.
        self.assertEqual(paths(HERE / "symbolic" / "tray-idle-symbolic.svg"), paths(HERE / "symbolic" / "way-luch-symbolic.svg"))

    def test_each_tray_state_is_the_mark_with_a_sign(self):
        idle = paths(HERE / "symbolic" / "tray-idle-symbolic.svg")
        for t, v in ICONS["tray"].items():
            if v["badge"] is None:
                continue
            state = set(paths(HERE / "symbolic" / f"tray-{t}-symbolic.svg"))
            # Only what is near the corner is cut: most of the mark's shapes are there unchanged.
            self.assertGreater(sum(d in state for d in idle), 0.6 * len(idle), t)
            self.assertNotEqual(paths(HERE / "symbolic" / f"tray-{t}-symbolic.svg"), paths(HERE / "symbolic" / "tray-idle-symbolic.svg"))

    def test_states_are_told_apart(self):
        drawn = [tuple(paths(HERE / "symbolic" / f"{i}-symbolic.svg")) for i in IDS if i != "kind-speaker"]
        self.assertEqual(len(drawn), len(set(drawn)))

    def test_the_speaker_kind_is_the_speaker_badge(self):
        self.assertEqual(paths(HERE / "symbolic" / "kind-speaker-symbolic.svg"), paths(HERE / "symbolic" / "badge-speaker-symbolic.svg"))

    def test_windows_tray_icons_hold_every_size_light_and_dark(self):
        for t in ICONS["tray"]:
            for theme in ["light", "dark"]:
                blob = (HERE / "ico" / f"tray-{t}-{theme}.ico").read_bytes()
                reserved, kind, count = struct.unpack("<HHH", blob[:6])
                self.assertEqual((reserved, kind, count), (0, 1, 5), (t, theme))
                sizes = [blob[6 + 16 * k] for k in range(count)]
                self.assertEqual(sizes, [16, 20, 24, 32, 48])

    def test_android_tray_icons_are_untinted_white(self):
        for t in ICONS["tray"]:
            xml = (HERE / "android" / f"ic_tray_{t}.xml").read_text()
            self.assertNotIn("android:tint", xml)
            self.assertEqual(set(re.findall(r'fillColor="([^"]+)"', xml)), {"@android:color/white"})

    def test_sums_list_every_output(self):
        listed = {l.split("  ", 1)[1] for l in (HERE / "SHA256SUMS").read_text().splitlines()}
        for d in ["symbolic", "android", "png", "ico", "color"]:
            for f in (HERE / d).iterdir():
                self.assertIn(f"{d}/{f.name}", listed)


if __name__ == "__main__":
    unittest.main()
