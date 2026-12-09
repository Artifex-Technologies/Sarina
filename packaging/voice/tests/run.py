#!/usr/bin/env python3
"""The voice programs against the recorded answers of the Python originals they were ported from (parity.py's header;
the recordings are testdata/recorded/, one file a test). `cargo test --features testhook` runs this (tests/recorded.rs).

    python3 -I packaging/voice/tests/run.py [TEST...]                        # the port against the recordings
    python3 -I packaging/voice/tests/run.py --regen TEST --why "ROW-1: what changed and why"
    python3 -I packaging/voice/tests/run.py --list-changed
    python3 -I packaging/voice/tests/run.py --record --originals DIR         # by hand: the recordings written again

TEST is a test's name (test_ask_rules.VoiceRules.test_the_callers_rules_win) or its end. Without --voice and --hook the
builds are made here (cargo build --features testhook).

A deliberate change of an answer: `--regen TEST --why ...` writes the exchanges of that test whose answer differs from
the recording again, from sarina-voice, with the reason in the recording (`changed`); `--list-changed` lists those. The
diff of the recording is what is reviewed. The generated texts (test_text_fuzz) are recorded from the originals alone.

`--record` asks the Python originals again: DIR is a Labyrinth_OS checkout from before the switch
(`git worktree add --detach DIR 1c905fe` in Labyrinth_OS; remove it afterwards). An exchange that holds a deliberate
change is kept as it is; delete a recording to have it written from the originals again. After a run with no test
filter the recordings no test reads are named.

The whole run lives in the view of the machine the core's recorded referee makes (rust/parity/recorded.py): its own
user, mount, network and process namespace, the builds at /tmp/parity-bin, every folder a test makes under /tmp. The
installed voice rules (/usr/share/labyrinth) are replaced by an empty folder, in which two tests put made-up rules.
Exit status 0 when every test agrees with its recording. A test that cannot run here (no network namespace of its own, no
layer over /usr/share) is skipped and named, and the last line counts those; with --no-skips (CI) a skipped test fails the run.
"""
import argparse
import importlib.util
import json
import os
import re
import socket
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(os.path.dirname(HERE)))
sys.path.insert(0, HERE)
import parity  # noqa: E402

LIB = "/tmp/parity-lib"   # in the view: what a test starts by path (heimdall_ns.py)
PY = "/tmp/parity-py"     # in the view: the Python originals, when recording
SHARE = "/usr/share/labyrinth"


def core_referee():
    """rust/parity/recorded.py, for the view it makes."""
    spec = importlib.util.spec_from_file_location("core_recorded", os.path.join(REPO, "rust", "parity", "recorded.py"))
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    return m


def tests_of(suite):
    for t in suite:
        if isinstance(t, unittest.TestSuite):
            yield from tests_of(t)
        else:
            yield t


def own_share(view):
    """An empty /usr/share/labyrinth of the run's own (the installed voice rules are read from there). Where the folder
    does not exist it is made in a layer over /usr/share; False when that cannot be mounted here."""
    if not os.path.isdir(SHARE):
        try:
            os.makedirs("/tmp/parity-share/upper/labyrinth")
            os.makedirs("/tmp/parity-share/work")
            view._mount("overlay", "/usr/share", "overlay", 0, "lowerdir=/usr/share,upperdir=/tmp/parity-share/upper,workdir=/tmp/parity-share/work")
        except OSError:
            return False
    view.tmpfs(SHARE)
    return True


class Result(unittest.TextTestResult):
    """Each test gets its recording; at its end what it asked for must be what the recording holds."""

    def startTest(self, test):
        parity.Run.current = parity.Recording(test.id())
        self.skipped_now = False
        super().startTest(test)

    def addSkip(self, test, reason):
        self.skipped_now = True
        super().addSkip(test, reason)

    def stopTest(self, test):
        # a skipped test asked for nothing: its recording is neither wrong nor left over (--no-skips makes the skip a failure)
        problem = None if self.skipped_now else parity.Run.current.finish()
        parity.Run.current = None
        if problem:
            try:
                raise AssertionError(problem)
            except AssertionError:
                self.addFailure(test, sys.exc_info())
        super().stopTest(test)


def list_changed():
    n = 0
    for name in sorted(os.listdir(parity.RECORDED)):
        with open(os.path.join(parity.RECORDED, name), encoding="utf-8") as f:
            doc = json.load(f)
        if doc.get("changed"):
            n += 1
            which = [str(i + 1) for i, x in enumerate(doc["exchanges"]) if x["from"] != "python"]
            print("changed   %s (exchange %s of %d): %s" % (doc["case"], ", ".join(which), len(doc["exchanges"]), doc["changed"]))
    print("%d recordings hold an answer of sarina-voice in place of the Python original's" % n)


def main():
    ap = argparse.ArgumentParser(description="sarina-voice against the recorded answers of the Python originals")
    ap.add_argument("tests", nargs="*", metavar="TEST", help="only these tests (a name or its end)")
    ap.add_argument("--voice", help="the sarina-voice build to test")
    ap.add_argument("--hook", help="the sarina-voice-testhook build beside it")
    ap.add_argument("--record", action="store_true", help="write the recordings from the Python originals (--originals)")
    ap.add_argument("--originals", metavar="DIR", help="a Labyrinth_OS checkout from before the switch (commit 1c905fe)")
    ap.add_argument("--regen", action="append", default=[], metavar="TEST",
                    help="write this test's recording again from sarina-voice where it differs, a deliberate change (repeatable; needs --why)")
    ap.add_argument("--why", help='the reason of a --regen, kept in the recording: "ROW-1: what changed and why"')
    ap.add_argument("--list-changed", action="store_true", help="list the recordings that hold an answer of sarina-voice, with their reasons")
    ap.add_argument("--no-skips", action="store_true", help="a skipped test fails the run (CI)")
    o = ap.parse_args()
    if o.list_changed:
        return list_changed()
    if o.record and (o.regen or not o.originals):
        sys.exit("--record needs --originals DIR (a Labyrinth_OS checkout from before the switch) and no --regen")
    if o.regen and not re.match(r"[A-Z]+-\d+: \S", o.why or ""):
        sys.exit('--regen needs --why "ROW-1: what changed and why" (the backlog row first)')
    if bool(o.voice) != bool(o.hook):
        sys.exit("--voice and --hook go together")

    suite = unittest.defaultTestLoader.discover(HERE, pattern="test_*.py", top_level_dir=HERE)
    every = list(tests_of(suite))
    broken = [t.id() for t in every if t.id().startswith("unittest.loader.")]
    if broken:
        sys.exit("a test file does not load: %s" % ", ".join(broken))
    wanted = o.tests + o.regen
    chosen = [t for t in every if not wanted or any(t.id() == w or t.id().endswith("." + w) for w in wanted)]
    missing = [w for w in wanted if not any(t.id() == w or t.id().endswith("." + w) for t in every)]
    if missing:
        sys.exit("no test named %s" % ", ".join(missing))

    originals = {}
    if o.record:
        scripts = os.path.join(o.originals, "profile", "airootfs", "usr", "local", "bin")
        if not parity.have_python_originals(scripts):
            sys.exit("%s does not hold the Python originals (in Labyrinth_OS: git worktree add --detach DIR 1c905fe)" % o.originals)
        for p in parity.PROGRAMS:
            with open(os.path.join(scripts, p), "rb") as f:
                originals[p] = f.read()
    builds = {"voice": o.voice, "hook": o.hook} if o.voice else parity.build()
    helpers = {}
    for name in ("heimdall_ns.py",):
        with open(os.path.join(HERE, name), "rb") as f:
            helpers[name] = f.read()
    # nothing of this machine may be written into a recording: checked on every recording before it is kept
    forbidden = {os.path.expanduser("~"), os.environ.get("USER", ""), socket.gethostname(), REPO}
    os.makedirs(parity.RECORDED, exist_ok=True)

    view = core_referee()
    inside = view.enter_view({"voice": os.path.realpath(builds["voice"]), "voice-testhook": os.path.realpath(builds["hook"])},
                             recordings=parity.RECORDED)
    # from here on: inside the view, with an environment that is the same on every machine (the function-level tests hand
    # theirs to the functions, and it is written down with the calls)
    os.environ.clear()
    os.environ.update({"PATH": "/usr/bin:/bin", "HOME": parity.HOME, "USER": "tester", "LOGNAME": "tester", "LANG": "C.UTF-8", "TZ": "UTC"})
    parity.use_builds(inside["voice"], inside["voice-testhook"], "/tmp/parity-links")
    for folder, files in ((LIB, helpers), (PY, originals)):
        os.makedirs(folder)
        for name, data in files.items():
            with open(os.path.join(folder, name), "wb") as f:
                f.write(data)
            os.chmod(os.path.join(folder, name), 0o755)
    parity.LIB, parity.SCRIPTS = LIB, PY
    R = parity.Run
    R.mode = "record" if o.record else "regen" if o.regen else "recorded"
    R.folder, R.why = view.REC, o.why
    R.forbidden = tuple(sorted(x for x in forbidden if len(x) > 2))
    R.rules = os.path.join(SHARE, "sarina-voice-rules.txt") if own_share(view) else None

    result = unittest.TextTestRunner(resultclass=Result, verbosity=1, stream=sys.stdout).run(unittest.TestSuite(chosen))
    ok = result.wasSuccessful()
    for test, why in result.skipped:
        print("skipped   %s: %s" % (test.id(), why))
    if result.skipped and o.no_skips:
        print("%d tests were skipped, and this run allows none" % len(result.skipped))
        ok = False
    if not wanted:
        stale = sorted(set(os.path.join(R.folder, n) for n in os.listdir(R.folder) if n.endswith(".json")) - R.used)
        for p in stale:
            print("no test reads the recording %s: remove it" % os.path.basename(p))
        ok = ok and not stale
    written = parity.flush() if R.mode != "recorded" else 0
    recordings = len([n for n in os.listdir(R.folder) if n.endswith(".json")])
    print("%d tests against %d recordings of the Python originals: %s%s%s" % (
        result.testsRun, recordings, "all as recorded" if ok else "NOT as recorded",
        (", %d recordings written" % written) if R.mode != "recorded" else "",
        (" (%d tests skipped, not compared)" % len(result.skipped)) if result.skipped else ""))
    sys.stdout.flush()
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
