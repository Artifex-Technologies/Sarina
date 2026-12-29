"""Many generated texts through the text functions of both implementations (spoken notes, offers, markdown flattening, the
75-word cut, sentence cleaning, routing words, echo and repeat checks, the streamer fed a character at a time, JSON written back),
compared byte for byte. The texts mix the things the functions look for with awkward characters: separators \\x1c-\\x1f, line
breaks of every kind, combining-free accents, emoji, digits of other scripts. Fixed seeds, so a failure repeats."""
import json
import os
import random
import re
import unittest

from parity import Hook, original

TOKENS = ["the", "cat", "CPU", "drive", "proton drive", "Proton Drive", "my drive", "disk", "Let me check.", "I'll", "Okay,", "ok.",
          "Want me to", "help", "assist", "anything else", "Is there anything", "firewall", "disable", "turn off", "do not", "never",
          "1.", "2.", "12.", "2026.", "3)", "**bold**", "__u__", "`code`", "# Heading", "### H3", "- item", "* item", "• item",
          "<think>", "</think>", "<b>", "</b>", "<x1>", "(They laughed.)", "(Style hint: brief)", "(joking)", "(Gentle)", "[gentle]",
          "[serious]", "😀", "☕", "‍", "️", "é", "Ü", "ß", "’", "…", " ", " ", "\x1e", "\x1c", "\x1f",
          "\x0b", "\x85", "\r", "\r\n", "\n", "\n\n", "\t", "  ", " ", " ", " ", ".", "!", "?", ":", ",", "(", ")",
          "Sorry", "haha", "lol", "password", "token", "A" * 33, "remember", "joke", "\x07", "‮", "game", "steam", "wifi",
          "sudo pacman", "slow", "boot", "sound", "error", "stutters", "what time is it", "tell me a joke", "make me laugh",
          "Would you like more?", "Let me know if you need anything.", "I'm here for you.", "\x1edraft withdrawn\x1e]",
          "(a long aside here)", "It is fine.", "Rebuild it.", "٣.", "Ä", "ı", "K", "drıve", "dİsk", "ſlow", "cpu²", "help‿", "wifi\u0301", "Ⓐ", "game\ufe0f", "\u200cboot", "½"]


# A difference on purpose (SAR-209, docs/VOICE_RUST_PORT.md "List markers are never spoken"): the port takes list markers
# and marks out before it cuts a reply into sentences, so a marker alone ("1.", "-") is never spoken; it drops a marker
# with nothing after it, and a marker in front of another; a list item becomes a sentence when its line ends; and " 2. "
# at the end of what has arrived does not end a sentence yet ("Version 2. Then ..."). The Python spoke such markers.
# A generated text or reply that meets one is held to the rule, not to the original's answer, and the number of such
# cases is fixed: one more or one less is a change to look at.
# The same goes for a heading (SAR-222): the port puts a full stop after one that has none, so it is a sentence of its
# own; the Python ran it into the line after it.
MARKER_TOKEN = re.compile(r"(?<!\S)(?:[-*•]|\d{1,2}[.)])(?!\S)")
# where a list marker may stand: at the start of the reply, of a line (a withdrawn draft starts one) or of a sentence,
# behind spaces and marks; and " 2. ", a number the end of what has arrived may stop at
MARKER_PLACE = re.compile(r"(?:^|[\n\r\x0b\x0c\x1c\x1d\x1e\x85\u2028\u2029]|\x1edraft withdrawn\x1e\]|[.!?]\s)[\s#*_`]*(?=[-*•#]|(?<=#)|\d)|\s\d{1,2}\.\s")
HEADING = re.compile(r"(?:^|[\n\r\x0b\x0c\x1c\x1d\x1e\x85\u2028\u2029])\s*#")
DECLARED_TEXTS = {"flatten": 31, "clean_sentence": 32}
DECLARED_REPLIES = 98
PYTHON_SPOKE_A_MARKER = 21


def without_markers(t):
    """The words of a text, without list markers standing alone and with one space between them."""
    return " ".join(MARKER_TOKEN.sub(" ", t).split())


def without_added(t, source):
    """`t` without what the port may read otherwise in `source`: its list markers and, where it holds a heading, full stops."""
    t = without_markers(t)
    return " ".join(t.replace(".", " ").split()) if HEADING.search(source) else t


def bare_marker(sentence):
    return bool(MARKER_TOKEN.fullmatch(sentence.strip()))


def first_marker_place(reply):
    """Where in `reply` the first thing starts that the port may read otherwise than the Python (MARKER_PLACE), or None:
    until there, both have read the same."""
    m = MARKER_PLACE.search(reply)
    return m.start() if m else None


def text(rng, n):
    return "".join(rng.choice(TOKENS) + (" " if rng.random() < 0.6 else "") for _ in range(n))


class Fuzz(unittest.TestCase):
    maxDiff = None

    @classmethod
    def setUpClass(cls):
        cls.py = original("labyrinth-ask-sarina", "ask_fuzz")
        cls.hook = Hook()

    @classmethod
    def tearDownClass(cls):
        cls.hook.close()

    def same(self, name, py, rust):
        self.assertEqual(py, rust, name)

    def test_text_functions(self):
        rng = random.Random(20261110)
        m, h = self.py, self.hook
        declared = {f: 0 for f in DECLARED_TEXTS}
        for i in range(700):
            t = text(rng, rng.randint(0, 40))
            t2 = text(rng, rng.randint(0, 12))
            # every answer is asked for, in the order recorded, before any is compared: a difference leaves the next text its own
            answers = [("spoken", m.spoken(t), h.call("spoken", t)),
                       ("laugh", bool(m.LAUGH_RX.search(t)), h.call("laugh", t)),
                       ("drop_offers", m.drop_offers(t), h.call("drop_offers", t)),
                       ("flatten", m.flatten(t), h.call("flatten", t)),
                       ("shorten", m.shorten(t), h.call("shorten", t)),
                       ("clean_sentence", m.clean_sentence(t), h.call("clean_sentence", t)),
                       ("keyword_topics", m.keyword_topics(t), h.call("keyword_topics", t)),
                       ("words_of", sorted(m.words_of(t)), h.call("words_of", t)),
                       ("is_echo", m.is_echo(t, t2), h.call("is_echo", t, t2)),
                       ("a_repeat", m.a_repeat(t, [t2, t]), h.call("a_repeat", t, [t2, t])),
                       ("about", m.about_the_computer([], t), h.call("about_the_computer", [], t)),
                       ("plain", m.plain(t, 50), h.call("plain", t, 50))]
            with self.subTest(i=i, text=t):
                for f, py, rust in answers:
                    if f in declared and py != rust:
                        # the difference on purpose: only list markers standing alone, the spaces around them, and a heading's stop
                        declared[f] += 1
                        self.assertEqual(without_added(py, t), without_added(rust, t), f + ": more differs than the markers")
                    else:
                        self.same(f, py, rust)
        self.assertEqual(declared, DECLARED_TEXTS, "the generated texts in which a list marker is read otherwise than by the Python")

    def test_the_streamer(self):
        rng = random.Random(7)
        m, h = self.py, self.hook
        declared = py_bare = 0
        for i in range(300):
            said = text(rng, rng.randint(0, 8))
            reply = text(rng, rng.randint(0, 60))
            chat = rng.random() < 0.5
            with self.subTest(i=i, said=said, reply=reply, chat=chat):
                st = m.Streamer(said, chat)
                sid = h.call("streamer_new", said, chat)
                # every answer is asked for before any is compared, so a difference leaves the next reply its own
                fed = [(st.feed(ch), h.call("streamer_feed", sid, ch, False)) for ch in reply]
                end = [(st.finish(), h.call("streamer_finish", sid)), (st.text(), h.call("streamer_text", sid))]
                py_fed, rust_fed = [x for x, _ in fed], [x for _, x in fed]
                spoke = rust_fed + [end[0][1]]
                for sentences in spoke:
                    self.assertFalse(any(bare_marker(x) for x in sentences), "a list marker was spoken alone: %r" % sentences)
                upto = first_marker_place(reply)
                if upto is None or (py_fed, end[0][0], end[1][0]) == (rust_fed, end[0][1], end[1][1]):
                    self.same("feed", py_fed, rust_fed)
                    self.same("finish", *end[0])
                    self.same("text", *end[1])
                else:
                    # the difference on purpose, from the first place a marker may stand: until there the port is held to
                    # the original, feed for feed; from there to the rule (no marker alone above, no mark below)
                    declared += 1
                    py_bare += any(bare_marker(x) for xs in py_fed + [end[0][0]] for x in xs)
                    self.same("feed before the first marker", py_fed[:upto], rust_fed[:upto])
                    self.assertEqual(end[1][1], "\n".join(x for xs in spoke for x in xs), "what is kept is what was spoken")
                    for mark in ("**", "__", "`"):
                        self.assertNotIn(mark, end[1][1])
        self.assertEqual(declared, DECLARED_REPLIES, "the generated replies in which a list marker is read otherwise than by the Python")
        self.assertEqual(py_bare, PYTHON_SPOKE_A_MARKER, "of those, the replies in which the Python spoke a marker alone")

    def test_json_written_back(self):
        rng = random.Random(3)
        values = [0, -0.0, 0.1, 1e-5, 1e-4, 1e16, 1e15, 123456789012345678, -2, 1.5e300, 5e-324, float("inf"), float("-inf"),
                  "é \x1f\"\\/", "😀", True, None, [], {}, 0.30000000000000004, 2.5e-7, 1234.5678]
        for i in range(300):
            v = {"k%d" % j: rng.choice(values) for j in range(rng.randint(0, 6))}
            if rng.random() < 0.3:
                v = [v, rng.choice(values), [rng.choice(values)]]
            s = json.dumps(v)
            with self.subTest(s=s):
                self.same("json", json.dumps(json.loads(s)), self.hook.call("json_roundtrip", s))
        for s in ('{"a": 1, "a": 2, "b": -0}', '[1.0, 1E2, -0.0, 0.10, NaN]', '{"x": "\\ud83d\\ude00\\u00e9"}', "  [ ]  ", '"x"'):
            self.same("json " + s, json.dumps(json.loads(s)), self.hook.call("json_roundtrip", s))

    def test_lines_words_and_paths(self):
        rng = random.Random(11)
        for i in range(300):
            t = text(rng, rng.randint(0, 20))
            self.same("splitlines", t.splitlines(), self.hook.call("splitlines", t))
            self.same("split", t.split(), self.hook.call("split_ws", t))
        for p in ("", ".", "/", "//", "///", "//a//b/", "a/../..", "/../a", "./a/./b/..", "a//b", "../../x", "/a/b/../../.."):
            self.same("normpath " + p, os.path.normpath(p), self.hook.call("normpath", p))


if __name__ == "__main__":
    unittest.main()
