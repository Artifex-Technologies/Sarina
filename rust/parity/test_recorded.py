#!/usr/bin/env python3
"""recorded.py's own tests: what a recording is written as reads back as exactly the strings that were compared, the
clock's names, the file names, the modes' arguments. They touch no build and no namespace.

    python3 -I rust/parity/test_recorded.py
"""

import argparse
import contextlib
import datetime
import importlib.util
import io
import json
import os
import re
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("recorded", os.path.join(HERE, "recorded.py"))
rec = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rec)

TOOL = {"type": "function", "function": {"name": "read_file", "description": "Read a file <fast> & whole. " + "d" * 300,
                                         "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}}}
PROMPT = "You are a test.\n" + "\n".join(f"- rule {i}: " + "r" * 40 for i in range(20))


def go(obj):
    return rec._go_json(obj, "go")


class Codec(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.store = rec.Store("cli", root=self.dir.name)

    def tearDown(self):
        self.dir.cleanup()

    def round_trip(self, value):
        enc = self.store.encode(value)
        self.assertEqual(self.store.decode(enc), value)
        # and through the file's own form
        self.assertEqual(self.store.decode(json.loads(rec.pretty(enc))), value)
        return enc

    def test_plain_values(self):
        for v in ["", "short", "two\nlines", "x" * 79, "x" * 80, "a\n" * 200, "ends without a newline\nlast", "\n", "\n\n\n",
                  "tab\tand \\ and \"quotes\"", "caf\u00e9 \u2028 \u65e5\u672c\u8a9e", 0, -1, None, True, [], {}, {"exit": 0, "stdout": ["a", {"b": None}]}]:
            self.round_trip(v)

    def test_a_request_body_keeps_its_bytes(self):
        body = go({"model": "m", "messages": [{"role": "system", "content": PROMPT}, {"role": "user", "content": "a <b> & c"}],
                   "tools": [TOOL, dict(TOOL, function=dict(TOOL["function"], name="list_dir"))], "tool_choice": "auto"})
        self.assertIn("\\u003cb\\u003e \\u0026", body)
        enc = self.round_trip(body)
        # kept as JSON, the tools by name, the prompt once
        self.assertEqual(enc["@json"]["tools"], {"@shared": "tools:" + list(self.store.shared["tools"])[0]})
        self.assertEqual([n.split("@")[0] for n in list(self.store.shared["tools"].values())[0]], ["read_file", "list_dir"])
        self.assertEqual(len(self.store.shared["tool"]), 2)
        self.assertEqual(enc["@json"]["messages"][0]["content"], {"@shared": "text:" + list(self.store.shared["text"])[0]})

    def test_every_json_style(self):
        obj = {"session_id": "s", "runtime_config": {"cwd": "/tmp/parity/w/ws", "note": "a <b> & \u00e9"}, "n": [1, 2.5, None],
               "pad": "p" * 300}
        texts = [go(obj), go(obj) + "\n", json.dumps(obj), json.dumps(obj, indent=2),
                 json.dumps(obj, indent=2, ensure_ascii=False), json.dumps(obj, separators=(",", ":"), ensure_ascii=False),
                 rec._go_json(obj, "go-indent"), rec._go_json(obj, "go-indent") + "\n"]
        for text in texts:
            enc = self.round_trip(text)
            self.assertIn("@json", enc, text[:40])

    def test_json_that_would_not_keep_its_bytes_stays_text(self):
        for text in ['{"a": 1,"b":2, "pad": "%s"}' % ("p" * 300),            # mixed spacing
                     '{"a":1,"a":2,"pad":"%s"}' % ("p" * 300),               # a key twice
                     '{"a":1.50,"pad":"%s"}' % ("p" * 300),                  # a number written another way
                     '{"a":"\\u00e9","b":"\u00e9","pad":"%s"}' % ("p" * 300),  # escapes of both kinds
                     '{"@json":{"x":1},"pad":"%s"}' % ("p" * 300),           # a recording's own mark as data
                     "{not json" + "x" * 300]:
            enc = self.round_trip(text)
            self.assertNotIn("@json", enc)

    def test_marks_as_data_are_not_mistaken(self):
        # a value shaped like the recording's own marks is data when it is JSON text inside a result (a string)...
        for text in [json.dumps({"@lines": ["a", "b"]}), json.dumps({"@shared": "text:nope"}), json.dumps({"@pre": "x", "@text": "y"})]:
            self.round_trip(text)
            self.round_trip(text + " " * 400)
        # ...and a result itself never has such a key: save reads back what it writes and stops when it differs
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            self.store.save(os.path.join(self.dir.name, "cli", "x.json"), "x", {"stdout": {"@lines": ["a", "b"]}}, "go")

    def test_file_entries_and_responses(self):
        session = json.dumps({"session_id": "s1", "system_prompt_parts": [PROMPT, "short"], "messages": []}, indent=2)
        self.round_trip({"ws/s.json": "file 600 0123456789abcdef " + session, "ws": "dir 755", "ws/big": "file 644 " + "ab" * 8})
        enc = self.round_trip("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 9\r\n\r\n" + go({"ok": True, "pad": "p" * 400}))
        self.assertIn("@pre", enc)
        self.round_trip("HTTP/1.1 204 No Content\r\n\r\n")
        self.round_trip("file 644 00 " + "\udcff" * 100)  # bytes that were not UTF-8, as the scripts hold them

    def test_save_load_and_what_is_no_longer_used(self):
        body = go({"model": "m", "messages": [{"role": "system", "content": PROMPT}], "tools": [TOOL]})
        result = {"stdout": "ok\n", "exit": 0, "requests": {"http": [{"target": "/v1/chat/completions", "body": body}]},
                  "files": rec.files_delta({"ws": "dir 755"}, {"ws": "dir 755", "ws/out.txt": "file 644 00 made"})}
        path = self.store.paths([("chat_cases", "chat one turn")])["chat one turn"]
        self.store.save(path, "chat one turn", result, "go")
        self.store.flush()
        again = rec.Store("cli", root=self.dir.name)
        doc = again.load(path)
        self.assertEqual((doc["case"], doc["from"], doc["result"]), ("chat one turn", "go", result))
        self.assertNotIn("changed", doc)
        # a regenerated recording says why
        again.save(path, "chat one turn", dict(result, stdout="other\n", requests={"http": []}), "sarina-rs", "SAR-1: no request any more")
        again.flush()
        last = rec.Store("cli", root=self.dir.name)
        self.assertEqual(last.load(path)["changed"], "SAR-1: no request any more")
        self.assertEqual(last.shared, {"text": {}, "tool": {}, "tools": {}, "json": {}})  # the body's shared texts went with it
        with open(path, encoding="utf-8") as f:
            self.assertTrue(f.read().endswith("}\n"))
        self.assertIsNone(last.load(os.path.join(self.dir.name, "cli", "nope.json")))

    def test_a_missing_shared_text_stops_the_run(self):
        path = os.path.join(self.dir.name, "cli", "a.json")
        self.store.save(path, "a", {"stdout": "x" * 400}, "go")
        self.store.flush()
        os.unlink(os.path.join(self.dir.name, "shared", "text.json"))
        with self.assertRaises(SystemExit) as e:
            rec.Store("cli", root=self.dir.name).load(path)
        self.assertIn("testdata/parity-recorded/cli/a.json", str(e.exception))

    def test_file_names(self):
        paths = self.store.paths([("g", "approve 'mem_a'"), ("g", 'approve "mem_a"'), ("g", "plain name"), ("h", "plain name (2)"),
                                  ("", "x" * 200), ("g", "\udcff")])
        names = {k: os.path.relpath(v, self.dir.name) for k, v in paths.items()}
        self.assertEqual(names["plain name"], "cli/g/plain-name.json")
        self.assertEqual(names["plain name (2)"], "cli/h/plain-name-2.json")
        self.assertRegex(names["approve 'mem_a'"], r"^cli/g/approve-mem-a\.[0-9a-f]{6}\.json$")
        self.assertNotEqual(names["approve 'mem_a'"], names['approve "mem_a"'])
        self.assertRegex(names["x" * 200], r"^cli/x{70}\.[0-9a-f]{6}\.json$")
        self.assertRegex(names["\udcff"], r"^cli/g/case\.[0-9a-f]{6}\.json$")
        self.assertEqual(len(set(paths.values())), len(paths))
        with self.assertRaises(SystemExit):
            self.store.paths([("g", "twice"), ("h", "twice")])

    def test_pretty_is_json_and_keeps_short_things_on_a_line(self):
        doc = {"case": "c", "result": {"requests": [{"method": "GET", "target": "/x", "body": ""}], "long": ["y" * 150, "z" * 150]}}
        text = rec.pretty(doc)
        self.assertEqual(json.loads(text), doc)
        self.assertIn('{"method": "GET", "target": "/x", "body": ""}', text)
        self.assertTrue(all(len(line) <= 200 or '"' in line for line in text.split("\n")))


class Files(unittest.TestCase):
    def test_delta_and_apply(self):
        before = {"ws": "dir 755", "ws/a": "file 644 1 a", "ws/b": "file 644 2 b", "ws/c": "file 644 3 c"}
        after = {"ws": "dir 755", "ws/a": "file 644 1 a", "ws/b": "file 644 9 changed", "ws/new": "file 600 4 n"}
        delta = rec.files_delta(before, after)
        self.assertEqual(delta, {"changed": {"ws/b": "file 644 9 changed", "ws/new": "file 600 4 n"}, "removed": ["ws/c"]})
        self.assertEqual(rec.files_apply(before, delta), after)
        # the case's own files changed since the recording: the run is compared with its own start and the recorded changes
        other = dict(before, **{"ws/a": "file 644 5 another start", "ws/extra": "dir 700"})
        self.assertEqual(rec.files_apply(other, delta),
                         {"ws": "dir 755", "ws/a": "file 644 5 another start", "ws/extra": "dir 700", "ws/b": "file 644 9 changed",
                          "ws/new": "file 600 4 n"})
        self.assertEqual(rec.files_delta(before, before), {"changed": {}, "removed": []})


class Differences(unittest.TestCase):
    def test_text(self):
        said = rec.first_difference("a" * 20 + "x", "a" * 20 + "y", "recorded", 5, 5)
        self.assertEqual(said, '(first difference at 21):\n    recorded: ...aaaaax"\n    rs: ...aaaaay"')

    def test_files_are_told_apart_by_path(self):
        a = {"ws": "dir 755", "ws/a": "file 644 one", "ws/old": "file 644 x"}
        b = {"ws/new": "file 644 y", "ws/a": "file 644 two", "ws": "dir 755"}
        said = rec.first_difference(a, b, "recorded")
        self.assertIn("(3 entries in recorded, 3 in rs)", said)
        self.assertIn("only recorded has: ws/old", said)
        self.assertIn("only rs has: ws/new", said)
        self.assertIn("1 differ, the first is ws/a (first difference at 10)", said)


class ClockNames(unittest.TestCase):
    def norm(self, clock, text, utc_offset=0):
        for pat, rep in clock.norm(utc_offset):
            text = re.sub(pat, rep, text)
        return text

    def test_named_times_and_days(self):
        c = rec.Clock()
        recent, far, zero = c.at(minutes=-10), c.at(days=400), c.at()
        ts = lambda t: t.strftime("%Y-%m-%dT%H:%M:%S")
        self.assertEqual(self.norm(c, ts(recent) + "Z"), "{T-600}Z")
        self.assertEqual(self.norm(c, ts(recent).replace("T", " ") + "+0000"), "{T-600:space}+0000")
        self.assertEqual(self.norm(c, ts(recent).replace("T", "   ")), "{T-600:3 spaces}")
        self.assertEqual(self.norm(c, zero.strftime("%Y-%m-%d %H:%M") + " said"), "{T:minute} said")
        self.assertEqual(self.norm(c, far.strftime("%Y-%m-%d")), "{T+34560000:day}")
        today = datetime.datetime.now(datetime.timezone.utc)
        day = lambda d: (today + datetime.timedelta(days=d)).strftime("%Y-%m-%d")
        self.assertEqual(self.norm(c, f"Today's date is {day(0)}. Daily/{day(-1)}.md {day(1)} {day(-2)}"),
                         "Today's date is {DAY}. Daily/{DAY-1}.md {DAY+1} " + day(-2))
        # a literal date is left alone, also inside a longer number
        self.assertEqual(self.norm(c, "2020-01-01 x" + day(0) + "9"), "2020-01-01 x" + day(0) + "9")

    def test_the_weekday_before_a_day(self):
        c = rec.Clock()
        today = datetime.datetime.now(datetime.timezone.utc)
        right, wrong = rec.WEEKDAYS[today.weekday()], rec.WEEKDAYS[(today.weekday() + 1) % 7]
        day = today.strftime("%Y-%m-%d")
        self.assertEqual(self.norm(c, f"Now: {right} {day} HH:MM"), "Now: {DAY:weekday} {DAY} HH:MM")
        # the wrong weekday stays in the text, so it is a difference
        self.assertEqual(self.norm(c, f"Now: {wrong} {day} HH:MM"), "Now: " + wrong + " {DAY} HH:MM")

    def test_a_case_names_the_days_it_shows(self):
        c = rec.Clock()
        day = lambda d: (datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=d)).strftime("%Y-%m-%d")
        text = f"{day(-40)} {day(-6)} {day(-7)} {day(1)}"
        named = text
        for pat, rep in c.norm(days=(-40, *range(-6, 2))):
            named = re.sub(pat, rep, named)
        self.assertEqual(named, "{DAY-40} {DAY-6} " + day(-7) + " {DAY+1}")
        self.assertEqual(self.norm(c, text), f"{day(-40)} {day(-6)} {day(-7)} " + "{DAY+1}")

    def test_a_case_in_another_zone(self):
        c = rec.Clock()
        there = (datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(hours=14)).strftime("%Y-%m-%d")
        self.assertEqual(self.norm(c, there, utc_offset=14), "{DAY}")

    def test_the_version(self):
        c = rec.Clock()
        v = rec.VERSION
        self.assertEqual(self.norm(c, f"sarina {v} ({v}) 1{v} {v}.4 127.{v}"), "sarina {VERSION} ({VERSION}) 1" + v + " " + v + ".4 127." + v)


class Modes(unittest.TestCase):
    def mode(self, *args):
        ap = argparse.ArgumentParser()
        rec.add_arguments(ap)
        with contextlib.redirect_stderr(io.StringIO()):
            return rec.mode(ap.parse_args(list(args)), "x.py")

    def test_modes(self):
        self.assertEqual(self.mode("--rs", "R"), "recorded")
        self.assertEqual(self.mode("--rs", "R", "--go", "G"), "live")
        self.assertEqual(self.mode("--go", "G", "--record"), "record")
        self.assertEqual(self.mode("--rs", "R", "--regen", "a case", "--why", "SAR-114: the tool list is chosen per turn"), "regen")
        self.assertEqual(self.mode("--list-changed"), "list")

    def test_refusals(self):
        for args in [(), ("--go", "G"), ("--record",), ("--record", "--rs", "R"), ("--rs", "R", "--regen", "a"),
                     ("--rs", "R", "--regen", "a", "--why", "because"), ("--rs", "R", "--regen", "a", "--why", "SAR-1:"),
                     ("--rs", "R", "--go", "G", "--regen", "a", "--why", "SAR-1: x"), ("--regen", "a", "--why", "SAR-1: x"),
                     ("--go", "G", "--record", "--regen", "a")]:
            with self.assertRaises(SystemExit, msg=args):
                self.mode(*args)

    def test_list_changed(self):
        with tempfile.TemporaryDirectory() as d:
            store = rec.Store("cli", root=d)
            store.save(os.path.join(d, "cli", "g", "a.json"), "case a", {"stdout": "x"}, "go")
            store.save(os.path.join(d, "cli", "g", "b.json"), "case b", {"stdout": "y"}, "sarina-rs", "SAR-9: b answers y")
            out = io.StringIO()
            root, rec.ROOT = rec.ROOT, d
            try:
                with contextlib.redirect_stdout(out):
                    rec.list_changed("cli", ["a refusal"])
            finally:
                rec.ROOT = root
            self.assertEqual(out.getvalue().splitlines(), ["changed   case b: SAR-9: b answers y",
                                                           "intended  a refusal: the answer is written in the case",
                                                           "cli: 1 recordings regenerated from sarina-rs, 1 answers written in the script"])


if __name__ == "__main__":
    unittest.main()
