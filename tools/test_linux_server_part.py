#!/usr/bin/env python3
"""The Office Server for Linux goes in a release as its own signed part (0.8.4).

Run it: python3 tools/test_linux_server_part.py

A server in Excalibur's cloud runs the Linux build of the Office Server, and
root there puts in only a program the release key signed as linux-x64-server
(deploy/cloud/apply-update.sh). These tests hold how the release tools carry it:
signed like every other part, listed in `servers` beside the Windows one, and
`server` left as the Windows one for every office server that reads only that.
No network and no real key.
"""
import os  # WHAT: paths. WHY: the pretend build's folder
import sys  # WHAT: the module path. WHY: imports the scripts beside this
import unittest  # WHAT: the test runner. WHY: as the repo's other tool tests

HERE = os.path.dirname(os.path.abspath(__file__))  # WHAT: this folder. WHY: the scripts are beside it
sys.path.insert(0, HERE)  # WHAT: importable. WHY: as above

import publish  # noqa: E402  WHAT: the publishing script. WHY: under test
import release_now  # noqa: E402  WHAT: the double-click release. WHY: under test
from test_yubikey_signing import Bench, quietly, load, private, THROWAWAY  # noqa: E402  WHAT: the throwaway key and pretend programs. WHY: the bench the signing tests use


class TheLinuxServerPart(Bench):
    def test_is_signed_as_its_own_part_and_listed_beside_the_windows_server(self):
        server = self.file("linux-server.bin", b"\x7fELF pretend office server 9.4.0")  # WHAT: a pretend Linux server. WHY: signed below
        out = os.path.join(self.dir, "release.json")  # WHAT: the manifest. WHY: read back
        quietly(publish.cmd_sign, self.sign_args(linux_server=server, out=out))  # WHAT: signed with the throwaway key. WHY: as a release is
        manifest = load(out)  # WHAT: what was signed. WHY: checked
        self.assertEqual(manifest["server"]["platform"], "windows-x64-server", "server stays the Windows one")  # WHAT: unchanged. WHY: an office server reading only `server` keeps finding its own
        self.assertEqual([p["platform"] for p in manifest["servers"]], ["windows-x64-server", "linux-x64-server"])  # WHAT: both in the list. WHY: hub reads `servers` when it is there
        linux = manifest["servers"][1]  # WHAT: the Linux part. WHY: checked
        self.assertEqual(linux["download"], "ExcaliburView-Server-linux")  # WHAT: its name on the release. WHY: a cloud server is sent it by that name
        for part in publish.parts(manifest):
            publish.verify(part, private(THROWAWAY).public_key())  # WHAT: every part's signature. WHY: the Linux one too, over its own platform line
        self.assertIn(b"platform=linux-x64-server\n", publish.payload(linux))  # WHAT: the platform is signed. WHY: a Windows signature never passes for the Linux program

    def test_without_it_the_manifest_is_as_before(self):
        out = os.path.join(self.dir, "release.json")  # WHAT: the manifest. WHY: read back
        quietly(publish.cmd_sign, self.sign_args(out=out))  # WHAT: no Linux server given. WHY: every release before 0.8.4
        self.assertNotIn("servers", load(out), "no servers list when there is only the Windows server")  # WHAT: unchanged. WHY: nothing new for an office

    def test_the_double_click_release_finds_it_beside_the_linux_build(self):
        folder = os.path.join(self.dir, "linux-from-github")  # WHAT: the Linux build's artifact, unpacked. WHY: where release_now looks
        os.makedirs(folder)
        desktop = os.path.join(folder, "ExcaliburView-linux")  # WHAT: the desktop program. WHY: found first
        open(desktop, "wb").close()
        self.assertIsNone(release_now.linux_server_beside(desktop), "an older build has none")  # WHAT: none. WHY: the release goes out without it
        server = os.path.join(folder, "ExcaliburView-Server-linux")  # WHAT: the server beside it. WHY: the same build made both
        open(server, "wb").close()
        self.assertEqual(release_now.linux_server_beside(desktop), server)
        self.assertIsNone(release_now.linux_server_beside(None))  # WHAT: no Linux build at all. WHY: nothing to look beside


if __name__ == "__main__":
    unittest.main()  # WHAT: run when called directly. WHY: as the other tool tests
