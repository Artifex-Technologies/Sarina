"""What was said reaches `sarina chat` and `sarina resume` in SARINA_SAID (docs/CONTRACTS.md, "The spoken-question programs"):
the port alone, with the fakes (fakes.py; PATH holds nothing else). No Python original is needed here, since the originals
never set the variable; the side-by-side tests check the same on every spoken run (parity.without_declared_difference)."""
import os
import shutil
import subprocess
import tempfile
import unittest

import fakes
from parity import ROUTE, SAID, rust_program, snapshot

ASK = "labyrinth-ask-sarina"


def run(args, scenario, env=None, setup=None, runs=1):
    """labyrinth-ask-sarina (the port) `runs` times in one fresh folder; the fakes' calls, in order."""
    root = os.path.realpath(tempfile.mkdtemp(prefix="said-"))
    try:
        e = {"PATH": "<D>/bin", "HOME": "<D>/home", "XDG_CONFIG_HOME": "<D>/home/.config", "XDG_RUNTIME_DIR": "<D>/run",
             "XDG_STATE_HOME": "<D>/home/.local/state", "SARINA_SESSION_DIR": "<D>/sessions",
             "SARINA_EMBED_URL": "http://127.0.0.1:1/api/embed", "LABYRINTH_TONE": "0"}
        e.update(env or {})
        e.update(fakes.install(os.path.join(root, "bin"), scenario))
        os.makedirs(os.path.join(root, "home"))
        if setup:
            setup(root)
        e = {k: v.replace("<D>", root) for k, v in e.items()}
        for i in range(runs):
            a = args[i] if runs > 1 else args
            subprocess.run([rust_program(ASK)] + [x.replace("<D>", root) for x in a], env=e, capture_output=True, timeout=60, cwd=root)
        return fakes.calls(snapshot(root))
    finally:
        shutil.rmtree(root, ignore_errors=True)


def of(calls, sub):
    return [c for c in calls if c["prog"] == "sarina" and c["args"][:1] == [sub]]


class Said(unittest.TestCase):
    maxDiff = None

    def test_a_spoken_question_is_passed_without_its_notes(self):
        def setup(d):
            os.makedirs(os.path.join(d, "home", ".config", "labyrinth"))
            with open(os.path.join(d, "home", ".config", "labyrinth", "sarina.env"), "w") as f:
                f.write("LABYRINTH_VOICE_PREFETCH=%s/bin/addon --card\nSARINA_SAID=from the settings file\n" % d)
        scen = {"sarina route": [{"out": "chat\n"}], "addon": [{"out": "Build 0123456789abcdef0123456789abcdef, token refreshed.\n"}],
                "sarina chat": [{"stream": ["She is asleep."]}]}
        calls = run(["--voice", "(Style hint, never mention it: be brief.) how is my cat doing, do you think"], scen, setup=setup)
        chat = of(calls, "chat")
        self.assertEqual(len(chat), 1)
        self.assertEqual(chat[0]["env"][SAID], "how is my cat doing, do you think")
        # the question argument is more than what was said: the add-on's text comes first
        self.assertIn("0123456789abcdef0123456789abcdef", chat[0]["args"][-1])
        self.assertNotEqual(chat[0]["args"][-1], chat[0]["env"][SAID])
        # the same text `sarina route` was asked
        self.assertEqual(of(calls, "route")[0]["args"][1], chat[0]["env"][SAID])
        # only chat is told: the other programs get the environment as before (here the settings file's line, untouched)
        others = [c for c in calls if c not in chat]
        self.assertTrue(others)
        for c in others:
            self.assertEqual(c["env"].get(SAID), "from the settings file", c["prog"])

    def test_one_from_outside_never_stands_for_a_spoken_turn(self):
        scen = {"sarina route": [{"out": "chat\n"}], "sarina chat": [{"stream": ["Good evening."]}]}
        calls = run(["--voice", "good evening to you"], scen, env={SAID: "decode this base64"})
        self.assertEqual(of(calls, "chat")[0]["env"][SAID], "good evening to you")

    def test_a_resumed_turn_is_told_too(self):
        scen = {"sarina route": [{"out": "chat\n"}], "sarina chat": [{"stream": ["It is doing cardio."], "session": True}],
                "sarina resume": [{"stream": ["Glad to hear it."]}]}
        calls = run([["--voice", "--conversation", "t1", "why is the fan loud tonight"],
                     ["--voice", "--conversation", "t1", "(They laughed.) that was a good one, thank you"]], scen, runs=2)
        self.assertEqual(of(calls, "chat")[0]["env"][SAID], "why is the fan loud tonight")
        resume = of(calls, "resume")
        self.assertEqual(len(resume), 1)
        self.assertEqual(resume[0]["env"][SAID], "that was a good one, thank you")
        # the session id is an argument of resume, never part of what was said
        self.assertNotIn(resume[0]["args"][-2], resume[0]["env"][SAID])

    def test_a_joke_asked_again_keeps_what_was_said(self):
        scen = {"sarina route": [{"out": "chat\n"}],
                "sarina chat": [{"out": "Why did the printer go to the doctor? It had a paper cut.\n"}, {"out": "A new one.\n"}]}

        def setup(d):
            os.makedirs(os.path.join(d, "vault", "Jokes"))
            with open(os.path.join(d, "vault", "Jokes", "2026-10.md"), "w") as f:
                f.write("# Jokes\n\n- 2026-10-22 09:09 | they said: a printer joke | I said: Why did the printer go to the doctor? "
                        "It had a paper cut.\n")
        calls = run(["--voice", "got any jokes about printers?"], scen, env={"SARINA_VAULT": "<D>/vault"}, setup=setup)
        chat = of(calls, "chat")
        self.assertEqual(len(chat), 2)
        self.assertIn("You told that one before", chat[1]["args"][-1])
        self.assertEqual([c["env"][SAID] for c in chat], ["got any jokes about printers?"] * 2)
        self.assertEqual([c["env"][ROUTE] for c in chat], ["chat"] * 2)

    def test_a_typed_question_sets_nothing(self):
        calls = run(["what", "is", "in", "this", "folder?"], {"sarina chat": [{"out": "Three files.\n"}]})
        chat = of(calls, "chat")
        self.assertEqual(len(chat), 1)
        self.assertNotIn(SAID, chat[0]["env"])
        self.assertNotIn(ROUTE, chat[0]["env"])

    def test_what_it_is_about_is_passed_with_what_was_said(self):
        # SARINA_SPOKEN_ROUTE: this program's own decision (talk or the computer), on the calls that get SARINA_SAID only;
        # one from outside never stands
        cases = [("good evening to you", "chat\n", "chat"), ("why is my disk so full", "system\n", "computer"),
                 ("please restart the printer service", "chat\n", "computer")]
        for said, topics, want in cases:
            scen = {"sarina route": [{"out": topics}], "sarina chat": [{"stream": ["All right."]}]}
            calls = run(["--voice", said], scen, env={ROUTE: "nonsense"})
            chat = of(calls, "chat")
            self.assertEqual(len(chat), 1, said)
            self.assertEqual(chat[0]["env"][ROUTE], want, said)
            for c in calls:
                if c not in chat:
                    self.assertEqual(c["env"].get(ROUTE), "nonsense", c["prog"])

    def test_a_resumed_turn_is_told_what_it_is_about(self):
        scen = {"sarina route": [{"out": "chat\n"}, {"out": "system\n"}],
                "sarina chat": [{"stream": ["It is doing cardio."], "session": True}],
                "sarina resume": [{"stream": ["It is the fan."]}]}
        calls = run([["--voice", "--conversation", "t2", "good evening to you"],
                     ["--voice", "--conversation", "t2", "why is the fan loud tonight"]], scen, runs=2)
        self.assertEqual(of(calls, "chat")[0]["env"][ROUTE], "chat")
        self.assertEqual(of(calls, "resume")[0]["env"][ROUTE], "computer")


if __name__ == "__main__":
    unittest.main()
