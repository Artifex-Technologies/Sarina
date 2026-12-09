"""The daily check-up goes on when a program it asks prints a byte that is not UTF-8 (`df` prints a mount point's bytes as
they are, `journalctl -k -o cat` a kernel message's): the port alone, since the Python original ended there, before it wrote
down when it last ran, and so failed again every day. With the fakes (fakes.py; PATH holds nothing else) and a stand-in for
Heimdall's API in a network namespace of the test's own (heimdall_ns.py), so the real Heimdall is never asked."""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

import fakes
import parity
from parity import rust_program
from test_checkup_programs import namespaces_work


@unittest.skipUnless(namespaces_work(), "needs unshare -rn and ip (a network namespace of the test's own)")
class Bytes(unittest.TestCase):
    maxDiff = None

    def test_a_byte_that_is_not_utf8_does_not_end_the_checkup(self):
        root = os.path.realpath(tempfile.mkdtemp(prefix="checkup-"))
        self.addCleanup(shutil.rmtree, root, ignore_errors=True)
        kernel = b"".join(b"EXT4-fs error: file caf\xe9 %d\n" % i for i in range(5))
        scenario = {"nvidia-smi": [{"out": "3\n"}],
                    "df": [{"bytes": list(b"Use% Mounted on\n 45% /\n 93% /mnt/caf\xe9\n")}],
                    "journalctl": [{"bytes": list(kernel)}],
                    "coredumpctl": [{"bytes": list(b"\xff\xfe\n")}],
                    "labyrinth-ask-sarina": [{"out": "The disk is nearly full.\n"}]}
        env = {"PATH": "<D>/bin", "HOME": "<D>/home", "XDG_CONFIG_HOME": "<D>/home/.config", "XDG_STATE_HOME": "<D>/state",
               "XDG_DATA_HOME": "<D>/data", "LABYRINTH_HEIMDALL_REQUESTS": "<D>/requests", "SARINA_VAULT": "<D>/vault", "TZ": "UTC"}
        env.update(fakes.install(os.path.join(root, "bin"), scenario))
        for d in ("home", "requests", "vault"):
            os.makedirs(os.path.join(root, d))
        env = {k: v.replace("<D>", root) for k, v in env.items()}
        cmd = [shutil.which("unshare"), "-rn", sys.executable, "-I", os.path.join(parity.LIB, "heimdall_ns.py"),
               os.path.join(root, "audit.json"), os.path.join(root, "quarantine.json"), os.path.join(root, "heimdall.log"), "--",
               rust_program("labyrinth-sarina-checkup")]
        r = subprocess.run(cmd, env=env, capture_output=True, timeout=60, cwd=root)
        self.assertEqual(r.returncode, 0, r.stderr.decode("utf-8", "replace"))
        self.assertNotIn(b"Traceback", r.stderr)
        # the byte is shown as U+FFFD; the findings around it are all there
        self.assertEqual(r.stdout.decode("utf-8"), "/mnt/caf\ufffd is 93% full; 5 kernel errors\n")
        with open(os.path.join(root, "state", "sarina", "checkup.json"), encoding="utf-8") as f:
            state = json.load(f)
        self.assertRegex(state["last"], r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d$")
        asked = [c for c in fakes.calls(parity.snapshot(root)) if c["prog"] == "labyrinth-ask-sarina"]
        self.assertEqual(len(asked), 1)
        self.assertIn("/mnt/caf\ufffd is 93% full; 5 kernel errors", asked[0]["args"][-1])


if __name__ == "__main__":
    unittest.main()
