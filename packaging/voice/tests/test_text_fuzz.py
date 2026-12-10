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


MARKER = "\x1edraft withdrawn\x1e]"
TAG = re.compile(r"<(\w+)>")


def _same_name(a, b):
    """Two tag names, equal but for the case of ASCII letters."""
    return len(a) == len(b) and all(x == y or (x.isascii() and y.isascii() and x.lower() == y.lower()) for x, y in zip(a, b))


# how many of the 300 generated replies of test_the_streamer have a marker behind an open reasoning tag
DECLARED = 12
REASONING = ("think", "thinking", "thought", "reasoning", "reflection")


def _block_end(text, i):
    """Where the block that opens at `i` ends, or None when no tag opens there or it is not closed, by the port's reading
    of blocks (src/rx.rs): a block ends at the close that matches its opening tag, its own tag opened again inside it
    counted, the close in any ASCII casing."""
    m = TAG.match(text, i)
    if not m:
        return None
    name, depth, j = m.group(1), 1, m.end()
    while True:
        at = text.find("<", j)
        if at < 0:
            return None
        again = TAG.match(text, at)
        if again and _same_name(again.group(1), name):
            depth, j = depth + 1, again.end()
        elif text.startswith("</", at) and _same_name(text[at + 2:at + 2 + len(name)], name) and text[at + 2 + len(name):at + 3 + len(name)] == ">":
            depth, j = depth - 1, at + len(name) + 3
            if depth == 0:
                return j
        else:
            j = at + 1


def _open_reasoning_tag(text):
    """Whether a reasoning tag is still open at the end of `text`: one that stands outside every closed block."""
    i = 0
    while i < len(text):
        end = _block_end(text, i)
        if end is not None:
            i = end
            continue
        m = TAG.match(text, i)
        if m and any(_same_name(m.group(1), r) for r in REASONING):
            return True
        i += 1
    return False


def markers_in_an_open_block(reply):
    """Where in `reply` the draft-withdrawn markers start that stand behind a reasoning tag still open. The Python
    original started a new draft at such a marker and spoke what followed; the port keeps the block open, so that
    reasoning with a marker in it stays hidden (docs/VOICE_RUST_PORT.md, "Hidden reasoning is never spoken"). A marker
    anywhere else starts a new draft in both, and the look begins again behind it."""
    found, start, at = [], 0, 0
    while True:
        k = reply.find(MARKER, at)
        if k < 0:
            return found
        at = k + len(MARKER)
        if _open_reasoning_tag(reply[start:k]):
            found.append(k)
        else:
            start = at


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
        for i in range(700):
            t = text(rng, rng.randint(0, 40))
            t2 = text(rng, rng.randint(0, 12))
            with self.subTest(i=i, text=t):
                self.same("spoken", m.spoken(t), h.call("spoken", t))
                self.same("laugh", bool(m.LAUGH_RX.search(t)), h.call("laugh", t))
                self.same("drop_offers", m.drop_offers(t), h.call("drop_offers", t))
                self.same("flatten", m.flatten(t), h.call("flatten", t))
                self.same("shorten", m.shorten(t), h.call("shorten", t))
                self.same("clean_sentence", m.clean_sentence(t), h.call("clean_sentence", t))
                self.same("keyword_topics", m.keyword_topics(t), h.call("keyword_topics", t))
                self.same("words_of", sorted(m.words_of(t)), h.call("words_of", t))
                self.same("is_echo", m.is_echo(t, t2), h.call("is_echo", t, t2))
                self.same("a_repeat", m.a_repeat(t, [t2, t]), h.call("a_repeat", t, [t2, t]))
                self.same("about", m.about_the_computer([], t), h.call("about_the_computer", [], t))
                self.same("plain", m.plain(t, 50), h.call("plain", t, 50))

    def test_the_streamer(self):
        rng = random.Random(7)
        m, h = self.py, self.hook
        declared = 0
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
                held = markers_in_an_open_block(reply)
                if not held:
                    self.same("feed", [x for x, _ in fed], [x for _, x in fed])
                    self.same("finish", *end[0])
                    self.same("text", *end[1])
                else:
                    # a difference on purpose from that marker on. The port is held to the original up to the feed that
                    # completes the marker; and over the whole reply to the rule itself: a marker in an open reasoning
                    # block is that block's text, so the reply must be spoken, feed for feed, as the same reply with
                    # other text of that length in the marker's place (a reply without such a marker, the kind this
                    # test holds to the original)
                    declared += 1
                    upto = held[0] + len(MARKER) - 1
                    self.same("feed up to the marker", [x for x, _ in fed[:upto]], [x for _, x in fed[:upto]])
                    plain = reply
                    for k in held:
                        plain = plain[:k] + "x" * len(MARKER) + plain[k + len(MARKER):]
                    self.assertEqual(markers_in_an_open_block(plain), [])
                    sid = h.call("streamer_new", said, chat)
                    self.same("feed, the marker as text", [h.call("streamer_feed", sid, ch, False) for ch in plain], [x for _, x in fed])
                    self.same("finish, the marker as text", h.call("streamer_finish", sid), end[0][1])
                    self.same("text, the marker as text", h.call("streamer_text", sid), end[1][1])
        self.assertEqual(declared, DECLARED, "the generated replies with a marker behind an open reasoning tag")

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
