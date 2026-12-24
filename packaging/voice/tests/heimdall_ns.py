"""Run a command in its own network namespace (started by `unshare -rn`) with a stand-in for Heimdall's API on 127.0.0.1:8930,
so the check-up (which asks that fixed address) never reaches the real Heimdall.

  unshare -rn python3 heimdall_ns.py AUDIT.json QUARANTINE.json LOG -- COMMAND...

A missing answer file is a 404. Each request's method, path and body is written to LOG. The exit status is the command's."""
import http.server
import json
import re
import shutil
import subprocess
import sys
import threading


def stand_in(log, audit=None, quarantine=None, taken=200):
    """The stand-in, started. A request to release a held file is answered with `taken` when it has the form the real Heimdall
    asks for (its docs/CONTRACTS.md, "Asking for a release"), else with 400."""
    class Heimdall(http.server.BaseHTTPRequestHandler):
        def answer(self, status, data=b""):
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            with open(log, "a") as f:
                f.write("GET %s\n" % self.path)
            path = {"/v1/audit": audit, "/v1/quarantine": quarantine}.get(self.path)
            try:
                with open(path, "rb") as f:
                    self.answer(200, f.read())
            except (OSError, TypeError):
                self.answer(404)

        def do_POST(self):
            body = self.rfile.read(int(self.headers["Content-Length"])).decode()
            with open(log, "a") as f:
                f.write("POST %s %s\n" % (self.path, body))
            asked = json.loads(body)
            if self.path != "/v1/quarantine/requests":
                return self.answer(404)
            good = (sorted(asked) == ["release_if_proven", "why"] and re.fullmatch("[0-9a-f]{64}", asked["release_if_proven"])
                    and len(asked["why"].encode()) <= 1000 and not re.search(r"[\x00-\x1f\x7f-\x9f]", asked["why"]))
            self.answer(taken if good else 400, b'{"status":"pending"}')

        def log_message(self, *a):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 8930), Heimdall)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


if __name__ == "__main__":
    audit, quarantine, log = sys.argv[1:4]
    cmd = sys.argv[sys.argv.index("--") + 1:]
    subprocess.run([shutil.which("ip", path="/usr/bin:/bin:/usr/sbin:/sbin") or "ip", "link", "set", "lo", "up"], check=True)
    server = stand_in(log, audit, quarantine)
    r = subprocess.run(cmd)
    server.shutdown()
    sys.exit(r.returncode if r.returncode >= 0 else 128 - r.returncode)
