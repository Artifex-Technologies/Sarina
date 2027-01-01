"""The Python originals (Labyrinth_OS, profile/airootfs/usr/local/bin, last at commit 1c905fe) and their Rust ports (this
crate) on the same inputs, compared byte for byte: the originals' answers are recorded (testdata/recorded/, one file a test),
and the port is compared with the recordings. Run it through run.py (its header says how to record and how to write down a
deliberate change); `cargo test --features testhook` does.

Function-level tests run a test body against the Rust port (through the sarina-voice-testhook binary) in a fresh folder, with the
clock given; every call made, every answer and every file left behind must be what the Python module's were. Program-level
tests run the program with fakes on PATH (never the real sarina, model, whisper or speaker) and compare exit status, output
and what the run did to the files. Recording (run.py --record) runs the same bodies against the Python originals as well.

Every run lives in the view of the machine the core's recorded referee makes (rust/parity/recorded.py, `enter_view`: a user,
mount, network and process namespace of its own, with empty /home, /tmp, /run and /var), so no path, name or service of the
machine can reach a recording or be reached by a test. A date or time that comes from the clock is written by name ({DAY},
{MONTH}, {HH:MM}, {2 HOURS AGO}), so a recording holds on another day and at another hour.
"""
import datetime
import hashlib
import importlib.machinery
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import warnings

# the carried-over test bodies read files with open(...).read(), as the Labyrinth tests did
warnings.simplefilter("ignore", ResourceWarning)

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(HERE)
RECORDED = os.path.join(CRATE, "testdata", "recorded")
LIB = HERE   # where the files a test starts by path are (heimdall_ns.py); run.py copies them into the view


def _find_labyrinth():
    if os.environ.get("LABYRINTH_OS_DIR"):
        return os.environ["LABYRINTH_OS_DIR"]
    d = CRATE
    while d != os.path.dirname(d):
        d = os.path.dirname(d)
        cand = os.path.join(os.path.dirname(d), "Labyrinth_OS")
        if os.path.isdir(os.path.join(cand, "profile", "airootfs", "usr", "local", "bin")):
            return cand
    return ""


# where the Python originals are: for the benchmarks a checkout from before the switch (LABYRINTH_OS_DIR); run.py --record
# reads them from the folder it is given and sets SCRIPTS to their copies inside the view
LAB = _find_labyrinth()
SCRIPTS = os.path.join(LAB, "profile", "airootfs", "usr", "local", "bin")
PROGRAMS = ("labyrinth-ask-sarina", "labyrinth-sarina-checkup", "labyrinth-sarina-speak-voiced")


def have_python_originals(scripts=None):
    """The Python scripts themselves: since the switch (Labyrinth_OS 4ecd342) the image's names are links to sarina-voice, so
    the folder must be of a checkout from before it (git worktree add --detach DIR 1c905fe)."""
    def python(p):
        try:
            with open(p, "rb") as f:
                return not os.path.islink(p) and b"python" in f.readline()
        except OSError:
            return False
    return all(python(os.path.join(scripts or SCRIPTS, p)) for p in PROGRAMS)


_built = {}


def build():
    """target/debug/sarina-voice and the test hook, built once per test run (offline)."""
    if not _built:
        target = os.environ.get("CARGO_TARGET_DIR") or os.path.join(CRATE, "target")
        # SARINA_VOICE_PROFILE=release: the build that gets installed (bench_voice.py uses it)
        profile = os.environ.get("SARINA_VOICE_PROFILE", "debug")
        flags = ["--release"] if profile == "release" else []
        subprocess.run(["cargo", "build", "--offline", "--quiet", "--features", "testhook"] + flags, cwd=CRATE, check=True)
        use_builds(os.path.join(target, profile, "sarina-voice"), os.path.join(target, profile, "sarina-voice-testhook"))
    return _built


def use_builds(voice, hook, links=None):
    """The builds to test, and the three names the program answers to as links to it (in `links`, else a folder made here)."""
    _built["voice"], _built["hook"] = voice, hook
    if links:
        os.makedirs(links)
    else:
        links = tempfile.mkdtemp(prefix="sarina-voice-links-")
    for p in PROGRAMS:
        os.symlink(voice, os.path.join(links, p))
    _built["links"] = links


def rust_program(name):
    return os.path.join(build()["links"], name)


def python_program(name):
    return os.path.join(SCRIPTS, name)


def program_cmd(impl, name):
    """How each implementation is started: the Python script with this Python (-I, as the Labyrinth tests do), or the link."""
    if impl == "python":
        return [sys.executable, "-I", python_program(name)]
    return [rust_program(name)]


def load_py(name, modname):
    loader = importlib.machinery.SourceFileLoader(modname, python_program(name))
    spec = importlib.util.spec_from_loader(modname, loader)
    m = importlib.util.module_from_spec(spec)
    loader.exec_module(m)
    return m


# ---- the clock, fixed for both

class Frozen:
    """A stand-in for the datetime module inside a Python original: now() and today() give the fixed moment."""

    def __init__(self, at):
        real = datetime

        class D(real.datetime):
            @classmethod
            def now(cls, tz=None):
                return cls(at.year, at.month, at.day, at.hour, at.minute, at.second)

        class T(real.date):
            @classmethod
            def today(cls):
                return cls(at.year, at.month, at.day)

        self.datetime, self.date, self.timedelta = D, T, real.timedelta


# ---- the Rust side, function by function

class RustCrash(Exception):
    pass


class Hook:
    def __init__(self):
        self.p = subprocess.Popen([build()["hook"]], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8")
        self.now = None

    def call(self, fn, *args):
        req = {"fn": fn, "args": list(args), "environ": dict(os.environ), "cwd": os.getcwd(), "now": self.now}
        self.p.stdin.write(json.dumps(req) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        if not line:
            raise RustCrash("the test hook ended")
        r = json.loads(line)
        if "crash" in r:
            raise RustCrash(r["crash"])
        return r["ok"]

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=10)
        except Exception:
            self.p.kill()
        self.p.stdout.close()


class _Search:
    def __init__(self, hook, fn):
        self.hook, self.fn = hook, fn

    def search(self, s):
        return True if self.hook.call(self.fn, s) else None


class RustStreamer:
    def __init__(self, hook, said="", chat=False, limit=75):
        self.hook = hook
        self.id = hook.call("streamer_new", said, chat)

    def feed(self, chunk, final=False):
        return self.hook.call("streamer_feed", self.id, chunk, final)

    def finish(self):
        return self.hook.call("streamer_finish", self.id)

    def text(self):
        return self.hook.call("streamer_text", self.id)


def _iso(dt):
    return dt.strftime("%Y-%m-%dT%H:%M:%S") if dt is not None else None


class RustAsk:
    """labyrinth-ask-sarina's functions, answered by the Rust port."""
    DRAFT_WITHDRAWN = "\x1edraft withdrawn\x1e"

    def __init__(self, hook):
        self.hook = hook
        self.LAUGH_RX = _Search(hook, "laugh")

    def Streamer(self, said="", chat=False, limit=75):
        return RustStreamer(self.hook, said, chat, limit)

    def spoken(self, q):
        return self.hook.call("spoken", q)

    def drop_offers(self, t):
        return self.hook.call("drop_offers", t)

    def flatten(self, t):
        return self.hook.call("flatten", t)

    def shorten(self, t, limit=75):
        return self.hook.call("shorten", t)

    def clean_sentence(self, t):
        return self.hook.call("clean_sentence", t)

    def keyword_topics(self, q):
        return self.hook.call("keyword_topics", q)

    def plain(self, t, n):
        return self.hook.call("plain", t, n)

    def recall(self, q, vault, env):
        return self.hook.call("recall", q, vault, env)

    def learned(self, vault, today=None, n=6):
        return self.hook.call("learned", vault, today.isoformat() if today else None)

    def relevant(self, q, observations, env):
        return self.hook.call("relevant", q, observations, env)

    def companion(self, q, env, now=None):
        return self.hook.call("companion", q, env, _iso(now))

    def told_jokes(self, vault):
        return self.hook.call("told_jokes", vault)

    def a_repeat(self, answer, told):
        return self.hook.call("a_repeat", answer, told)

    def is_echo(self, said, prev):
        return self.hook.call("is_echo", said, prev)

    def about_the_computer(self, topics, said=""):
        return self.hook.call("about_the_computer", topics, said)

    def log_talk(self, q, a, env):
        return self.hook.call("log_talk", q, a, env)

    def log_joke(self, q, a, env):
        return self.hook.call("log_joke", q, a, env)

    def save_turn(self, state, q, a):
        return self.hook.call("save_turn", state, q, a)

    def last_turn(self, state):
        r = self.hook.call("last_turn", state)
        return tuple(r) if r is not None else None

    def note_laugh(self, prev, env):
        return self.hook.call("note_laugh", list(prev) if prev else None, env)

    def route(self, q, env):
        return self.hook.call("route", q, env)

    def command(self, question, cwd, write=False, shell=False, voice=False, resume=None, rules=""):
        # the port ends the flags before the question (python_order); the recordings hold the Python's order
        return ["sarina"] + python_order(self.hook.call("command", question, cwd, write, shell, voice, resume, rules)[1:])


class RustCheckup:
    """labyrinth-sarina-checkup's functions, answered by the Rust port."""

    def __init__(self, hook):
        self.hook = hook

    def note(self, vault, text):
        return self.hook.call("checkup_note", vault, text)

    def security_keys(self, audit):
        return dict(self.hook.call("security_keys", audit))

    def security_review(self, env, vault, new):
        return self.hook.call("security_review", env, vault, new)

    def held_check(self, held=None, broken=None):
        return self.hook.call("held_check", held, [list(b) for b in broken] if broken is not None else None)


# ---- recording what each side did

def normalize(v, root):
    if isinstance(v, str):
        return v.replace(root, "<D>")
    if isinstance(v, (list, tuple)):
        return [normalize(x, root) for x in v]
    if isinstance(v, dict):
        return [[normalize(k, root), normalize(x, root)] for k, x in v.items()]
    if isinstance(v, (datetime.date, datetime.datetime)):
        return v.isoformat()
    if v is None or isinstance(v, (bool, int, float)):
        return v
    if hasattr(v, "group"):  # a regex match: only whether it matched
        return True
    return repr(type(v))


class Traced:
    """A module (or a streamer) whose every call is written down: name, arguments, answer (or the error)."""

    def __init__(self, target, trace, root, label=""):
        object.__setattr__(self, "_t", target)
        object.__setattr__(self, "_trace", trace)
        object.__setattr__(self, "_root", root)
        object.__setattr__(self, "_label", label)

    def __getattr__(self, name):
        v = getattr(self._t, name)
        if name == "Streamer" or not callable(v) or name.isupper():
            if name == "Streamer":
                def make(*a, **k):
                    self._trace.append(["Streamer", normalize(list(a), self._root), normalize(k, self._root)])
                    return Traced(v(*a, **k), self._trace, self._root, "Streamer.")
                return make
            return v

        def call(*a, **k):
            try:
                r = v(*a, **k)
            except Exception as e:
                self._trace.append([self._label + name, normalize(list(a), self._root), normalize(k, self._root), "raised"])
                raise
            self._trace.append([self._label + name, normalize(list(a), self._root), normalize(k, self._root), normalize(r, self._root)])
            return r
        return call

    def __setattr__(self, name, value):
        setattr(self._t, name, value)


def snapshot(root):
    """Every file under root: path, mode, content (root replaced by <D>)."""
    out = []
    for d, dirs, files in os.walk(root):
        dirs.sort()
        for f in sorted(files):
            p = os.path.join(d, f)
            rel = os.path.relpath(p, root)
            if os.path.islink(p):
                out.append([rel, "link", os.readlink(p).replace(root, "<D>")])
                continue
            if not os.path.isfile(p):
                out.append([rel, "special", ""])  # a socket
                continue
            with open(p, "rb") as fh:
                data = fh.read()
            out.append([rel, oct(os.stat(p).st_mode & 0o777), data.replace(root.encode(), b"<D>").decode("utf-8", "replace")])
    return out


# ---- the recordings

ROOT = "/tmp/parity/d"   # the folder of every run inside the view; written <D> in what is compared


class Run:
    """What run.py sets for the whole run."""
    mode = "recorded"     # "recorded": the port against the recordings; "record": the originals asked and written down;
                          # "regen": an answer of the port that differs from its recording is written in its place
    folder = RECORDED     # the recordings' folder (inside the view: where it is mounted)
    why = None            # the reason of a "regen"
    current = None        # the running test's Recording
    forbidden = ()        # texts of the machine no recording may hold (its home folder, account, host name)
    rules = None          # the installed voice rules' path when the run can put made-up ones there, else None
    pending = {}          # path -> the recording to write there at the run's end
    used = set()          # the recordings the run's tests read


def _encode(v):
    """A compared value as it is written: a text of several lines as a list of lines, the fakes' log of calls (a JSON object
    a line) as those objects, so a recording's diff shows the line that changed."""
    if isinstance(v, str):
        if v.startswith("{") and v.endswith("}\n"):
            lines = v[:-1].split("\n")
            try:
                objs = [json.loads(line) for line in lines]
            except ValueError:
                objs = None
            if objs and all(isinstance(o, dict) and json.dumps(o) == line for o, line in zip(objs, lines)):
                return {"@jsonl": objs}
        return {"@lines": v.split("\n")} if "\n" in v[:-1] else v
    if isinstance(v, list):
        return [_encode(x) for x in v]
    if isinstance(v, dict):
        return {k: _encode(x) for k, x in v.items()}
    return v


def _decode(v):
    if isinstance(v, dict):
        if "@lines" in v:
            return "\n".join(v["@lines"])
        if "@jsonl" in v:
            return "".join(json.dumps(o) + "\n" for o in v["@jsonl"])
        return {k: _decode(x) for k, x in v.items()}
    if isinstance(v, list):
        return [_decode(x) for x in v]
    return v


def _plain(v):
    """A result as JSON gives it back (tuples are lists), so one read from a recording compares equal to one just made."""
    return json.loads(json.dumps(v))


class Recording:
    """One test's recording (testdata/recorded/TEST.json): {"case", "from", "changed"?, "exchanges", "answers"?, "asked"?}.

    An exchange is one run of both sides (ParityCase.both, run_both): where the answer came from ("python", or
    "sarina-voice" after a deliberate change) and the result that is compared. "answers" are the originals' answers to
    single calls, in the order asked (Original), and "asked" a digest of those calls, so that inputs made another way than
    when they were recorded are noticed."""

    def __init__(self, name):
        self.name = name
        self.path = os.path.join(Run.folder, name + ".json")
        self.old = None
        try:
            with open(self.path, encoding="utf-8") as f:
                self.old = json.load(f)
        except FileNotFoundError:
            pass
        if self.old:
            Run.used.add(self.path)
            self.old["exchanges"] = [{"from": x["from"], "result": _decode(x["result"])} for x in self.old.get("exchanges", [])]
        self.exchanges, self.answers, self.asked = [], [], hashlib.sha256()
        self.regenerated, self.broken = [], False

    def reference(self, rust, python):
        """What the port's result `rust` is compared with in this exchange: the recorded result; for a "regen", the port's own
        where it differs. Recording, the original's result (`python()`), unless the recording holds a deliberate change
        here: the port is not run then, and the test's own checks are held against the original's answers."""
        i = len(self.exchanges)
        olds = self.old["exchanges"] if self.old else []
        old = olds[i] if i < len(olds) else None
        if Run.mode == "record":
            if old and old["from"] != "python":
                x = old  # a deliberate change stays until its recording is deleted
            else:
                try:
                    x = {"from": "python", "result": _plain(python())}
                except BaseException:
                    self.broken = True
                    raise
        elif Run.mode == "regen":
            x = old if old and old["result"] == rust else {"from": "sarina-voice", "result": rust}
            if x is not old:
                self.regenerated.append(i)
        elif old is None:
            self.broken = True
            raise AssertionError("no recording of this exchange (%s, exchange %d): record it (tests/run.py --record)" % (self.name, i + 1))
        else:
            x = old
        self.exchanges.append(x)
        return x["result"]

    def answer(self, call, ask):
        """The original's answer to one call (`call`: its name and arguments; `ask()`: the original asked, when recording)."""
        self.asked.update(json.dumps(call).encode())
        if Run.mode == "record":
            self.answers.append(ask())
        else:
            olds = self.old.get("answers", []) if self.old else []
            if len(self.answers) >= len(olds):
                self.broken = True
                raise AssertionError("no recorded answer for call %d of %s: record it (tests/run.py --record)" % (len(self.answers) + 1, self.name))
            self.answers.append(olds[len(self.answers)])
        return self.answers[-1]

    def finish(self):
        """At the test's end: an error text when the test asked for less or other than its recording holds; a recording
        made or changed by this run is kept for the run's end (flush)."""
        if self.broken or not (self.exchanges or self.answers or self.old):
            return None
        asked = self.asked.hexdigest() if self.answers else None
        if Run.mode == "recorded" or (Run.mode == "regen" and not self.regenerated):
            if len(self.exchanges) != len(self.old["exchanges"]) or len(self.answers) != len(self.old.get("answers", [])):
                return "%s holds %d exchanges and %d answers, the test asked for %d and %d: record it again" % (
                    os.path.basename(self.path), len(self.old["exchanges"]), len(self.old.get("answers", [])), len(self.exchanges), len(self.answers))
            if asked != self.old.get("asked"):
                return "the calls this test made are not those its recorded answers are for (its inputs are made another way now)"
            return None
        doc = {"case": self.name, "from": "python"}
        changed = self.old.get("changed") if self.old else None
        if self.regenerated:
            changed = "%s | %s" % (changed, Run.why) if changed and Run.why not in changed else (changed or Run.why)
        if any(x["from"] != "python" for x in self.exchanges):
            doc["from"], doc["changed"] = "sarina-voice", changed
        doc["exchanges"] = [{"from": x["from"], "result": _encode(x["result"])} for x in self.exchanges]
        if [_decode(x["result"]) for x in doc["exchanges"]] != [x["result"] for x in self.exchanges]:
            return "the recording does not read back as the result that was compared (a fault of parity.py)"
        if self.answers:
            doc["answers"], doc["asked"] = self.answers, asked
        text = json.dumps(doc, indent=1, ensure_ascii=True) + "\n"
        for bad in Run.forbidden:
            if bad and bad in text:
                return "the recording would hold %r, something of this machine: nothing is written" % bad
        Run.pending[self.path] = text
        Run.used.add(self.path)
        return None


def flush():
    """The recordings this run made or changed, written (only at the run's end: a run cut short leaves them as they were).
    Returns how many files changed."""
    n = 0
    for path, text in sorted(Run.pending.items()):
        try:
            with open(path, encoding="utf-8") as f:
                if f.read() == text:
                    continue
        except OSError:
            pass
        with open(path + ".new", "w", encoding="utf-8") as f:
            f.write(text)
        os.replace(path + ".new", path)
        n += 1
    Run.pending.clear()
    return n


class Original:
    """A Python original's functions for a test that calls them one by one (the generated texts): recording, the module
    itself, each answer written down; else the recorded answers, in the order asked. A set is written as its sorted
    list, a regular expression's match as true, and what is neither a value nor a text (a streamer) stands for itself."""

    def __init__(self, target, name):
        self.__dict__["_t"], self.__dict__["_n"] = target, name

    def __getattr__(self, name):
        if name.startswith("__"):
            raise AttributeError(name)
        return Original(getattr(self._t, name) if self._t is not None else None, self._n + "." + name)

    def __call__(self, *a, **k):
        made = []

        def ask():
            v = self._t(*a, **k)
            if isinstance(v, (set, frozenset)):
                return sorted(v)
            if hasattr(v, "group"):
                return True
            if v is None or isinstance(v, (str, bool, int, float, list, tuple, dict)):
                return _plain(v)
            made.append(v)
            return {"@object": 1}
        r = Run.current.answer([self._n, list(a), sorted(k.items())], ask)
        if r == {"@object": 1}:
            return Original(made[0] if made else None, self._n + "()")
        return r


def original(script, modname):
    """The Python original `script` for single calls: the module when recording, else its recorded answers."""
    return Original(load_py(script, modname) if Run.mode == "record" else None, script)


# ---- the clock, by name

def today():
    return datetime.datetime.now().date()


WEEKDAYS = ("Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday")


def clock_by_name(v, day, now=None):
    """Every text in `v` with what the clock of `day` put there written by name (the programs read the real clock): that day
    as {DAY}, the day before as {DAY-1} (the check-up looks back a day), a time of day after either as {HH:MM} or
    {HH:MM:SS}, the month as {MONTH}, and the moment a spoken turn is told ("It is Monday evening, 18:36.") as
    {WEEKDAY} {DAYPART}, {HH:MM}. A moment a whole number of hours (1 to 23) before `now`, the run's start, is written
    {2 HOURS AGO}: which day such a moment falls on depends on the hour the test runs at (two hours before 01:30 is
    yesterday), so its date cannot be named. The tests' own dates are literals of other days and stay; what the moment's
    words are at which hour is the function-level tests' to check, with a clock they give."""
    if isinstance(v, str):
        if now is not None:
            v = _STAMP.sub(lambda m: _hours_ago(m, now), v)
        for off, name in ((0, "{DAY}"), (-1, "{DAY-1}")):
            d = re.escape((day + datetime.timedelta(days=off)).isoformat())
            v = re.sub(r"(?<![0-9])%s([ T])\d\d:\d\d:\d\d(?![0-9])" % d, name + r"\1{HH:MM:SS}", v)
            v = re.sub(r"(?<![0-9])%s([ T])\d\d:\d\d(?![0-9:])" % d, name + r"\1{HH:MM}", v)
            v = re.sub(r"(?<![0-9])%s(?![0-9])" % d, name, v)
        v = re.sub(r"It is %s [a-z]+(?: [a-z]+){0,2}, \d\d:\d\d\." % WEEKDAYS[day.weekday()], "It is {WEEKDAY} {DAYPART}, {HH:MM}.", v)
        return re.sub(r"(?<![0-9-])%s(?![0-9-])" % re.escape(day.strftime("%Y-%m")), "{MONTH}", v)
    if isinstance(v, (list, tuple)):
        return [clock_by_name(x, day, now) for x in v]
    return v


_STAMP = re.compile(r"(?<![0-9])(\d{4}-\d\d-\d\d)[ T](\d\d:\d\d:\d\d)(?![0-9])")
LATE = 300   # seconds a program may read the clock after the run's start (a run may take a minute; then it is cut off)


def _hours_ago(m, now):
    """The match of a date and time, as {N HOURS AGO} when it is N whole hours (1 to 23) before a moment between `now` and
    LATE seconds after it; else as it is."""
    try:
        t = datetime.datetime.strptime(m.group(1) + " " + m.group(2), "%Y-%m-%d %H:%M:%S")
    except ValueError:
        return m.group(0)
    ago = (now - t).total_seconds()
    hours = int((ago + LATE) // 3600)
    if 1 <= hours <= 23 and -LATE <= ago - hours * 3600 <= 2:
        return "{%d HOURS AGO}" % hours
    return m.group(0)


HOME = "/home/tester"   # the harness's own made-up home inside the view (the function-level tests hand its environment on)


def fresh_root():
    """The folder of a run, empty, and the made-up home empty too: nothing an earlier run left is seen by the next."""
    for d in (ROOT, HOME):
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
    return ROOT


# The moment the function-level tests give both sides as "now" (the evening of the switch to the port): their bodies' own
# dates are literals of the weeks before it. A body that needs today's date takes it from self.at.
AT = datetime.datetime(2026, 11, 11, 21, 17, 0)


class ParityCase(unittest.TestCase):
    """Run a carried-over test body against the Rust port (recording: and the Python original) and compare what it did with
    what the original did."""
    maxDiff = None
    SCRIPT = None      # the Python original's name
    RUST = None        # its Rust stand-in class

    def make_module(self, impl):
        if impl == "python":
            m = load_py(self.SCRIPT, self.SCRIPT.replace("-", "_"))
            m.datetime = Frozen(self.at)
            return m
        self.hook = Hook()
        self.hook.now = self.at.strftime("%Y-%m-%dT%H:%M:%S")
        return self.RUST(self.hook)

    def setUpImpl(self):
        pass

    def tearDownImpl(self):
        pass

    def _run(self, impl, body):
        """The body against one implementation, in a fresh folder: [the calls and answers, the files left behind]."""
        real_mkdtemp = tempfile.mkdtemp
        root = fresh_root()
        counter = [0]

        def mkdtemp(*a, **k):
            counter[0] += 1
            d = os.path.join(root, "t%d" % counter[0])
            os.makedirs(d)
            return d
        trace = []
        self.impl, self.hook = impl, None
        tempfile.mkdtemp = mkdtemp
        saved_env, saved_cwd = dict(os.environ), os.getcwd()
        try:
            self.m = Traced(self.make_module(impl), trace, root)
            self.setUpImpl()
            try:
                body()
            except AssertionError:
                # recording: what the original did up to here is its answer, whatever the body thinks of it (a body that
                # checks an answer changed on purpose); the port's run is held to the body's checks
                if impl != "python":
                    raise
        finally:
            tempfile.mkdtemp = real_mkdtemp
            try:
                self.tearDownImpl()
            finally:
                os.environ.clear()
                os.environ.update(saved_env)
                os.chdir(saved_cwd)
                if self.hook:
                    self.hook.close()
        seen = _plain([trace, snapshot(root)])
        shutil.rmtree(root, ignore_errors=True)
        return seen

    def both(self, body):
        self.at = AT
        if Run.mode == "record":  # the original alone: a recording is its answer, and the port is compared with it afterwards
            rust = ref = Run.current.reference(None, lambda: self._run("python", body))
        else:
            rust = self._run("rust", body)
            ref = Run.current.reference(rust, None)
        self.assertEqual(ref[0], rust[0], "the calls and answers differ")
        self.assertEqual(ref[1], rust[1], "the files left behind differ")


# ---- the differences on purpose in how `sarina` is started

SAID = "SARINA_SAID"
ROUTE = "SARINA_SPOKEN_ROUTE"
AGAIN = "SARINA_SAID_AGAIN"


def python_order(args):
    """The arguments the port gives `sarina chat` or `sarina resume`, checked and put in the order the Python gave them.

    The port ends the flags before what was said, so a question that starts with "-" is never read as a flag:
    `chat FLAGS -- QUESTION` and `resume FLAGS -- SESSION QUESTION`. The Python wrote `chat QUESTION FLAGS` and
    `resume SESSION QUESTION FLAGS`. An argument list of the port without that "--" in its place is an error."""
    n = 2 if args[0] == "resume" else 1
    if len(args) < n + 2 or args[-n - 1] != "--":
        raise AssertionError("the port did not end the flags before the question: %r" % (args,))
    return [args[0]] + args[-n:] + args[1:-n - 1]


def without_declared_difference(files, impl):
    """The differences on purpose between the port and the Python originals (which are frozen) in how `sarina` is started,
    checked and then taken out of a snapshot, so that everything else in it is still compared byte for byte.

    The port ends the flags with "--" before what was said: for `sarina chat` and `sarina resume` (python_order), and for
    `sarina vault-search --path VAULT -- QUESTION`. Each such call of the port must have it; the call is then written the
    Python's way.

    Since 2026-12-08 the port tells `sarina chat` and `sarina resume` what was said, in SARINA_SAID: their question argument
    also carries the notes looked up for it, and the core judges SARINA_CRYPTO=auto and SARINA_MATH=auto on what was said
    alone (docs/CONTRACTS.md, "The spoken-question programs"). On the fakes' log of every call (calls.log) this checks:

    - the Python never sets the variable, for any program;
    - the port sets it for a spoken turn's `sarina chat` and `sarina resume` (the calls given --tools) and for nothing
      else: not for a typed question, and not for route, vault-search, an add-on or any other program;
    - its value is the question the run asked `sarina route` just before (the same text), when the route was asked.

    Since 2026-12-11 the port also tells them what it decided that was about, in SARINA_SPOKEN_ROUTE (`chat` or
    `computer`; the core orders its system prompt by it). It is checked the same way: never set by the Python, set by the
    port on exactly the calls that get SARINA_SAID, and one of the two values.

    Since 2026-12-31 the port says so when it asks once more for the same words, in SARINA_SAID_AGAIN=1 (the core then runs
    no add-on's prefetch again): on the call for another joke after one told before, and on no other.

    Only those variables leave the log, and only on those calls: the rest of each line is written back as the fake wrote
    it."""
    out = []
    for f in files:
        if not f[0].endswith("calls.log") or f[1] in ("link", "special"):
            out.append(f)
            continue
        lines, routed = [], None
        for line in f[2].splitlines():
            c = json.loads(line)
            sub = c["args"][0] if c["prog"] == "sarina" and c["args"] else ""
            if sub == "route":
                routed = c["args"][-1]
            if impl == "rust" and sub in ("chat", "resume"):
                c["args"] = python_order(c["args"])
                line = json.dumps(c)
            if impl == "rust" and sub == "vault-search":
                if len(c["args"]) != 5 or c["args"][3] != "--":
                    raise AssertionError("the port did not end the flags before the question: %r" % (c["args"],))
                del c["args"][3]
                line = json.dumps(c)
            if impl == "rust" and sub in ("chat", "resume") and "--tools" in c["args"]:
                if SAID not in c["env"]:
                    raise AssertionError("the port did not set %s for a spoken turn: %r" % (SAID, c["args"][:2]))
                said = c["env"].pop(SAID)
                if routed is not None and said != routed:
                    raise AssertionError("%s is %r, but sarina route was asked %r" % (SAID, said, routed))
                kind = c["env"].pop(ROUTE, None)
                if kind not in ("chat", "computer"):
                    raise AssertionError("the port set %s to %r for a spoken turn: %r" % (ROUTE, kind, c["args"][:2]))
                again = c["env"].pop(AGAIN, None)
                retold = c["args"][1 if sub == "chat" else 2].startswith("You told that one before (")
                if again != ("1" if retold else None):
                    raise AssertionError("the port set %s to %r for a spoken turn: %r" % (AGAIN, again, c["args"][:3]))
                line = json.dumps(c)
            elif AGAIN in c["env"]:
                raise AssertionError("%s set by the %s program for %s %r" % (AGAIN, impl, c["prog"], c["args"][:1]))
            elif SAID in c["env"]:
                raise AssertionError("%s set by the %s program for %s %r" % (SAID, impl, c["prog"], c["args"][:1]))
            elif ROUTE in c["env"]:
                raise AssertionError("%s set by the %s program for %s %r" % (ROUTE, impl, c["prog"], c["args"][:1]))
            lines.append(line + "\n")
        out.append([f[0], f[1], "".join(lines)])
    return out


# What runs at the same time: a program started before others and read after them. Its line in the fakes' log may come
# before, between or after theirs, as the machine's load decides; each pair is (that program, what runs beside it).
CONCURRENT = (("sarina-tone", "sarina vault-search"),)   # ask.rs `companion`: the tone is read after the vault lookups


def _call_key(c):
    return c["prog"] + (" " + c["args"][0] if c["prog"] == "sarina" and c["args"] else "")


def concurrent_calls_in_order(files):
    """The fakes' log of calls (calls.log) in a snapshot, with the calls that run at the same time (CONCURRENT) in one
    order: in each run of lines that are all such a program or what runs beside it, the program's lines come first, each
    kind in its own order. Which lines there are, what each holds, and the order of every other line, are left as they
    were, so the run is still compared line for line; only where the order means nothing does it not count."""
    out = []
    for f in files:
        if not f[0].endswith("calls.log") or f[1] in ("link", "special"):
            out.append(f)
            continue
        lines = f[2].splitlines(keepends=True)
        keys = [_call_key(json.loads(line)) for line in lines]
        for first, beside in CONCURRENT:
            i = 0
            while i < len(lines):
                j = i
                while j < len(lines) and keys[j] in (first, beside):
                    j += 1
                if j > i:
                    run = sorted(range(i, j), key=lambda k: keys[k] != first)
                    lines[i:j], keys[i:j] = [lines[k] for k in run], [keys[k] for k in run]
                i = j + 1
        out.append([f[0], f[1], "".join(lines)])
    return out


# ---- programs, side by side

def write_exe(path, text):
    with open(path, "w") as f:
        f.write(text)
    os.chmod(path, 0o755)

def _listing(files):
    return {f[0]: f for f in files}


def run_both(name, args, env, setup=None, compare_stderr=False, stdin=None, timeout=60, cwd=None, inside=None, blank=None,
             blank_stderr=None):
    """Run the Rust port as `name` with `args` in a fresh folder made by setup(root) -> env additions (recording: and the
    Python original the same way); returns {"python": the original's (returncode, stdout, stderr, files) as recorded,
    "rust": the port's}, with the folder written as <D> and the clock's dates by name. `blank(files)` and
    `blank_stderr(text)` take out what differs from run to run for a reason the test knows (a process id in a file's name,
    seconds measured). A recording keeps what the run did to the files (those it made or changed, those it removed), not
    the files it starts from: the test makes those afresh for every run."""
    def run(impl):
        while True:
            now = datetime.datetime.now()
            day = now.date()
            root = fresh_root()
            e = dict(env)
            e.setdefault("TZ", "UTC")  # the harness names the clock's dates in UTC
            if setup:
                e.update(setup(root) or {})
            e = {k: v.replace("<D>", root) for k, v in e.items()}
            a = [x.replace("<D>", root) for x in args]
            cmd = program_cmd(impl, name) + a
            if inside:
                cmd = [x.replace("<D>", root) for x in inside] + cmd
            before = snapshot(root)
            r = subprocess.run(cmd, env=e, capture_output=True, timeout=timeout, input=stdin, cwd=(cwd or root).replace("<D>", root))
            after = concurrent_calls_in_order(without_declared_difference(snapshot(root), impl))
            shutil.rmtree(root, ignore_errors=True)
            if today() == day:
                break
        norm = lambda b: clock_by_name(b.replace(root.encode(), b"<D>").decode("utf-8", "replace"), day, now)
        err = norm(r.stderr) if compare_stderr else ""
        before, after = clock_by_name(before, day, now), clock_by_name(after, day, now)
        if blank:
            before, after = blank(before), blank(after)
        before, after = _listing(before), _listing(after)
        did = {"changed": [after[p] for p in sorted(after) if before.get(p) != after[p]], "removed": sorted(p for p in before if p not in after)}
        return _plain([r.returncode, norm(r.stdout), blank_stderr(err) if blank_stderr else err, did]), before

    def whole(result, before):
        files = {p: f for p, f in before.items() if p not in result[3]["removed"]}
        files.update(_listing(result[3]["changed"]))
        return (result[0], result[1], result[2], [files[p] for p in sorted(files)])

    if Run.mode == "record":  # the original alone: a recording is its answer, and the port is compared with it afterwards
        made = []
        ref = Run.current.reference(None, lambda: made.extend(run("python")) or made[0])
        before = made[1] if made else run("rust")[1]  # a deliberate change kept: the files the run starts from
        return {"python": whole(ref, before), "rust": whole(ref, before)}
    rust, before = run("rust")
    ref = Run.current.reference(rust, None)
    return {"python": whole(ref, before), "rust": whole(rust, before)}
