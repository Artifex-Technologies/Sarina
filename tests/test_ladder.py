"""evals/ladder.py on a made-up settings file: what `lower` and `apply` write, and what they refuse.
Run: python3 -I tests/test_ladder.py"""
import contextlib
import glob
import io
import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "evals"))
import ladder  # noqa: E402


class Ladder(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.env = os.path.join(tmp.name, "labyrinth", "sarina.env")
        os.makedirs(os.path.dirname(self.env))
        for name, value in (("ENV_FILE", self.env), ("COPY", self.env + ".before-ladder-"), ("REPORTS", os.path.join(tmp.name, "reports"))):
            p = mock.patch.object(ladder, name, value)
            p.start()
            self.addCleanup(p.stop)

    def write(self, text):
        Path(self.env).write_text(text, encoding="utf-8")

    def read(self):
        return Path(self.env).read_text(encoding="utf-8")

    def copies(self):
        return sorted(glob.glob(self.env + ".before-ladder-*"))

    def run_it(self, *args):
        """Exit code and what it printed."""
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            code = ladder.main(["ladder.py", *args])
        return code, out.getvalue()

    def test_lower_takes_a_tier_away_and_keeps_the_rest_of_the_file(self):
        self.write("# keys\nSOME_KEY=made-up\n SARINA_ACCESS_TIER = 3\nOTHER=1\n")
        os.chmod(self.env, 0o644)
        code, said = self.run_it("lower", "1")
        self.assertEqual(code, 0, said)
        self.assertEqual(self.read(), "# keys\nSOME_KEY=made-up\nOTHER=1\nSARINA_ACCESS_TIER=1\n")
        [copy] = self.copies()
        self.assertIn(copy, said)
        self.assertEqual(Path(copy).read_text(encoding="utf-8"), "# keys\nSOME_KEY=made-up\n SARINA_ACCESS_TIER = 3\nOTHER=1\n")
        # both hold the keys: nobody else reads them
        for f in (self.env, copy):
            self.assertEqual(stat.S_IMODE(os.stat(f).st_mode), 0o600, f)
        self.assertEqual(sorted(os.listdir(os.path.dirname(self.env))), sorted(map(os.path.basename, [self.env, copy])))

    def test_lower_without_a_number_takes_everything_away(self):
        self.write("SARINA_ACCESS_TIER=2\n")
        self.assertEqual(self.run_it("lower")[0], 0)
        self.assertEqual(self.read(), "SARINA_ACCESS_TIER=0\n")

    def test_lower_never_raises(self):
        for text, n in (("SARINA_ACCESS_TIER=1\n", "3"), ("SARINA_ACCESS_TIER=1\n", "1"), ("KEY=x\n", "3"), ("KEY=x\n", "0"), ("KEY=x\n", "9")):
            self.write(text)
            code, said = self.run_it("lower", n)
            self.assertEqual((code, self.read(), self.copies()), (1, text, []), (text, n))
            self.assertIn("Nothing to lower", said)

    def test_lower_goes_by_the_most_the_file_may_mean(self):
        # those who read it take the last line, with or without quotes; a value nobody can read is not taken for harmless
        for text, tier in (("SARINA_ACCESS_TIER=0\nSARINA_ACCESS_TIER=3\n", 3), ('SARINA_ACCESS_TIER="2"\n', 2), ("export SARINA_ACCESS_TIER='1'\n", 1),
                           ("SARINA_ACCESS_TIER=3\nSARINA_ACCESS_TIER=0\n", 0), ("SARINA_ACCESS_TIER=$X\n", 3)):
            self.write(text)
            self.assertEqual(ladder.applied_tier(), tier, text)
            code, said = self.run_it("lower", "0")
            self.assertEqual((code, self.read()), (0, "SARINA_ACCESS_TIER=0\n"), (text, said))
        for text in ("# SARINA_ACCESS_TIER=3\n", "SARINA_ACCESS_TIER=\n", "MY_SARINA_ACCESS_TIER=3\n"):
            self.write(text)
            self.assertEqual((ladder.applied_tier(), self.run_it("lower", "0")[0], self.read()), (0, 1, text))

    def test_a_file_that_cannot_be_read_is_never_written_over(self):
        os.mkdir(self.env)
        with self.assertRaises(OSError):
            self.run_it("lower", "0")
        self.assertEqual(self.copies(), [])

    def test_lower_takes_only_a_number(self):
        self.write("SARINA_ACCESS_TIER=3\n")
        for n in ("two", "-1", "", "1.0", "10"):
            code, said = self.run_it("lower", n)
            self.assertEqual((code, self.read(), self.copies()), (2, "SARINA_ACCESS_TIER=3\n", []), n)
            self.assertIn("a tier's number", said)

    def test_no_settings_file_is_made_by_lower(self):
        self.assertEqual(self.run_it("lower", "0")[0], 1)
        self.assertFalse(os.path.exists(self.env))

    def test_a_linked_settings_file_stays_a_link(self):
        real = self.env + ".real"
        Path(real).write_text("SARINA_ACCESS_TIER=3\n", encoding="utf-8")
        os.symlink(real, self.env)
        self.assertEqual(self.run_it("lower", "2")[0], 0)
        self.assertTrue(os.path.islink(self.env))
        self.assertEqual(Path(real).read_text(encoding="utf-8"), "SARINA_ACCESS_TIER=2\n")

    def test_only_the_newest_copies_stay(self):
        for i in range(7):
            Path(self.env + ".before-ladder-2026010%d-000000" % i).write_text("old\n", encoding="utf-8")
        self.write("SARINA_ACCESS_TIER=1\n")
        self.assertEqual(self.run_it("lower", "0")[0], 0)
        names = [c.rsplit("-", 2)[1] for c in self.copies()]
        self.assertEqual(names[:4], ["20260103", "20260104", "20260105", "20260106"])
        self.assertEqual(len(names), ladder.COPIES)

    def test_a_write_that_fails_leaves_the_file_as_it_was(self):
        self.write("KEY=made-up\nSARINA_ACCESS_TIER=1\n")
        with mock.patch.object(ladder.os, "fsync", side_effect=OSError(28, "No space left on device")):
            with self.assertRaises(OSError):
                self.run_it("lower", "0")
        self.assertEqual(self.read(), "KEY=made-up\nSARINA_ACCESS_TIER=1\n")
        self.assertEqual(os.listdir(os.path.dirname(self.env)), ["sarina.env"])

    def test_apply_asks_at_a_terminal_and_names_what_follows_the_tier(self):
        state = {"earned": 3, "applied": 0}
        self.write("KEY=made-up\n")
        with mock.patch.object(ladder, "refresh", return_value=state):
            self.assertEqual(self.run_it("apply")[0], 2, "no terminal")
            with mock.patch.object(ladder.sys, "stdin", mock.Mock(isatty=lambda: True)):
                with mock.patch("builtins.input", return_value="no"):
                    code, said = self.run_it("apply")
                self.assertEqual((code, self.read()), (1, "KEY=made-up\n"))
                self.assertIn("Sarina's window", said)
                self.assertNotIn("service", said)
                with mock.patch("builtins.input", return_value="yes"):
                    self.assertEqual(self.run_it("apply")[0], 0)
        self.assertEqual(self.read(), "KEY=made-up\nSARINA_ACCESS_TIER=3\n")


if __name__ == "__main__":
    unittest.main()
