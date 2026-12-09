"""Carried over from Labyrinth_OS tests/test_labyrinth_ask_sarina_rules.py: labyrinth-ask-sarina --voice and the rules for a
spoken answer (the caller's LABYRINTH_VOICE_RULES win; a caller that passes none gets the installed ones), with a stand-in for
sarina: the same exit status, output and arguments to sarina as the Python original's. The installed rules are made-up ones,
put where the programs read them (/usr/share/labyrinth, a folder of the run's own: run.py)."""
import os
import unittest

import parity
from parity import run_both, write_exe

RULES = "Rules for a spoken answer, made up for the tests.\nCall the person {owner}.{owner_note}\nSay it in one breath.\n"
FAKE_SARINA = """#!/bin/sh
case "$1" in
  route) echo services ;;
  chat|resume) for a in "$@"; do printf '%s\\n' "$a"; done > "$HOME/args.txt"; printf 'It crashed in its renderer.\\n' ;;
esac
"""


class VoiceRules(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        if not parity.Run.rules:
            self.skipTest("no /usr/share/labyrinth of the run's own here (a layer over /usr/share cannot be mounted)")
        with open(parity.Run.rules, "w", encoding="utf-8") as f:
            f.write(RULES)
        self.addCleanup(os.unlink, parity.Run.rules)

    def ask(self, rules=None):
        def setup(d):
            os.makedirs(os.path.join(d, "bin"))
            write_exe(os.path.join(d, "bin", "sarina"), FAKE_SARINA)
        env = {"PATH": "<D>/bin", "HOME": "<D>", "XDG_CONFIG_HOME": "<D>/.config", "XDG_RUNTIME_DIR": "<D>",
               "SARINA_SESSION_DIR": "<D>/sessions", "SARINA_VAULT": "<D>/vault", "LABYRINTH_TALK_LOG": "0",
               "SARINA_EMBED_URL": "http://127.0.0.1:1/api/embed", "LABYRINTH_VOICE_STREAM": "0"}
        if rules is not None:
            env["LABYRINTH_VOICE_RULES"] = rules
        out = run_both("labyrinth-ask-sarina", ["--voice", "--cwd", "<D>", "The program game just crashed (SIGSEGV). Look into it."], env, setup)
        self.assertEqual(out["python"], out["rust"], "Python and Rust differ")
        rc, stdout, _, files = out["rust"]
        args = dict((f[0], f[2]) for f in files)["args.txt"]
        return rc, stdout, args

    def test_the_callers_rules_win(self):
        rc, stdout, args = self.ask("Rules the caller passed.")
        self.assertIn("It crashed in its renderer.", stdout)
        self.assertIn("Rules the caller passed.", args)
        self.assertNotIn("made up for the tests", args)

    def test_installed_rules_when_none_are_passed(self):
        rc, stdout, args = self.ask()
        self.assertIn("It crashed in its renderer.", stdout)
        self.assertIn("Rules for a spoken answer, made up for the tests.", args)
        self.assertNotIn("{owner}", args)

    def test_empty_rules_stay_empty(self):
        # labyrinth-sarina-ask exports what it read, even nothing: that is the caller's choice, not "none passed"
        _, _, args = self.ask("")
        self.assertNotIn("made up for the tests", args)


if __name__ == "__main__":
    unittest.main()
