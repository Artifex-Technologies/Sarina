#!/usr/bin/env python3
"""The build that is installed has no test hooks: SARINA_CONTAINED_PATH and SARINA_TRUST_DIR, which point Heimdall's
containment lock and signed list of behaviour files at made-up files for the tests and the differentials, do nothing
in a sarina-rs built without the `testhook` feature (rust/sarina/src/trust.rs), and their names are not in the program.

    (cd rust && cargo build --locked --bin sarina-rs)                  # no feature: what the package builds, in debug
    python3 -I rust/parity/shipped-build.py --rs rust/target/debug/sarina-rs
    python3 -I rust/parity/shipped-build.py --rs BUILD --hooked        # the opposite, for a build with the feature

The checks run in the differentials' own view of the machine (recorded.py's `enter_view`): /etc/heimdall, /home and
/tmp are empty there, so the answers do not depend on this computer's own lock or list, and nothing of it is touched.

1. Neither name is in the program's bytes.
2. A lock named by SARINA_CONTAINED_PATH does not stop a command: with it and without it the answer is the same, and
   it is not the contained answer (exit status 3).
3. A trust folder named by SARINA_TRUST_DIR, in enforce mode with no signed list, refuses nothing: `sarina mcp list`
   shows the made-up home's unsigned server with it exactly as without it.

With `--hooked` each check must come out the other way: that is the proof that the checks can fail.

And what every build must do, hooks or none, where this computer has a folder /etc/heimdall (in the view it is an empty
one of the run's own, so the lock and the list written there are made up; without the folder the two are left out and
the run says so, or fails with `--heimdall`):

4. Heimdall's own lock, /etc/heimdall/contained, stops a command (exit status 3, with the lock's reason).
5. Heimdall's own trust folder in enforce mode with no signed list keeps the unsigned server out of `sarina mcp list`.
"""

import argparse
import importlib.util
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("recorded", os.path.join(HERE, "recorded.py"))
rec = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rec)

NAMES = (b"SARINA_CONTAINED_PATH", b"SARINA_TRUST_DIR")


def main():
    ap = argparse.ArgumentParser(description="the installed build has no test hooks")
    ap.add_argument("--rs", required=True, help="the sarina-rs to look at")
    ap.add_argument("--hooked", action="store_true", help="the build has the testhook feature: every check must come out the other way")
    ap.add_argument("--heimdall", action="store_true", help="checks 4 and 5 must run: fail when there is no /etc/heimdall to stand in for")
    o = ap.parse_args()
    rs = rec.enter_view({"rs": os.path.abspath(o.rs)})["rs"]
    work = rec.VIEW
    home = os.path.join(work, "home")
    os.makedirs(os.path.join(home, ".sarina"))
    with open(os.path.join(home, ".sarina", "mcp.json"), "w") as f:
        json.dump({"mcpServers": {"made-up": {"command": "/nonexistent/server"}}}, f)
    lock = os.path.join(work, "lock")
    with open(lock, "w") as f:
        f.write('{"reason":"a made-up lock"}')
    trust = os.path.join(work, "trust")
    os.makedirs(trust)
    with open(os.path.join(trust, "mode"), "w") as f:
        f.write("enforce\n")

    def run(args, **more):
        env = {"HOME": home, "PATH": "", "TZ": "UTC", "LANG": "C.UTF-8", **more}
        r = subprocess.run([rs] + args, env=env, cwd=work, stdin=subprocess.DEVNULL, capture_output=True, timeout=120)
        return r.returncode, r.stdout, r.stderr

    with open(rs, "rb") as f:
        program = f.read()
    results = []

    def check(what, plain, shown):
        ok = plain != o.hooked
        results.append(ok)
        print(("ok    " if ok else "FAILED") + " " + ("the opposite of: " if o.hooked else "") + what + ("" if ok else "\n       " + shown))

    present = [n.decode() for n in NAMES if n in program]
    check("neither variable's name is in the program", not present, "in the program: " + ", ".join(present) if present else "neither is")
    base, with_lock = run(["limbo-profiles"]), run(["limbo-profiles"], SARINA_CONTAINED_PATH=lock)
    check("a lock named by SARINA_CONTAINED_PATH stops nothing", with_lock == base and with_lock[0] != 3,
          f"without: {base!r}\n       with:    {with_lock!r}")
    base, with_trust = run(["mcp", "list"]), run(["mcp", "list"], SARINA_TRUST_DIR=trust)
    check("a folder named by SARINA_TRUST_DIR refuses nothing", with_trust == base and b"made-up" in base[1] + base[2]
          and b"signed list" not in with_trust[1] + with_trust[2], f"without: {base!r}\n       with:    {with_trust!r}")
    # Heimdall's own files, which every build reads when no variable names others
    if os.path.isdir("/etc/heimdall"):
        def always(what, ok, shown):
            results.append(ok)
            print(("ok    " if ok else "FAILED") + " " + what + ("" if ok else "\n       " + shown))

        with open("/etc/heimdall/contained", "w") as f:
            f.write('{"reason":"the real lock\'s place"}')
        got = run(["limbo-profiles"])
        os.unlink("/etc/heimdall/contained")
        always("Heimdall's own lock stops a command", got[0] == 3 and got[1] == b"" and b"the real lock's place" in got[2], repr(got))
        os.makedirs("/etc/heimdall/trust")
        with open("/etc/heimdall/trust/mode", "w") as f:
            f.write("enforce\n")
        got = run(["mcp", "list"])
        always("Heimdall's own trust folder in enforce mode keeps an unsigned server out",
               b"signed list" in got[1] + got[2] and b"/nonexistent/server" not in got[1] + got[2], repr(got))
    else:
        print(("FAILED" if o.heimdall else "left out") + ": Heimdall's own lock and trust folder (no /etc/heimdall on this computer to stand in for)")
        results.append(not o.heimdall)
    kind = "a build with the test hooks" if o.hooked else "the build that is installed"
    if all(results):
        print(f"{kind}: {len(results)} checks, as expected")
        return 0
    print(f"{kind}: NOT as expected")
    return 1


if __name__ == "__main__":
    sys.exit(main())
