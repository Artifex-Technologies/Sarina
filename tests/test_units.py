"""packaging/arch's systemd units beside Heimdall's lock, and their limit on processes.
Run: python3 -I tests/test_units.py"""
import unittest
from pathlib import Path

ARCH = Path(__file__).resolve().parent.parent / "packaging" / "arch"
LOCK = "!/etc/heimdall/contained"


def read(name):
    """(section, key) -> the values, in the order of the file."""
    out, section = {}, ""
    for line in (ARCH / name).read_text(encoding="utf-8").replace("\\\n", " ").splitlines():
        line = line.strip()
        if line.startswith("["):
            section = line.strip("[]")
        elif line and line[0] not in "#;":
            key, value = line.split("=", 1)
            out.setdefault((section, key.strip()), []).append(value.strip())
    return out


class Units(unittest.TestCase):
    def test_no_service_starts_beside_the_lock(self):
        for name in ("sarina-service.service", "sarina-app-host.service"):
            with self.subTest(name):
                self.assertEqual(read(name).get(("Unit", "ConditionPathExists")), [LOCK])

    def test_every_service_has_a_limit_on_processes(self):
        services = sorted(p.name for p in ARCH.glob("*.service"))
        self.assertEqual(services, ["sarina-app-host.service", "sarina-service.service"])
        for name in services:
            with self.subTest(name):
                (most,) = read(name)[("Service", "TasksMax")]
                self.assertTrue(256 <= int(most) <= 4096, most)

    def test_the_app_host_chooses_its_workspace(self):
        # a folder named here would stand against the desktop's documents folder
        self.assertEqual(read("sarina-app-host.service")[("Service", "ExecStart")], ["/usr/bin/sarina app-host"])

    def test_the_socket_outlives_the_lock(self):
        # A client that waits beside the lock starts nothing and is asked for again at once: systemd gives the socket up after
        # some tries, unless the client is turned away. And a sign-in beside the lock must open the socket all the same.
        s = read("sarina-app-host.socket")
        self.assertEqual(s[("Socket", "FlushPending")], ["yes"])
        self.assertEqual(s[("Socket", "TriggerLimitIntervalSec")], ["0"])
        self.assertFalse([k for k in s if k[1].startswith(("Condition", "Assert"))])


if __name__ == "__main__":
    unittest.main()
