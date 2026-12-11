#!/usr/bin/env python3
"""The recorded referee: what the differentials share since the Go build's answers are kept in the tree
(docs/RUST_PORT.md "The recorded referee").

The Go core left the tree on 2026-11-26 and cannot change again, so its answer to every case was recorded once, with
`--record`, into testdata/parity-recorded/, and sarina-rs is compared with the recordings: no Go build is needed for
the comparison. Three things make a recording hold on any machine and any day:

- **One view for every run** (`enter_view`): a user, mount, network, host-name and process namespace of the run's
  own. The scratch folder is always /tmp/parity and the builds are /tmp/parity-bin/sarina-go and
  /tmp/parity-bin/sarina-rs, whatever their real paths; the user and group are 1000, the host is named `parity`;
  /home, /tmp, /run, /var, /opt, /srv, /mnt, /media, /root and /usr/local are empty folders of the run's own, the
  folders an installed Sarina or Heimdall has (/usr/share/sarina, /usr/lib/sarina, /etc/sarina, /etc/heimdall) are
  empty, and /etc/passwd, group, hosts, hostname, resolv.conf, nsswitch.conf and machine-id are made up. Only loopback
  exists, and /proc lists only the run's own processes (for the CLI differential: each case's own). So no path, name,
  address or running program of the machine can reach a recording, and nothing a case runs can reach a real service,
  socket or home. When the run's first process ends, the kernel ends everything the run started.
- **Fixed ports** for the scripted servers (nothing else lives in the namespace), and a port range of five digits for
  the ports the kernel picks.
- **The clock by name** (`clock_norm`): a date or time that comes from the clock is written as its distance from now
  ({DAY}, {DAY-1}, {T-600}), the version as {VERSION}. Every case runs with TZ=UTC unless it sets a zone itself.

A recording is one JSON file for a case (`Store`): what the script compares, after its normalising. Long texts that
repeat (a system prompt, a tool's definition) are kept once, in shared/, and named where they are used; a long JSON
text (a request's body, a session file) is kept as JSON when writing it again gives the same bytes. Reading a
recording back gives exactly the strings that were compared; `save` checks that. Nothing is written before the run's
end (`flush`), and then the shared texts first: a run cut short leaves the recordings as they were, never a recording
that names a text shared/ does not hold.

A deliberate change of an answer: `--regen CASE --why "ROW-1: why"` writes the case's recording again from sarina-rs,
with the reason in it (`changed`); `--list-changed` lists those. The diff of the recording is what is reviewed. A case
that answers as its recording says is left as it is (`regenerate`): it is no departure from the Go build.

This file is a library; the scripts beside it load it. It must never reach outside the view once it is entered.
"""

import ctypes
import datetime
import fcntl
import hashlib
import json
import os
import re
import shutil
import signal
import socket
import struct
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
ROOT = os.path.join(REPO, "testdata", "parity-recorded")

VIEW = "/tmp/parity"            # the scratch folder, as every case sees it
BIN = "/tmp/parity-bin"         # the builds, as every case sees them
REC = "/tmp/parity-recorded"    # the recordings, inside the view
ETC = "/tmp/parity-etc"         # the made-up /etc files
MODEL_PORT = 39001              # the scripted HTTP server (a model, Heimdall's API)
CONSOLE_PORT = 39002            # the scripted console (the CLI differential's LineServer)
BUSY_PORT = 39003               # a port something else holds (the service and GUI differentials)
EMPTIED = ["/tmp", "/home", "/run", "/var", "/opt", "/srv", "/mnt", "/media", "/root", "/usr/local",
           "/usr/share/sarina", "/usr/lib/sarina", "/etc/sarina", "/etc/heimdall"]
MADE_UP = {
    "/etc/passwd": "root:x:0:0::/root:/bin/sh\ntester:x:1000:1000::/nonexistent:/bin/sh\n",
    "/etc/group": "root:x:0:\ntester:x:1000:\n",
    "/etc/hosts": "127.0.0.1 localhost\n::1 localhost\n",
    "/etc/hostname": "parity\n",
    "/etc/resolv.conf": "nameserver 127.0.0.1\n",
    "/etc/nsswitch.conf": "passwd: files\ngroup: files\nhosts: files dns\n",
    "/etc/machine-id": "0" * 32 + "\n",
}

# one zone for the harness itself, from the start: the cases' dates are made before the view is entered
os.environ["TZ"] = "UTC"
time.tzset()

CLONE_NEWNS, CLONE_NEWUTS, CLONE_NEWUSER, CLONE_NEWNET = 0x00020000, 0x04000000, 0x10000000, 0x40000000
CLONE_NEWPID = 0x20000000
MS_BIND, MS_REC, MS_PRIVATE = 0x1000, 0x4000, 1 << 18
# a mount's options as mount(2) takes them (the new /proc must be mounted as the machine's own is)
MOUNT_FLAGS = {"ro": 1, "nosuid": 2, "nodev": 4, "noexec": 8, "noatime": 1 << 10, "nodiratime": 1 << 11, "relatime": 1 << 21,
               "strictatime": 1 << 24}
PR_SET_PDEATHSIG = 1


# ---- the view ------------------------------------------------------------------------------------------------------

def _mount(src, dst, fstype=None, flags=0, data=None):
    libc = ctypes.CDLL(None, use_errno=True)
    b = lambda x: x.encode() if isinstance(x, str) else x
    if libc.mount(b(src), b(dst), b(fstype), flags, b(data)) != 0:
        e = ctypes.get_errno()
        raise OSError(e, f"mount {src} on {dst}: {os.strerror(e)}")


def loopback_up():
    """Loopback brought up in a new network namespace, and the kernel's own port choices kept to five digits (a port's
    length is in a Content-Length or a file's size)."""
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    flags = struct.unpack_from("16sH", fcntl.ioctl(s, 0x8913, struct.pack("16sH22x", b"lo", 0)))[1]  # SIOCGIFFLAGS
    fcntl.ioctl(s, 0x8914, struct.pack("16sH22x", b"lo", flags | 1))  # SIOCSIFFLAGS: lo up
    s.close()
    with open("/proc/sys/net/ipv4/ip_local_port_range", "w") as f:
        f.write("40000 60999")


def tmpfs(path):
    _mount("tmpfs", path, "tmpfs", 0, "mode=755")


def proc_flags(mountinfo):
    """The mount(2) flags of the /proc mount in a /proc/self/mountinfo text (the last one mounted there). The kernel
    lets a user namespace mount a /proc of its own only with the options the one it can see has."""
    flags = MOUNT_FLAGS["nosuid"] | MOUNT_FLAGS["nodev"] | MOUNT_FLAGS["noexec"]
    for line in mountinfo.splitlines():
        f = line.split(" ")
        if len(f) > 5 and f[4] == "/proc":
            flags = 0
            for opt in f[5].split(","):
                flags |= MOUNT_FLAGS.get(opt, 0)
    return flags


def _first_process(dies_with_parent=False):
    """After unshare(CLONE_NEWPID): the work goes on in a child, the first process of the new process namespace (the
    caller's children are in it, the caller itself is not), and the caller only waits and ends as the child ended.
    When that first process ends the kernel kills everything left in its namespace, so a run leaves no process behind;
    `dies_with_parent`: it is killed when the waiting caller is (a run stopped from outside stops whole). What the
    caller has printed and not yet written goes on with the child; nothing is written here (a case's process holds a
    copy of the harness's unwritten lines, and they are the harness's to write)."""
    pid = os.fork()
    if pid == 0:
        if dies_with_parent:
            ctypes.CDLL(None, use_errno=True).prctl(PR_SET_PDEATHSIG, int(signal.SIGKILL), 0, 0, 0)
        return
    try:
        _, status = os.waitpid(pid, 0)
    except BaseException:  # stopped by the keyboard: the namespace's first process is killed, and with it the rest
        os.kill(pid, signal.SIGKILL)
        os._exit(130)
    code = os.waitstatus_to_exitcode(status)
    os._exit(code if code >= 0 else 128 - code)


def _own_proc():
    """A /proc of this process namespace over the machine's: a case sees no process of the machine (fleet-status looks
    for a running service there, and on my PC found the real one)."""
    with open("/proc/self/mountinfo") as f:
        flags = proc_flags(f.read())
    try:
        _mount("proc", "/proc", "proc", flags)
    except OSError as e:
        sys.exit(f"no /proc of the run's own ({e.strerror}): the differentials need one (a container that hides parts of "
                 "/proc does not allow it)")


def _empty_folders():
    for d in EMPTIED:
        if os.path.isdir(d) and not os.path.islink(d):
            tmpfs(d)
    for d in (VIEW, BIN, "/var/lib", "/var/tmp"):
        os.makedirs(d, exist_ok=True)
    os.chmod("/var/tmp", 0o1777)
    os.chmod("/tmp", 0o1777)


def _place(fds):
    """The builds (label -> an O_PATH descriptor) at their names in the view."""
    inside = {}
    for label, fd in fds.items():
        inside[label] = os.path.join(BIN, "sarina-" + label)
        with open(inside[label], "wb"):
            pass
        _mount("/proc/self/fd/%d" % fd, inside[label], None, MS_BIND)
        os.close(fd)
    return inside


def enter_view(builds, out=None, recordings=ROOT):
    """The run's own view of the machine (the module comment), entered once before any thread starts. `builds`: label
    ("go", "rs") -> the build's real path; returns label -> its path inside the view. `out`: a real folder to use as the
    scratch folder instead of an empty one in memory (to look at what a run left). The recordings' folder is at REC."""
    for mod in ("pty", "encodings.idna", "encodings.latin_1", "encodings.unicode_escape", "traceback"):
        __import__(mod)  # nothing is imported from a hidden folder later
    home = os.path.realpath(sys.base_prefix)
    for d in EMPTIED:
        if home == d or home.startswith(d + "/"):
            sys.exit(f"this Python lives in {home}, which the cases must not see ({d} is emptied for them): run the "
                     "differentials with the system's python3")
    uid, gid = os.getuid(), os.getgid()
    try:
        os.unshare(CLONE_NEWUSER | CLONE_NEWNS | CLONE_NEWUTS | CLONE_NEWNET | CLONE_NEWPID)
    except OSError as e:
        sys.exit(f"no user, mount, network and process namespaces here ({e.strerror}): the differentials need them (on "
                 "Ubuntu: sysctl kernel.apparmor_restrict_unprivileged_userns=0)")
    with open("/proc/self/setgroups", "w") as f:
        f.write("deny")
    with open("/proc/self/uid_map", "w") as f:
        f.write("1000 %d 1\n" % uid)
    with open("/proc/self/gid_map", "w") as f:
        f.write("1000 %d 1\n" % gid)
    # the real folders, held before they are hidden (a mount can only be made from this namespace's own mounts)
    fds = {}
    try:
        for label, path in builds.items():
            fds[label] = os.open(path, os.O_PATH)
        out_fd = os.open(out, os.O_PATH | os.O_DIRECTORY) if out else None
        os.makedirs(recordings, exist_ok=True)
        rec_fd = os.open(recordings, os.O_PATH | os.O_DIRECTORY)
    except OSError as e:
        sys.exit(f"{e.filename}: {e.strerror}")
    _first_process(dies_with_parent=True)
    socket.sethostname("parity")
    loopback_up()
    _mount("none", "/", None, MS_REC | MS_PRIVATE)
    _own_proc()
    _empty_folders()
    os.makedirs(REC)
    os.makedirs(ETC)
    if out_fd is not None:
        _mount("/proc/self/fd/%d" % out_fd, VIEW, None, MS_BIND)
        os.close(out_fd)
    _mount("/proc/self/fd/%d" % rec_fd, REC, None, MS_BIND)
    os.close(rec_fd)
    inside = _place(fds)
    for path, text in MADE_UP.items():
        if os.path.isfile(path):
            mine = os.path.join(ETC, os.path.basename(path))
            with open(mine, "w") as f:
                f.write(text)
            os.chmod(mine, 0o644)
            _mount(mine, path, None, MS_BIND)
    os.chdir(VIEW)
    return inside


def needs_test_hooks(rs):
    """Stops the run when `rs` (a path inside the view) was built without the `testhook` feature: the cases point
    Heimdall's lock and signed list at made-up files with SARINA_CONTAINED_PATH and SARINA_TRUST_DIR, which only such a
    build reads (rust/sarina/src/trust.rs). Asked with a lock of the run's own and a word that is no command: a build
    with the hooks stops at the lock (exit status 3), the build that is installed answers with the usage."""
    import subprocess
    lock = os.path.join(VIEW, ".hook-lock")
    with open(lock, "w") as f:
        f.write('{"reason":"the harness asks whether this build has the test hooks"}')
    try:
        code = subprocess.run([rs, "no-such-command"], env={"SARINA_CONTAINED_PATH": lock, "HOME": VIEW, "PATH": ""},
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60).returncode
    finally:
        os.unlink(lock)
    if code != 3:
        sys.exit("this sarina-rs was built without the test hooks (SARINA_CONTAINED_PATH and SARINA_TRUST_DIR do nothing in "
                 "it, as in the installed build): the differentials need\n"
                 "    (cd rust && cargo build --locked -p sarina --features testhook --bin sarina-rs)")


def case_namespace(mounts=None):
    """A case's own network, mount and process namespace inside the view (the CLI differential: a child process a
    case): only loopback, only the case's own processes in /proc (cases run at the same time do not see each other's),
    the emptied folders and the scratch folder empty again (nothing an earlier case left), and the case's own made-up
    folders over the machine's (`mounts`: the folders; those mounted are returned, for the caller to fill). A folder
    that is not there is made when it can be (under an emptied one). It returns in a child of the caller, the case's
    first process: the caller waits for it and ends as it ended."""
    os.unshare(CLONE_NEWNET | CLONE_NEWNS | CLONE_NEWPID)
    _first_process()
    fds = {n[len("sarina-"):]: os.open(os.path.join(BIN, n), os.O_PATH) for n in os.listdir(BIN)}
    out_fd = os.open(VIEW, os.O_PATH | os.O_DIRECTORY) if os.path.ismount(VIEW) else None  # a real scratch folder (--out)
    loopback_up()
    _mount("none", "/", None, MS_REC | MS_PRIVATE)
    _own_proc()
    _empty_folders()
    if out_fd is not None:
        _mount("/proc/self/fd/%d" % out_fd, VIEW, None, MS_BIND)
        os.close(out_fd)
    _place(fds)
    made = []
    for mnt in (mounts or {}):
        if not os.path.isdir(mnt):
            try:
                os.makedirs(mnt)
            except OSError:
                continue
        tmpfs(mnt)
        made.append(mnt)
    return made


def sweep():
    """What a scenario left in the emptied folders, removed (the service and GUI differentials: one view for the whole
    run). The scratch folder is the caller's to clear."""
    keep = {VIEW, BIN, REC, ETC, "/var/lib", "/var/tmp"}
    for d in EMPTIED + ["/var/lib", "/var/tmp"]:
        if not os.path.isdir(d) or os.path.islink(d):
            continue
        for n in os.listdir(d):
            p = os.path.join(d, n)
            if p in keep:
                continue
            if os.path.isdir(p) and not os.path.islink(p):
                shutil.rmtree(p, ignore_errors=True)
            else:
                try:
                    os.unlink(p)
                except OSError:
                    pass


# ---- the clock and the version, by name ----------------------------------------------------------------------------

with open(os.path.join(REPO, "VERSION")) as _f:
    VERSION = _f.read().strip()   # read here: the repository is out of sight once the view is entered


def utc_now():
    """The clock the harness reads (a test sets it)."""
    return datetime.datetime.now(datetime.timezone.utc)


WEEKDAYS = ("Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun")   # as both builds write them, whatever the locale


class Clock:
    """The run's clock: the times the cases are built from (`at`: named by their distance from the run's start), and
    the patterns that write a clock's date or time by name in what is compared (`norm`)."""

    def __init__(self):
        self.now = utc_now().replace(microsecond=0)
        self.named = {}

    def settle(self, minutes, after=0):
        """Called before the cases are built: a run that could cross midnight UTC within `minutes` waits for it first
        (the cases' dates are made once, at the start, and the builds read the clock themselves). A run whose cases
        write files dated up to `after` seconds before now, to be today's, also waits while midnight is less than that
        far behind (a file dated 100 s back at 00:00:30 is yesterday's)."""
        while True:
            t = utc_now()
            since = t.hour * 3600 + t.minute * 60 + t.second
            left = 86400 - since
            if left <= minutes * 60:
                print(f"midnight UTC is {left} s away and the run could cross it: waiting until it has passed", flush=True)
                time.sleep(left + 2)
            elif since < after:
                print(f"midnight UTC was {since} s ago and the cases date files up to {after} s back: waiting until they "
                      "are today's", flush=True)
                time.sleep(after - since + 2)
            else:
                break
        self.__init__()

    def at(self, **delta):
        """The run's start moved by `delta` (timedelta's arguments), in UTC; where its date and time appear in what is
        compared they are written by name: {T-600} is ten minutes before the start."""
        t = self.now + datetime.timedelta(**delta)
        secs = int((t - self.now).total_seconds())
        self.named[t] = "T%+d" % secs if secs else "T"
        return t

    def norm(self, utc_offset=0, days=(-1, 0, 1)):
        """The patterns for a case whose zone is `utc_offset` hours from UTC: the named times in the layouts the cases
        write them in, the dates the case can show for a reason of its own (`days`: how many days from today, in that
        zone; today and the days beside it unless the case says more), and the version."""
        out = []
        for t, name in sorted(self.named.items(), key=lambda kv: kv[1]):
            d, hms, hm = t.strftime("%Y-%m-%d"), t.strftime("%H:%M:%S"), t.strftime("%H:%M")
            out += [(re.escape(d + "T" + hms), "{%s}" % name), (re.escape(d + "   " + hms), "{%s:3 spaces}" % name),
                    (re.escape(d + " " + hms), "{%s:space}" % name), (re.escape(d + " " + hm) + r"(?![:0-9])", "{%s:minute}" % name)]
        for t, name in sorted(self.named.items(), key=lambda kv: kv[1]):
            if (t.date() - self.now.date()).days not in days:  # a named time's day alone (the case's own days follow)
                out.append((r"(?<![0-9])" + re.escape(t.strftime("%Y-%m-%d")) + r"(?![0-9])", "{%s:day}" % name))
        here = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(hours=utc_offset)
        for with_weekday in (True, False):  # "Wed 2026-01-07" is "{DAY:weekday} {DAY}": only the right weekday is named
            for off in sorted(days):
                t = here + datetime.timedelta(days=off)
                day, name = t.strftime("%Y-%m-%d"), "DAY%+d" % off if off else "DAY"
                if with_weekday:
                    out.append((r"\b" + WEEKDAYS[t.weekday()] + " " + re.escape(day) + r"(?![0-9])", "{%s:weekday} {%s}" % (name, name)))
                else:
                    out.append((r"(?<![0-9])" + re.escape(day) + r"(?![0-9])", "{%s}" % name))
        out.append((r"(?<![0-9.])" + re.escape(VERSION) + r"(?![0-9.])", "{VERSION}"))
        return out


# ---- a recording's text --------------------------------------------------------------------------------------------

LONG = 300   # a text this long is kept once in shared/ and named where it is used
MARKS = ("@json", "@lines", "@shared", "@pre")
# a session file's blocks that are the same in most cases: kept once (shared/json.json), named where they are used
BLOCKS = ("model_config", "runtime_config", "system_prompt_parts", "user_context")


STYLES = ("go", "go-indent", "go-plain", "go-indent-plain", "python", "python-indent")


def _go_json(obj, style):
    """A JSON value written as the named writer does: Go's encoder (compact or indented by two, `<`, `>`, `&` and the
    line separators escaped, or not: "plain"), or Python's json.dumps (what the scripts' made-up files and the tools'
    results are written with)."""
    if style == "python":
        return json.dumps(obj)
    if style == "python-indent":
        return json.dumps(obj, indent=2)
    if style.startswith("go-indent"):
        text = json.dumps(obj, indent=2, separators=(",", ": "), ensure_ascii=False)
    else:
        text = json.dumps(obj, separators=(",", ":"), ensure_ascii=False)
    if style.endswith("-plain"):
        return text
    return (text.replace("<", "\\u003c").replace(">", "\\u003e").replace("&", "\\u0026")
            .replace("\u2028", "\\u2028").replace("\u2029", "\\u2029"))


def pretty(v, depth=0, lead=0, width=200):
    """JSON a diff reads well: a value that fits on the line stays on it, a longer list or object gets a line for each
    of its members (`depth`: the indent, `lead`: the width of the key before it)."""
    flat = json.dumps(v, ensure_ascii=False, separators=(", ", ": "))
    if not isinstance(v, (dict, list)) or not v or depth + lead + len(flat) <= width:
        return flat
    pad = " " * (depth + 1)
    if isinstance(v, dict):
        keys = [json.dumps(k, ensure_ascii=False) + ": " for k in v]
        rows = [pad + k + pretty(x, depth + 1, len(k), width) for k, x in zip(keys, v.values())]
        return "{\n" + ",\n".join(rows) + "\n" + " " * depth + "}"
    return "[\n" + ",\n".join(pad + pretty(x, depth + 1, 0, width) for x in v) + "\n" + " " * depth + "]"


def _has_mark(obj):
    if isinstance(obj, dict):
        return any(k in MARKS for k in obj) or any(_has_mark(v) for v in obj.values())
    if isinstance(obj, list):
        return any(_has_mark(v) for v in obj)
    return False


class Store:
    """The recordings of one script (testdata/parity-recorded/NAME/, a file a case) and the shared texts beside them
    (testdata/parity-recorded/shared/). Used inside the view, where the folder is at REC."""

    def __init__(self, script, root=REC):
        self.root, self.dir = root, os.path.join(root, script)
        self.shared_dir = os.path.join(root, "shared")
        self.shared = {"text": {}, "tool": {}, "tools": {}, "json": {}}
        self.pending = {}  # path -> the recording to write there, at flush
        for kind in self.shared:
            p = os.path.join(self.shared_dir, kind + ".json")
            if os.path.exists(p):
                with open(p, encoding="utf-8") as f:
                    self.shared[kind] = json.load(f)

    # -- encoding: a compared value -> what is written
    def _share(self, kind, key, value):
        # the key is a part of the value's hash: the same key for another value would change every recording naming it
        if self.shared[kind].setdefault(key, value) != value:
            sys.exit(f"two shared {kind} values have the name {key}: give the names in recorded.py more of the hash")
        return {"@shared": f"{kind}:{key}"}

    def _text(self, s):
        """A text of its own (never inside a JSON text kept as JSON)."""
        if len(s) < 80:
            return s
        m = re.match(r"file [0-7]+ [0-9a-f]+ |HTTP/1\.[01] [^\r\n]*\r\n(?:[^\r\n]+\r\n)*\r\n", s)
        if m and m.end() < len(s):
            return {"@pre": self._lines(m.group(0)), "@text": self._text(s[m.end():])}
        j = self._json(s)
        if j is not None:
            return j
        if len(s) >= LONG:
            return self._share("text", hashlib.sha256(s.encode("utf-8", "surrogatepass")).hexdigest()[:16], s.split("\n"))
        return self._lines(s)

    @staticmethod
    def _lines(s):
        return {"@lines": s.split("\n")} if "\n" in s.rstrip("\n") else s

    def _json(self, s):
        if len(s) < LONG or s[:1] not in "{[":
            return None
        tail = "\n" if s.endswith("\n") else ""
        try:
            obj = json.loads(s)
        except ValueError:
            return None
        if _has_mark(obj):
            return None
        for style in STYLES:
            if _go_json(obj, style) + tail == s:
                out = {"@json": self._inside(obj, top=True)}
                if style != "go" or tail:
                    out["@style"] = style + ("+newline" if tail else "")
                return out
        return None

    def _inside(self, obj, top=False):
        """A JSON value kept as JSON: its long texts and a request's tool definitions named, the rest as it is."""
        if isinstance(obj, dict):
            out = {}
            for k, v in obj.items():
                if top and k == "tools" and isinstance(v, list) and v and all(
                        isinstance(t, dict) and isinstance(t.get("function"), dict) and isinstance(t["function"].get("name"), str)
                        for t in v):
                    # each definition once (tool.json), and the list of them once (tools.json): a request names its list
                    names = ["%s@%s" % (t["function"]["name"],
                                        hashlib.sha256(_go_json(t, "go").encode("utf-8", "surrogatepass")).hexdigest()[:8]) for t in v]
                    for n, t in zip(names, v):
                        self._share("tool", n, t)
                    out[k] = self._share("tools", hashlib.sha256("\n".join(names).encode("utf-8", "surrogatepass")).hexdigest()[:8], names)
                elif top and k in BLOCKS and isinstance(v, (dict, list)) and len(_go_json(v, "go-plain")) >= LONG:
                    inner = self._inside(v)
                    name = hashlib.sha256(_go_json(inner, "go-plain").encode("utf-8", "surrogatepass")).hexdigest()[:8]
                    out[k] = self._share("json", f"{k}@{name}", inner)
                else:
                    out[k] = self._inside(v)
            return out
        if isinstance(obj, list):
            return [self._inside(v) for v in obj]
        if isinstance(obj, str) and len(obj) >= LONG:
            return self._share("text", hashlib.sha256(obj.encode("utf-8", "surrogatepass")).hexdigest()[:16], obj.split("\n"))
        return obj

    def encode(self, v):
        if isinstance(v, dict):
            return {k: self.encode(x) for k, x in v.items()}
        if isinstance(v, list):
            return [self.encode(x) for x in v]
        if isinstance(v, str):
            return self._text(v)
        return v

    # -- decoding: what is written -> the compared value
    def _shared(self, ref, where):
        kind, _, key = ref.partition(":")
        try:
            return self.shared[kind][key]
        except KeyError:
            sys.exit(f"{where}: names the shared {kind} {key}, which shared/{kind}.json does not hold")

    def _outside(self, obj, where):
        if isinstance(obj, dict):
            if set(obj) == {"@shared"}:
                v = self._shared(obj["@shared"], where)
                if obj["@shared"].startswith("tools:"):
                    return [self._shared("tool:" + n, where) for n in v]
                if obj["@shared"].startswith("json:"):
                    return self._outside(v, where)
                return "\n".join(v) if obj["@shared"].startswith("text:") else v
            return {k: self._outside(v, where) for k, v in obj.items()}
        if isinstance(obj, list):
            return [self._outside(v, where) for v in obj]
        return obj

    def decode(self, v, where=""):
        if isinstance(v, dict):
            if "@lines" in v:
                return "\n".join(v["@lines"])
            if "@shared" in v:
                return "\n".join(self._shared(v["@shared"], where))
            if "@pre" in v:
                return self.decode(v["@pre"], where) + self.decode(v["@text"], where)
            if "@json" in v:
                style, _, nl = v.get("@style", "go").partition("+")
                return _go_json(self._outside(v["@json"], where), style) + ("\n" if nl else "")
            return {k: self.decode(x, where) for k, x in v.items()}
        if isinstance(v, list):
            return [self.decode(x, where) for x in v]
        return v

    # -- the files
    @staticmethod
    def slug(name):
        s = re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-")[:70].strip("-")
        return s or "case"

    def paths(self, cases):
        """Each case's file: (group, name) pairs in the script's order -> name -> path. Two names that read alike as a
        file name (or a long one, cut) get a few digits of the name's hash."""
        seen, out = {}, {}
        for group, name in cases:
            seen.setdefault((group, self.slug(name)), []).append(name)
        for (group, slug), names in seen.items():
            for name in names:
                tag = ""
                if len(names) > 1 or slug != re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-"):
                    tag = "." + hashlib.sha256(name.encode("utf-8", "surrogatepass")).hexdigest()[:6]
                if name in out:
                    sys.exit(f"two cases are named {name!r}: a recording is kept by the case's name")
                out[name] = os.path.join(self.dir, group, slug + tag + ".json") if group else os.path.join(self.dir, slug + tag + ".json")
        return out

    @staticmethod
    def _write(path, doc):
        try:
            data = (pretty(doc) + "\n").encode("utf-8")
        except UnicodeEncodeError:  # half of a surrogate pair in a text: written as an escape
            data = (json.dumps(doc, indent=1, ensure_ascii=True) + "\n").encode("ascii")
        os.makedirs(os.path.dirname(path), exist_ok=True)
        try:
            with open(path, "rb") as f:
                if f.read() == data:
                    return
        except OSError:
            pass
        with open(path + ".new", "wb") as f:
            f.write(data)
        os.replace(path + ".new", path)

    def load(self, path):
        """A case's recording: {"case", "from", "changed"?, "result"} with the result as it was compared; None when
        there is none."""
        try:
            with open(path, encoding="utf-8") as f:
                doc = json.load(f)
        except FileNotFoundError:
            return None
        except ValueError as e:
            sys.exit(f"{self.shown(path)}: not JSON ({e})")
        doc["result"] = self.decode(doc["result"], self.shown(path))
        return doc

    def save(self, path, name, result, source, changed=None):
        doc = {"case": name, "from": source}
        if changed:
            doc["changed"] = changed
        doc["result"] = self.encode(result)
        if self.decode(doc["result"], path) != result:
            sys.exit(f"{name}: the recording does not read back as the result that was compared (a fault of recorded.py)")
        self.pending[path] = doc

    def flush(self):
        """What the run saved, written: the shared texts with the new ones first, then the recordings that name them,
        then the shared texts again without those no recording names any more. Cut short at any point, the folder
        still reads: every recording's texts are in shared/."""
        if self.pending:
            for kind, table in self.shared.items():
                if table or os.path.exists(os.path.join(self.shared_dir, kind + ".json")):
                    self._write(os.path.join(self.shared_dir, kind + ".json"), {k: table[k] for k in sorted(table)})
            for path, doc in self.pending.items():
                self._write(path, doc)
            self.pending = {}
        used = {kind: set() for kind in self.shared}
        for root, _, names in os.walk(self.root):
            if os.path.abspath(root) == os.path.abspath(self.shared_dir):
                continue
            for n in names:
                if n.endswith(".json"):
                    with open(os.path.join(root, n), encoding="utf-8") as f:
                        for kind, key in re.findall(r'"@shared": "(text|tools|json):((?:[^"\\]|\\.)*)"', f.read()):
                            used[kind].add(json.loads('"' + key + '"'))
        for key in used["tools"]:
            used["tool"].update(self.shared["tools"].get(key, ()))
        for key in used["json"]:  # a shared block names its own long texts
            for ref in re.findall(r'"@shared": "text:([0-9a-f]+)"', json.dumps(self.shared["json"].get(key))):
                used["text"].add(ref)
        for kind, table in self.shared.items():
            kept = {k: table[k] for k in sorted(table) if k in used[kind]}
            if kept or os.path.exists(os.path.join(self.shared_dir, kind + ".json")):
                self._write(os.path.join(self.shared_dir, kind + ".json"), kept)

    def shown(self, path):
        """A recording's path as the reader knows it (in the repository, not in the view)."""
        return os.path.join("testdata/parity-recorded", os.path.relpath(path, self.root))

    def existing(self):
        out = []
        for root, _, names in os.walk(self.dir):
            out += [os.path.join(root, n) for n in names if n.endswith(".json")]
        return sorted(out)


def files_delta(before, after):
    """What a command did to the made-up files: the entries it made or changed and those it removed. A recording keeps
    this, not the files the case starts from (those are the case's own and are made afresh for every run)."""
    return {"changed": {p: v for p, v in sorted(after.items()) if before.get(p) != v},
            "removed": sorted(p for p in before if p not in after)}


def files_apply(before, delta):
    """The files a run must leave: this run's starting files with a recording's changes."""
    out = {p: v for p, v in before.items() if p not in delta["removed"]}
    out.update(delta["changed"])
    return out


# ---- the modes every differential has ------------------------------------------------------------------------------

def add_arguments(ap, unit="case"):
    ap.add_argument("--rs", help="sarina-rs: compared with the recordings (or with --go's answers)")
    ap.add_argument("--go", help="the Go build (sh rust/parity/go-sarina.sh OUT): compared live with --rs, or recorded with --record")
    ap.add_argument("--record", action="store_true", help=f"write every {unit}'s recording from the Go build (--go)")
    ap.add_argument("--regen", action="append", default=[], metavar="NAME",
                    help=f"write this {unit}'s recording again from sarina-rs, a deliberate change (repeatable; needs --why)")
    ap.add_argument("--why", help='the reason of a --regen, kept in the recording: "ROW-1: what changed and why"')
    ap.add_argument("--recordings", metavar="DIR", help="the recordings' folder, when it is not testdata/parity-recorded (to record "
                    "a second time and compare the two folders)")
    ap.add_argument("--list-changed", action="store_true", help="list the recordings regenerated from sarina-rs, with their reasons")


def mode(o, script):
    """The run's mode from its arguments: "list", "record", "regen", "live" (Go and sarina-rs side by side) or
    "recorded" (sarina-rs against the recordings)."""
    if o.list_changed:
        return "list"
    if o.record:
        if not o.go or o.regen:
            sys.exit("--record needs --go (the Go build of rust/parity/go-sarina.sh) and no --regen")
        return "record"
    if o.regen:
        if not o.rs or o.go or not re.match(r"[A-Z]+-\d+: \S", o.why or ""):
            sys.exit('--regen needs --rs, no --go, and --why "ROW-1: what changed and why" (the backlog row first)')
        return "regen"
    if not o.rs:
        sys.exit(f"usage: {script} --rs SARINA_RS [--go GO_SARINA] | --record --go GO_SARINA | --regen NAME --why TEXT --rs SARINA_RS | --list-changed")
    return "live" if o.go else "recorded"


def list_changed(script, intended=()):
    """The deliberate departures from the Go build: the recordings regenerated from sarina-rs (their reasons), and the
    cases whose answer is written in the script (`intended`)."""
    n = 0
    base = os.path.join(ROOT, script)
    for root, dirs, names in os.walk(base):
        dirs.sort()
        for name in sorted(names):
            if name.endswith(".json"):
                with open(os.path.join(root, name), encoding="utf-8") as f:
                    doc = json.load(f)
                if doc.get("changed"):
                    n += 1
                    print(f"changed   {doc['case']}: {doc['changed']}")
    for name in intended:
        print(f"intended  {name}: the answer is written in the case")
    print(f"{script}: {n} recordings regenerated from sarina-rs, {len(intended)} answers written in the script")


def regenerate(store, path, name, old, r, keys, why):
    """A case's recording written again from sarina-rs's result `r` (its starting files under "before"), with the
    reason; `old`: the recording as it was (its files already the whole listing), or None. Returns the keys that
    changed. None changed: the recording is left as it is, because a recording marked `changed` that holds the answer
    it held before would be listed as a departure from the Go build that is none."""
    was = [k for k in keys if not old or old["result"].get(k) != r[k]]
    if was:
        store.save(path, name, dict({k: r[k] for k in keys}, files=files_delta(r["before"], r["files"])), "sarina-rs", why)
    return was


def first_difference(a, b, ref, lo=300, hi=600):
    """Where the reference's value (`a`, called `ref`) and sarina-rs's (`b`) part, for a person to read: the text around
    the first character that differs; for two listings (the files, by path) the entries only one side has and the
    first entry both have that differs."""
    if isinstance(a, dict) and isinstance(b, dict):
        rows = []
        for who, only in ((ref, [k for k in a if k not in b]), ("rs", [k for k in b if k not in a])):
            if only:
                rows.append(f"only {who} has: " + ", ".join(sorted(only)[:6]) + (f" and {len(only) - 6} more" if len(only) > 6 else ""))
        both = sorted(k for k in a if k in b and a[k] != b[k])
        if both:
            rows.append(f"{len(both)} differ, the first is {both[0]} " + first_difference(a[both[0]], b[both[0]], ref, lo, hi))
        return "(%d entries in %s, %d in rs):\n    " % (len(a), ref, len(b)) + "\n    ".join(rows)
    a_, b_ = json.dumps(a, ensure_ascii=False), json.dumps(b, ensure_ascii=False)
    i = next((j for j in range(min(len(a_), len(b_))) if a_[j] != b_[j]), min(len(a_), len(b_)))
    s = max(0, i - lo)
    return f"(first difference at {i}):\n    {ref}: ...{a_[s:i + hi]}\n    rs: ...{b_[s:i + hi]}"


def drive(script, mode, o, every, selected, keys, run, unit="scenario"):
    """The loop of the service and GUI differentials (the CLI differential has its own: its cases run in namespaces of
    their own and may be refusals written in the script). `every`: all the script's scenarios, `selected`: those of this
    run, `run(label, scenario)`: one build's result for a scenario, with the starting files under "before". Returns the
    number of scenarios that differ."""
    store = Store(script)
    paths = store.paths([(None, u["name"]) for u in every])
    if mode == "regen":
        unknown = [n for n in o.regen if n not in paths]
        if unknown:
            sys.exit(f"--regen: no {unit} named {unknown[0]!r} (the whole name, as --show prints it)")
        selected = [u for u in every if u["name"] in o.regen]

    def pack(res):
        return dict({k: res[k] for k in keys}, files=files_delta(res["before"], res["files"]))

    bad = kept = 0
    for u in selected:
        name, path = u["name"], paths[u["name"]]
        old = store.load(path)
        changed = bool(old and old.get("changed"))
        if mode == "record":
            if changed:
                kept += 1  # a deliberate change stays until its file is deleted
                continue
            store.save(path, name, pack(run("go", u)), "go")
            continue
        go = run("go", u) if mode == "live" else None
        r = run("rs", u)
        if old:
            old["result"]["files"] = files_apply(r["before"], old["result"]["files"])
        if mode == "regen":
            was = regenerate(store, path, name, old, r, keys, o.why)
            if was:
                print(f"regenerated {name}: {', '.join(was)} changed ({store.shown(path)})")
            else:
                bad += 1
                print(f"NOT REGENERATED {name}: sarina-rs gives the answer its recording holds ({store.shown(path)} is left as it is)")
            continue
        if mode == "live" and not changed:
            g, ref = go, "go"
        elif old is None:
            bad += 1
            print(f"NO RECORDING {name}: {store.shown(path)} is missing (--record with the Go build, or --regen for a deliberate change)")
            continue
        else:
            g, ref = old["result"], "recorded"
            if mode == "live" and all(go[k] == g[k] for k in keys):
                print(f"NOT A DIFFERENCE {name}: Go gives the answer its recording was regenerated to ({old['changed']})")
                bad += 1
        diffs = [k for k in keys if g[k] != r[k]]
        if o.show:
            print(f"== {name} ({ref}): {json.dumps({k: g[k] for k in keys}, indent=1, ensure_ascii=False)}")
            if diffs:
                print(f"== rs {name}: {json.dumps({k: r[k] for k in keys}, indent=1, ensure_ascii=False)}")
        if diffs:
            bad += 1
            print(f"DIFF {name}")
            for k in diffs:
                if k == "responses":
                    for i, (x, y) in enumerate(zip(g[k], r[k])):
                        if x != y:
                            print(f"  step {i} {first_difference(x, y, ref, 400, 700)}")
                    if len(g[k]) != len(r[k]):
                        print(f"  {len(g[k])} steps against {len(r[k])}")
                    continue
                print(f"  {k} {first_difference(g[k], r[k], ref)}")
            if ref == "recorded":
                print(f"  the recording: {store.shown(path)}" + (f" (regenerated: {old['changed']})" if changed else ""))
        sys.stdout.flush()
    if mode in ("record", "regen"):
        if mode == "record" and len(selected) == len(every):
            mine = set(paths.values())
            for p in store.existing():
                if p not in mine:
                    os.unlink(p)  # a scenario that is no more
        store.flush()
        if mode == "record":
            print(f"{len(selected) - kept} {unit}s recorded from the Go build" + (f"; {kept} regenerated from sarina-rs left as they are" if kept else ""))
        sys.exit(1 if bad else 0)
    if mode == "recorded" and len(selected) == len(every):
        mine = set(paths.values())
        for p in store.existing():
            if p not in mine:
                bad += 1
                print(f"STRAY RECORDING {store.shown(p)}: no {unit} has this name any more (delete it)")
    return bad
