# Sarina's spoken-question programs in Rust (2026-11-10)

I want as much of the desktop in Rust as possible, and the spoken path was paying about 48 ms of Python start-up per question.
Three programs that lived as Python in Labyrinth's image (`Labyrinth_OS/profile/airootfs/usr/local/bin`) are now one Rust binary,
`sarina-voice`, in this repository (`packaging/voice/`, step 1 of my voice package plan, in my private plans):

| Program | What it is | Python | Rust |
| --- | --- | --- | --- |
| `labyrinth-ask-sarina` | the conversation (Super+S, the crash watch's "Ask Sarina", her evals) | 1,017 lines | `src/ask.rs` |
| `labyrinth-sarina-checkup` | the daily check-up and `--held` (what Heimdall holds) | 341 | `src/checkup.rs` |
| `labyrinth-sarina-speak-voiced` | the client of the voice service, per sentence | 91 | `src/speak_voiced.rs` |

`sarina-voice` answers to the name it is started as (a link named `labyrinth-ask-sarina` and so on), or to its first argument
(`sarina-voice ask-sarina ...`). The command lines, standard input and output, files, environment variables and exit statuses are
the Python ones. The voice service (`labyrinth-voiced` and the Chatterbox engine) was ported afterwards, separately:
`packaging/voiced` (`sarina-voiced`, 2026-11-11; its README). The shell scripts
(`labyrinth-sarina-ask`, `-speak`, `-warm`, `-setting`) are not ported yet: see the end.

Standard library plus two crates already in Arch (`regex`, `libc`); `cargo build --offline --release` in `packaging/voice`.
The installed binary is 2.3 MB.

## How it is kept the same

`src/py.rs`, `src/rx.rs` and `src/json.rs` carry the parts of Python's behaviour the scripts depend on, so the output stays byte
for byte the same: Python's whitespace and line breaks (`\x1c`-`\x1f` count, and one of them marks a withdrawn draft), text files
read with universal newlines, `json.dumps` (key order, `ensure_ascii`, float `repr`), `sum()` with Neumaier's compensation and C's
`pow` (the "what she learned" scores), argparse (prefixes, `--opt=value`, `--`, negative numbers, the same errors and exit 2),
Python's look-behinds and back-references written by hand, and Python's `\b`, `\w` and `re.IGNORECASE` (`rx::pyb`: "ı" and "İ"
match "i", a combining mark or U+FE0F after a word is a word boundary).

`packaging/voice/tests/` ran the Python original and the Rust port side by side. Since the originals left Labyrinth_OS the
Python's answers are recorded in `packaging/voice/testdata/recorded/` and the same tests compare the Rust with them
(`cargo test --features testhook`; "The recorded answers" below):

- every Labyrinth test of these programs, carried over: `test_labyrinth_ask_sarina_companion.py` (including the ten tests that
  sat below `unittest.main()` and never ran), `_rules.py`, `_timing.py`, `test_sarina_checkup_daily.py`, `_security.py`. Each
  test body runs against both; the calls, answers and files left behind must be identical, with the clock fixed;
- the whole programs with stand-ins for everything they start (`fakes.py`; PATH holds nothing else, so the real sarina, model,
  whisper, coredumpctl or speaker can never be reached): 27 cases of `labyrinth-ask-sarina` (typed, spoken, chat with
  embeddings from a stand-in server, jokes and their repeats, conversations over three turns, a withdrawn draft, an answer
  asked again after a reply of reasoning alone, split UTF-8,
  bad bytes, add-ons, `sarina.env`, a damaged cache, every command-line error), 7 of the check-up (Heimdall's API stood in
  inside a network namespace of the test's own, `unshare -rn`, so the real one is never asked), 4 of the voice client (a
  stand-in voice service on a socket, wav files of each header form, every way the loop ends). The calls to the
  stand-ins are compared in the order they were made, except `sarina-tone` and the vault lookups it runs beside (below):
  on a busy machine its line can come after theirs, so in a run of those calls the tone's line is put first
  (`parity.py`, `CONCURRENT`), and which calls there are and what each holds is still compared;
- 700 generated texts through the text functions, 300 replies fed to the streamer a character at a time, JSON and paths.

72 tests, all identical. A changed word in the spoken-answer rule makes 21 of them fail, so they do compare.

## Time saved

`python3 packaging/voice/tests/bench_voice.py` (stand-ins that answer at once, so what is left is each program's own cost;
release build, median of 40, on my PC under load):

| Case | Python | Rust | Saved |
| --- | --- | --- | --- |
| spoken talk (tone, recall, what she knows) | 77.6 ms | 7.5 ms | 70 ms |
| spoken computer question (guides) | 53.2 ms | 5.5 ms | 48 ms |
| typed question (no `--voice`: from a script; the crash watch and the evals use `--voice`) | 55.0 ms | 1.4 ms | 54 ms |
| the voice client, per spoken sentence | 24.3 ms | 0.6 ms | 24 ms |

So a spoken question with a three-sentence answer saves about 50-70 ms before she starts and about 24 ms per sentence spoken
through Chatterbox. Measured again on 2026-11-11 with CPU, memory and more cases (`tests/bench_port.py`): 47-73 ms per
question, 24 ms per sentence; the tables are in [packaging/voice/README.md](../packaging/voice/README.md#why-rust-measured).

`sarina` is still started as often as before (route, vault-search, chat; system-status, daily-report and crash-detail with
`SARINA_SYSTEM=on`), because each start gives an answer the next step depends on, and merging them would change answers:
the guides lookup and the recall lookup run `vault-search` with different environments (the recall one with the merged
`sarina.env` and `SARINA_SEMANTIC=on`), the route decides which one runs, and running embedding requests side by side could change
how Ollama batches them on the card. The one change in order: `sarina-tone --pattern` (it reads its own numbers, no model, no
card) now runs while the vault is searched. It takes about 2 ms, so that is what it saves.

## Not quite 1:1

- **A crash** (an error the Python never caught, exit 1) prints one line `Traceback: <what>` instead of Python's traceback.
  In one rare case it comes at a different moment: Heimdall sending fields of the wrong type. The crashes that ordinary
  data could cause are gone on purpose ("Bad data is skipped" below).
- **`-h`** is argparse's layout for an 80-column terminal; Python 3.14 wraps to the terminal's width and colours help and errors
  on a terminal.
- **The environment given to programs** has the same variables and values, in sorted order (Python kept os.environ's order).
- **HTTP** (Ollama's embeddings, Heimdall) is plain `http://` to the address given: no proxy from `http_proxy`, no redirects.
- **`sarina.env`** is read once per run (Python read it again at each use).
- **Text files** are always read as UTF-8; Python used the locale's encoding (the same on a UTF-8 or C locale).
- **Rare text**: a lone surrogate in a JSON file becomes U+FFFD; a typed question with bytes that are not UTF-8 gets U+FFFD where
  Python kept the bytes (the voice client keeps them exactly); a vault path containing `*`, `?` or `[` is not treated as a
  pattern when the joke logs are listed.
- **A closed output pipe** ends it with status 1, without Python's BrokenPipeError message.
- **The check-up's override table** (a unit Labyrinth copied and changed) is empty in the Python too; its diff code is not ported.
- One Labyrinth test that never ran (`test_list_numbers_are_not_sentences`) fails on the Python original: a streamed " 1. "
  counts as a finished sentence. The port keeps the behaviour; the carried-over test pins it.

## The switch (branch `voice-rust-switch` in Labyrinth_OS)

Nothing I use changes until I switch. On that branch `sarina-git` also builds and installs `/usr/bin/sarina-voice`, and the
image's three files in `/usr/local/bin` are links to it. On my PC (`sarina-git` builds from the local Sarina checkout's `main`,
so that has to be pulled first):

```
cd ~/Documents/Github/Sarina && git switch main && git pull --ff-only
cd ~/Documents/Github/Labyrinth_OS && git fetch && git switch voice-rust-switch
cd packages/pkgbuilds/sarina-git && makepkg -sfi
sudo mkdir -p /usr/local/lib/labyrinth/python-voice
for p in labyrinth-ask-sarina labyrinth-sarina-checkup labyrinth-sarina-speak-voiced; do
  sudo cp -a /usr/local/bin/$p /usr/local/lib/labyrinth/python-voice/$p
  sudo ln -sfn /usr/bin/sarina-voice /usr/local/bin/$p
done
```

Back to Python:

```
for p in labyrinth-ask-sarina labyrinth-sarina-checkup labyrinth-sarina-speak-voiced; do
  sudo rm -f /usr/local/bin/$p
  sudo install -m755 /usr/local/lib/labyrinth/python-voice/$p /usr/local/bin/$p
done
cd ~/Documents/Github/Labyrinth_OS && git switch main
```

(`/usr/bin/sarina-voice` can stay; nothing uses it once the links are gone. `makepkg -sfi` on main builds sarina-git without it.)

What I test after switching:

1. Super+S: a question about the computer ("why is the fan loud"), small talk, a joke and then "another one", a laugh at a joke
   in the same conversation (it should land in `Entities/Inside jokes.md`). The heard line, the answer on the card and her
   voice should be as before, a little sooner. With `LABYRINTH_VOICE_TIMING=1` in `sarina.env`, the `route=` and `prefetch=`
   numbers in `$XDG_RUNTIME_DIR/labyrinth-sarina/timing.log` should drop by about 0.05.
2. A crash notice's "Ask Sarina" (crash a throwaway program, for example `sh -c 'kill -SEGV $$'`): her answer appears.
3. Settings > Assistant: switch "Notice how I sound" off and on and ask once each way; pick a voice and press "Hear her voice"
   (that sentence goes through the voice client); switch the daily check-up on and run it once:
   `systemctl --user start labyrinth-sarina-checkup.service`, then today's note in `Daily/` and
   `journalctl --user -u labyrinth-sarina-checkup -u labyrinth-sarina-held` (no "Traceback").

## After the switch (2026-11-11)

The switch is in Labyrinth_OS main (4ecd342, branch deleted), so the Rust programs are the programs; the Python originals stay
in Labyrinth_OS's history.

### The recorded answers

The tests in `packaging/voice/tests` no longer need the originals: `tests/run.py --record --originals DIR` ran every test
against the Python of Labyrinth_OS `1c905fe` once and wrote what it answered (results, output, exit status, every call to a
stand-in program, every file left behind) to `testdata/recorded/`, one file per test, 71 for the 84 tests (thirteen need
none: six check what only the port does, telling the core what was said and a check-up that meets a byte that is not
UTF-8; two compare with Python's own library; five are the harness's own, of the names the clock is written by and of
the calls that run at the same time).
`cargo test --features testhook` runs the tests against
the Rust and compares with the recordings; a test without a recording, or a recording without a test, fails. As in the
core's recorded referee the run happens in a made-up view of the system (its own user, mount, network and process
namespaces, a made-up home and PATH), so nothing of the computer reaches a recording, and the clock is written by name
(`{DAY}`, `{HH:MM}`, `{2 HOURS AGO}`) where a program reads the real one, so a recording holds at any hour of any day.
`cargo test` without the feature runs the plain Rust tests: the command line handed to the core (`tests/command.rs`),
the 75-word limit of a spoken answer (`tests/spoken_limit.rs`), list markers and markdown in a reply
(`tests/spoken_marks.rs`), think blocks in a reply (`tests/think.rs`), whole
spoken turns with a stand-in `sarina` written by the test (`tests/turns.rs`) and stopping speech with a stand-in
service and player (`tests/speak_stop.rs`). They hold what the port does on purpose where the Python did otherwise,
which no recording of the Python can hold.

Two tests run the program against the real core instead of a stand-in (`tests/real_core.rs`), through `sarina-rs`
(built in `rust/` with `--features testhook` and named by `SARINA_VOICE_TEST_CORE`) and stand-in model servers on free
loopback ports. One is a spoken conversation of two turns, with the server's address in `sarina.env` changed between
the turns: the follow-up is answered by the server configured now, with the conversation so far, and the first server
is not dialled again. In the other the model's first reply is all reasoning, cut off at the output limit before its
block closed: the core asks again, and the answer is spoken once and whole. Without the variable the tests do nothing and say so; CI builds the core and names it. The core is
first asked whether it stops at a lock that `SARINA_CONTAINED_PATH` names (a command that does not exist, a made-up
home, nothing on PATH): a build that does not is not run.

Where the Rust now differs from the originals on purpose, the test's recording was written again from the Rust with the
reason in it (`--regen TEST --why "..."`; `--list-changed` lists them): 26 tests, all for the two changes below (the
wording of the spoken-answer rule, and thinking off unless `LABYRINTH_VOICE_THINK` asks for it). With those two changes
made to a copy of the originals every test agrees, so none of the 26 is a defect of the port. Four of the 26 also hold a
change of 2026-12-09 ("Differences on purpose, 2026-12-09" below). Two recordings hold the change of 2026-12-11 ("List
markers are never spoken" below): `test_list_numbers_are_not_sentences` (written from the port for it alone) and
`test_computer_question_streams_with_guides_and_prefetch` (one of the 26).

Found while measuring: on my PC `~/.local/bin` comes first in the desktop's PATH, and it still held a Python
`labyrinth-ask-sarina` (and a dev `sarina`) from 2026-11-10. So Super+S ran those, not `/usr/bin/sarina-voice`: the voice test
of 2026-11-11 tried the old ask program. They have since been taken out of `~/.local/bin` (Labyrinth_OS docs/SARINA_VOICE.md, "The Rust programs").

The first changes that make the Rust differ from the originals on purpose (each Python original changed the same way, the 72
side-by-side tests pass again, except the one that checks the old wording):

- **Short spoken answers.** The spoken brief asks for one or two short sentences (about 30 words): the answer itself or the
  one thing to do, details only when asked. It was "at most three short sentences, about 60 words".
- **No hidden thinking for a spoken question.** `LABYRINTH_VOICE_THINK` now defaults to `off` (it was `computer`). Typed
  questions are as they were. Measured with typed questions and the voice path's `/no_think` (Labyrinth's timing log, median
  of 5, qwen3:8b): "What is the capital of France?" 2.46 s with thinking, 0.66 s without; "Is my system healthy?" (one
  tool) 15.3 s with thinking, 6.8 s without. In October thinking off made companion talk a little worse (A1 in the backlog);
  the answers are short now, and `LABYRINTH_VOICE_THINK=computer` or `on` in `sarina.env` brings it back.

- **What was said, for the core** (2026-12-08). For a spoken question, `sarina chat` and `sarina resume` are also given
  what was said in `SARINA_SAID` (the text `sarina route` gets); the Python never set it. The core judges
  `SARINA_CRYPTO=auto` and `SARINA_MATH=auto` on it instead of on the question argument, which carries the looked-up notes
  too (docs/CONTRACTS.md, "The spoken-question programs"). No Python original is changed for this one: the side-by-side
  tests check the variable on every spoken run (set for chat and resume and for nothing else, equal to what `sarina route`
  was asked) and then take it out of the comparison (`tests/parity.py`, `without_declared_difference`); with that check
  switched off, 21 of the 26 tests that run ask-sarina whole differ. `tests/test_ask_said.py` checks it on the port
  alone, with no Python original needed.
- **What it is about, for the core** (2026-12-11). With `SARINA_SAID` the port also sets `SARINA_SPOKEN_ROUTE` to `chat`
  or `computer`, the decision it already makes (`chat = !about_the_computer(...)`); the Python never set it. The core
  orders its system prompt by it, the persona first (docs/CONTRACTS.md, "The spoken-question programs"). The
  side-by-side tests check it beside `SARINA_SAID` (set on exactly the same calls, one of the two values) and take it out
  of the comparison (`tests/parity.py`, `without_declared_difference`); no recording changed. `tests/test_ask_said.py`
  (7 tests now) checks its values on the port alone.
- **Asked again, for the core** (2026-12-31). When the answer to a request for a joke is one told before, the program asks
  once more for the same words. That second call alone also gets `SARINA_SAID_AGAIN=1`, and the core then runs no add-on's
  prefetch a second time (docs/CONTRACTS.md, "The spoken-question programs"). The Python never set it; the side-by-side
  tests check it (on that call and no other) and take it out of the comparison; no recording changed.
  `tests/addon_turn.rs` runs it with the real core.
- **"Open Steam"** (2027-01-02). When the microphone heard the words (`LABYRINTH_VOICE_WHISPER_S` is set) and they hold a
  verb like "open", the program runs `sarina open-app` before anything else, after the echo check. What it prints is the
  answer, and no model is asked; otherwise the turn goes on as before, with `open_app` in its `--tools`
  (docs/CONTRACTS.md, "The spoken-question programs"). The Python had none of it; no recording changed. `tests/turns.rs`
  and `tests/command.rs` check it.
- **A note the model saved is still said** (2026-12-11). When the model of a spoken question saves a note and its
  answer leaves out what it saved, the core adds a short form of it after the answer, with where it was saved or that
  saving failed (docs/CONTRACTS.md, "The spoken-question programs"). The port reads it as more of the streamed answer;
  nothing in the port changed. `tests/spoken_note.rs` runs it with the real core (a failed write and a saved one).

### Differences on purpose, 2026-12-09

A review of the port found nine places where the Python's behaviour, kept faithfully, was wrong. I changed them in the
port; the Python originals are history and stay as they were. Each has tests of the port alone, named here.

- **Hidden reasoning is never spoken.** The Streamer found out how much of the reply it had used by searching the reply
  for the last finished sentence. The search started before the think block, so a sentence of the answer that also stood
  in the block was found there: the place moved into the block, the block was no block any more, and the rest of the
  reasoning was spoken, shown, and kept in the talk log. The port counts what it used in the reply itself (`rx.rs`,
  `Outside`: for every part of the visible text, where it ends in the reply), so the place never lands in a
  block. Three more things about blocks differ: a block that opens its own tag again inside itself ends at the close of
  the outer one (the Python ended it at the first close and spoke what followed; a tag opened again and never closed
  keeps the block open, so that answer is not spoken at all: silence is the safe side); a close in another casing ends
  its block (`<Think>` ... `</think>`); and an answer that is not streamed (a joke, `LABYRINTH_VOICE_STREAM=0`) is cut at
  a tag that is never closed, as the streamed one always was (the Python spoke the unfinished reasoning there).
  A draft-withdrawn marker starts the corrected draft wherever it stands, inside reasoning the draft left open too, as
  in the Python: the core drops the marker's character (U+001E) from the model's text before it reaches standard
  output, so every marker in the stream is the core's own, written between two drafts, and what follows it is the next
  draft, never the rest of the reasoning. The generated replies of `tests/test_text_fuzz.py` are held to the Python's
  recorded answers in full.
  `tests/think.rs` (every way of cutting the reply in two, a byte at a time, nested, unclosed, other casings, an answer
  that quotes its reasoning, a draft withdrawn while its reasoning is open, 40 KB of reasoning that never closes read in
  well under a second: a block left open is read once, not again with every piece that arrives), `tests/think_fuzz.rs`
  (thousands of generated replies, each arriving in several ways), `tests/turns.rs`.

  A block is `<name>` ... `</name>`, the name letters, digits and `_` (so `<thinking>` and `<reasoning>` are blocks
  too); the tags are read as written. A tag with a space, a line break or an attribute in it (`<think >`), one written
  with `&lt;`, and markers of another shape (`<|begin_of_thought|>`, `[THINK]`) are text, as they were in the Python.

  One case is left, and only a reply that is not streamed is safe from it: reasoning that arrives without its opening
  tag. A chat template that opens the think block itself (the block is already open when the model starts to write)
  sends the reasoning, then `</think>`, then the answer. A whole reply is cut at that close, as the core cuts it. A
  stream cannot tell such reasoning from an answer until the close arrives, and by then its finished sentences have
  been spoken, up to the 75 words; `/no_think` (the default for a spoken question) does not help with a model that
  cannot leave its reasoning out. It needs both: a model with such a template, and a model server that leaves the
  reasoning in the reply's text. A server that hands the reasoning over apart from the text (`reasoning_content`), or a
  model that writes its own `<think>`, does not have it.
- **The 75-word limit ends the answer.** The Streamer left out a sentence that did not fit and went on, so a later,
  shorter sentence was spoken: "First ... . Second ... . Then format it." without the step before it. Now nothing is
  spoken after the first sentence that does not fit, as `shorten` does for an answer that is not streamed. A draft
  withdrawn by the core starts the count again, and the first sentence of the corrected draft is always spoken, so the
  apology is never the last thing said. `tests/spoken_limit.rs`.
- **The tone is kept.** `sarina-tone` runs while the vault is searched (above), and its 5 seconds were counted when it was
  read, after the lookups: when those took longer (the embedding model loading, 6 s), an answer it had given in 2 ms was
  thrown away. Its output is now collected from the start and its limit runs from the start, as the Python's did.
  `tests/turns.rs` (a lookup of 6 s; a tone program that hangs).
- **Stopping speech stops it.** `labyrinth-sarina-speak-voiced` is stopped with SIGTERM. The Python (and the port) died
  at once and left the player playing the sentence to its end, and the sentence files and `speech.env` in the run folder
  until I logged out. Now the player runs in a process group of its own; on SIGTERM, SIGINT or SIGHUP the group is ended
  (and killed if it has not ended after two seconds), the files of the sentences already received and `speech.env` are removed, and the exit status is 128 + the signal. If
  the program is killed outright the kernel ends the player (the parent-death signal), and `sarina-voiced` removes what
  a caller left behind once it closes the connection, and at its start what an earlier run of the service left.
  `tests/speak_stop.rs`; `packaging/voiced/src/server.rs` (tests).
- **Bad data is skipped.** Five things ended a turn with exit 1 before Sarina was asked, and the caller then said "Sarina
  could not answer". An observation in `Entities/About <name>.md` whose date is no date ("2026-02-30") now counts as not
  recent: it is used when seen twice, else left out. A program's output with a byte that is not UTF-8 (`sarina-tone`,
  `vault-search`, and in the check-up `df`, which prints a mount point's bytes as they are, and `journalctl -k -o cat`)
  is read with U+FFFD in its place; the check-up ended before it wrote down when it last ran, so it failed again every
  day. `route-cache.json` or `embed-cache.json` holding JSON that is not an object is a damaged cache and is replaced,
  as one that is not JSON always was, and a cached route that is not a list of names is asked again. An embedding
  server that sends fewer vectors than texts, or vectors that are not numbers, costs the turn the embeddings only: the
  observations that share a word with what was said stand. A note or settings file with a byte that is not UTF-8
  (`Persona.md`, the About note, a guide, the jokes and inside jokes, `sarina.env`, the voice rules, a conversation's
  last turn) is read the same way, U+FFFD in the byte's place, where it ended the turn too; the file itself is left
  as it is. `tests/turns.rs`, `tests/test_checkup_bytes.py`, `src/checkup.rs` (test).
- **A question is never a flag.** `sarina chat QUESTION --cwd ...` let the core read a question that starts with "-" as
  a flag: "- Is my disk full?" (whisper writes such a dash) ended with "flag provided but not defined" and nothing was
  said, and a typed `--allow-shell` was a flag. The port writes `sarina chat FLAGS -- QUESTION` and
  `sarina resume FLAGS -- SESSION QUESTION` (`-stream` among the flags), and `sarina vault-search --path VAULT --
  QUESTION`; the helper's `voice-chat` does the same on a resumed turn. `sarina route` takes its arguments as the
  question and needs none. `tests/command.rs`, `tests/turns.rs`.
- **An echo is turned away first.** Sarina's own voice coming back through the microphone was noticed after the route,
  the tone, the vault lookups and the laugh note: when the echoed words matched a laugh ("that's funny"), a line went
  into `Entities/Inside jokes.md` though nobody had laughed. The echo is now checked before anything else: nothing is
  started and nothing is written. A real laugh that repeats most of Sarina's sentence is an echo too, as it always was
  (exit 3), and no longer leaves a note. `tests/turns.rs`.
- **One vault per turn.** The day's note (`sarina daily-report`, for "how is the system") was read from the vault
  `sarina.env` names even when the environment named another, while every other lookup of the turn used the
  environment's. It uses the environment's first now, like the rest. `tests/turns.rs`.

One more came from a later look at how the programs write the vault:

- **The talk log and the check-up's line stay in the vault.** `Talks` and `Daily` were made and written wherever a link
  under that name led, so a link in the vault chose where what was said went. The folder is now opened once, below the
  vault, and held: a folder of the vault's own or a link that stays inside the vault is written to, and a link that
  leads out of the vault, or nowhere, gets no talk line and no check-up line (the check-up says so on its error
  output and goes on), which is the core's rule for the day's note. The files are reached through the open folder, so
  a link put under the folder's name after the check changes nothing; a talk log that is itself a link, or anything
  but a regular file, is not added to. The day's note is read the same way before the line is put in: a note that is
  a link is not read (what it points at would have been copied into the vault) and a named pipe is not waited on;
  either is replaced by a note of the vault's own. `src/vaultdir.rs`, `tests/vault_links.rs`.

### Differences on purpose, 2026-12-10

- **The conversation marker is there from the first question.** Heimdall holds its advisories while a marker
  `conv-ID.session` is fresh (docs/CONTRACTS.md, "The spoken-question programs"). The Python wrote a conversation's
  marker only after the first answer, so the first question was not covered, and a question without a conversation
  (typed, or spoken by the crash watch or the evals) left none. A conversation's marker is now made, empty, before the
  first question is passed on and names the session once a turn has made one (empty is "no session yet", as before);
  its time is made now (through the open file, never by name) before every later turn is passed on, so a follow-up
  after more than 10 minutes counts again; a question without a conversation gets `conv-once-PID-N.session` for as
  long as the program runs. A marker or last turn of more than 64 KiB is not used. A marker removed
  while the answer was written (the conversation ended) is not made again. Nothing under a marker's name, or under
  `conv-ID.session.last`, is followed when it is a link, waited on when it is a named pipe, or read or written when it
  is not this account's own regular file; a question whose marker is such a thing is asked as one without a
  conversation. The marker of a question without a conversation follows the core's rule for the folders too: the
  run-time folder and its `labyrinth-sarina` are opened without following a link and must be this account's (the
  folder is made, 0700, when missing), and the marker is made and removed through the folder's descriptor; where
  either folder is a link or another account's, no marker is written and the question is still answered, as with the
  core's `sarina chat`. `src/convmark.rs`,
  `tests/conv_marker.rs`. One recording was written again from the port: `test_option_spellings_that_work` (its
  `--conversation=abc` run makes no session, so the empty marker stays).
- **The joke log, the inside jokes and the security review stay in the vault too.** `Jokes`, `Entities` and
  `Security` were made and written wherever a link under that name led, as `Talks` and `Daily` were. They now go
  through the same open folder: a link that leads out of the vault, or nowhere, gets no joke line and no laugh line,
  and the security review is then kept where it goes without a vault (`$XDG_DATA_HOME/sarina/security-reviews`; the
  check-up says so on its error output, and the notification names that note). A joke log, inside-jokes note or
  security review that is itself a link, or anything but a regular file, is not added to, and one that leads nowhere
  is not made. Outside the vault (the timing log, the review kept without a vault) a line is likewise added only to a
  regular file, never through a link.
- **Today's Security note can no longer stop the check-up.** A link, a folder or anything else but a regular file under
  the name of today's Security note was an error that ended the check-up (exit 1) before it wrote down when it last
  ran and which findings it had seen, so every run that day ended the same way. Such a name is now left alone, the
  review is kept where it goes without a vault, one line on the error output says why, and the check-up finishes.
  `src/checkup.rs`, `tests/vault_links.rs`.
- **The joke and laugh lines take the folder's lock.** The Python took no lock; a vault write in `Jokes/` or `Entities/`
  rewrites its note through a new copy, so a line added while it did was lost. Both now hold the folder's lock (the
  core's, as the talk line does) from reading the note to adding the line. `src/ask.rs`, `tests/vault_links.rs`.
- **A day's note that is not UTF-8 no longer ends the check-up.** The check-up's line was put into the day's note after
  reading it as UTF-8; a byte that was not ended the check-up (exit 1) before it wrote down when it last ran, so every
  run that day failed. The note is now read as the core reads it, a byte that is not UTF-8 as U+FFFD, and the line is
  put in; as with `sarina daily-report`, which rewrites the note after every check-up, the rewritten note holds U+FFFD
  in that byte's place. `src/vaultdir.rs`, `tests/vault_links.rs`.

The recorded cases compare the calls to `sarina` in the Python's argument order: `tests/parity.py` (`python_order`,
`without_declared_difference`) checks on every call of the port that the flags end with "--" before the question and
then writes the call the Python's way, so everything else in it is still compared byte for byte. Four recordings were
written again from the port: `test_turns_of_one_conversation` (its third turn is an echo: no route, tone or
vault-search is asked and no route-cache entry is left) and the three of `test_ask_rules` (their stand-in writes its
arguments to a file in the order given).

### Differences on purpose, 2026-12-11

- **Earlier moments only when they are about it.** Before a spoken question that is not about the computer, the Python
  put up to three lines of the talk log, jokes and inside jokes that `vault-search` gave for it: one line of every note
  it found by keyword or by meaning, and a keyword hit's line is the first one holding any of the words (or the first
  line of the note). So a dinner question came with two talk lines about something else, and "hello there friend" with
  every line the search gave. Now a line is put there only when it shares a word with what was said (`ask::recall`,
  `ask::Topics`): words of three letters or more, by a rough stem ("dinners" and "dinner", "cooking" and "cook" are one),
  without the stop words, the talk log's own labels ("they said", "I said"), asking and thanking, numbers, and times (a
  day, "morning", "tonight", "weekend"). One shared word is enough: a spoken question is short, and a line about the same
  thing shares its thing ("my cat" and "how is my cat"). A line found only by meaning that shares no word is left out.
  What Sarina learned about the owner (the About note) is chosen with the same words: an observation that shares a word
  with what was said is used whatever its place in the note (only the 20 most seen were looked at, and only for the very
  same word, so "quick weeknight dinners" was missed by a dinner question); the comparison by meaning is still made for
  the 20 most seen only (one request a turn), and at most four are put before the question, as before.
  `tests/recall_floor.rs` (an unrelated question, a related one, near misses on a time and on the labels, an About note
  with more than 20 observations seen more often). Four recordings were written again from the port:
  `test_small_talk_gets_what_a_friend_would_know`, `test_the_same_question_asked_before_is_not_recalled`,
  `test_what_she_learned_is_known_but_forgotten_is_not` and `test_small_talk_with_what_she_knows_and_embeddings` (a made-up
  inside joke that shares no word with the cat questions, and the cat line for "hello there friend" and "why is my name
  funny again", are no longer put before them); the bodies of the first two check the new answer.

- **List markers are never spoken.** The Streamer cut the reply into sentences first and took the markdown out of each
  sentence after. A list number at the reply's start (where the cut found no space before it), on a line of its own,
  in bold, or at the start of the draft after a withdrawn one was a sentence of its own, and " 2. " at the end of what
  had arrived counted as a sentence's end: "1." and "2." were handed to the voice. Now the marks are taken out before
  the cut (`ask::unmark`, which keeps for every byte where it came from in the reply, so the place reached is still
  counted in the reply itself): a list marker at a line's start (a number of one or two digits with "." or ")", "-",
  "*" or "•", then a space or the line's end, and a marker in front of another), heading marks, `**`, `__`,
  backticks, `*stress*` and `_stress_` (only as a pair around words, so `snake_case`, `2*3*4` and `5 * 3` stay), a link or
  picture written `[text](address)` (its text stays; the address must start with a scheme, `/`, `#` or `www.`, so
  `[joking](so it is)` stays), a table's pipes (a row is said as its cells, ", " between them; the line under the
  heading row goes) and a rule (`---`). A list item without a full stop gets one when its line ends, so each item is a
  sentence as soon as its line is complete, not all of them at the answer's end. A marker with nothing after it is
  dropped with its line. And " 2. " at the end of what has arrived waits for the next word, as the cut of a whole
  answer always did, so "Version 2. Then restart it." is one sentence however it arrives. A number inside a line
  is no marker ("Version 2.", "3.5 cups", "5.30", "2026 was", "-5 degrees"); a line that starts with "2. " is read as a
  list item, as markdown reads it. `flatten`, for an answer that is not streamed, uses the same rules.
  `tests/spoken_marks.rs` (a numbered list, bullets, headings, marks, links, a table, the numbers that stay, a marker
  cut across pieces, a withdrawn draft that starts a list again, a whole spoken turn of a list question streamed and
  not). The generated texts and replies of `tests/test_text_fuzz.py` that meet one of these are held to the rule
  instead of the Python's answer: 31 of the 700 texts for `flatten` and 32 for `clean_sentence` differ only in list
  markers standing alone (9 and 11) or a heading's full stop ("A heading is a sentence of its own" below); 98 of the 300 replies differ from the first place a marker may stand (until there they are
  compared feed for feed; 91 for a marker, 47 of them only because of the wait after " 2. ", the rest for a heading), and in 21 of them the Python spoke a
  marker alone; the port speaks none in all 300.

  The length of a spoken answer is left as it was: the cut at 75 words (above). The spoken brief asks for about 30
  words, but a cut nearer 30 would drop the steps of a list answer, which are spoken and not shown anywhere else.
- **A Security that cannot be opened no longer stops the check-up.** A plain file under the name `Security` in the vault,
  or a `Security` folder this account may not enter, was an error that ended the check-up (exit 1) before it wrote down
  when it last ran and which findings it had seen, so every run ended the same way until the name was cleared. The name
  is now left as it is, the review is kept where it goes without a vault, one line on the error output says why, and
  the check-up finishes. `src/checkup.rs`, `tests/vault_links.rs`.
- **A Daily that cannot be opened or written no longer stops the check-up.** A plain file under the name `Daily` in
  the vault, a `Daily` folder this account may not enter, or one it may not write to (so today's note cannot be written
  anew) was an error that ended the check-up (exit 1) before it wrote down when it last ran and which findings it had
  seen, so every run ended the same way until the name was cleared. The name and the note are now left as they are,
  the check-up's lines are kept where they go without a vault (`$XDG_DATA_HOME/sarina/daily`, next to the security
  reviews kept there), one line on the error output says why (once a run, though a run with a finding writes two
  lines), and the check-up finishes. `src/checkup.rs`, `tests/vault_links.rs`.
- **The security review takes the folder's lock.** The Python took no lock; a vault write in `Security/` rewrites today's
  note through a new copy, so a review added while it did was lost. The review now holds the folder's lock (the
  core's, as the joke and laugh lines do) while it adds to today's note. `src/checkup.rs`, `tests/vault_links.rs`.
- **A held file is asked back through Heimdall's API** (2026-12-22, SAR-256). The Python left a file in
  `/var/lib/heimdall-requests`, a folder any account could write to; Heimdall no longer reads it and takes it away. The
  check-up (`--held`) now sends the same JSON to `POST /v1/quarantine/requests`, on the address it asks for the held files.
  It says "asked Heimdall to release" only for a request Heimdall took. A refusal (too many wait), a Heimdall from before the
  endpoint or none at all is no error: nothing is said, and the next check-up asks again. The reason is cut to 250
  characters, which always fit Heimdall's limit, and control characters are written as spaces.
  `LABYRINTH_HEIMDALL_REQUESTS` is gone with the folder. Three recordings hold the change and two are new, written from the
  port (`--list-changed`); the other recordings of the whole check-up were written again from the Python, without that
  variable in the environment the tests give. `src/checkup.rs`, `tests/test_checkup.py`.

### Differences on purpose, 2026-12-22

- **What is kept for the session stays in this account's own folder (SAR-239).** `route-cache.json`,
  `embed-cache.json`, `timing.log` and `speech.env` were written by their path in `$XDG_RUNTIME_DIR/labyrinth-sarina`, so
  a link put in place of that folder, or of one of the files, chose where they went. They now go by the rule of a
  question's marker (2026-12-10): the run-time folder and its `labyrinth-sarina` are opened without following a link and
  must be this account's, and each file is reached through the open folder. A cache and `speech.env` are written as a new
  file that takes the name's place, so a link under the name is replaced and what it points at left alone; a cache that
  is a link is not read; a line of `timing.log` goes only into a regular file. Where the folder is a link or another
  account's, a question is answered with nothing kept, and `labyrinth-sarina-speak-voiced` says nothing and exits 1, so
  the caller speaks with its other voice. `src/vaultdir.rs` (`in_runtime`), `tests/run_files.rs` (a test for each file).
- **A piece of the reply is read once (SAR-223).** The Streamer looked through everything after the last finished
  sentence again at every piece, so 40 KB without a sentence's end took 51 s in a release build. What stands outside the
  blocks is now kept as it arrives (`rx::Outside`), a piece that cannot end a sentence is not looked at further
  (`Streamer::may_end`), and text in which no sentence can end any more, whatever comes, is not looked at again
  (`settle`). The sentences are the same, and each is ready at the same piece. `tests/stream_once.rs`: 40 KB of each of
  19 texts in under a second in a release build (15 to 180 ms measured), and made-up replies cut at random places against
  a plain Streamer that reads all of it again each time, as the old one did.
- **A terminal gets no control characters (SAR-150).** What these programs and the helpers (`memory-search`,
  `voice-chat`) print of a model's answer, a saved conversation or an error is shown as text when standard output or
  standard error is a terminal (`\x1b` for the character that starts a terminal's commands), by the core's rule
  (docs/RUST_PORT.md, "A terminal gets no control characters"). A pipe gets every byte as before. `src/screen.rs`,
  `tests/terminal_text.rs`, `packaging/helpers/tests/terminal_text.rs`.
- **An abbreviation does not end a spoken sentence (SAR-221).** "Dr.", "Mr.", "St.", "etc.", "approx." and their like
  (`rx::SHORT`), and single letters with full stops ("e.g.", "p.m.", "U.S."), were a sentence's end, so the voice stopped
  after them and began anew. They no longer are, in the Streamer, in `shorten` and in the voice service's own cut
  (`packaging/voiced`, which uses the same `rx::is_short`). The end of a line or of the answer still ends the sentence.
  Where such a word does end one within a line ("at 5 p.m. Then go."), the two are handed over as one. "No." is not in
  the list: it is an answer. A delivery tag after one ("e.g. [joking] ...") still starts a sentence, so it holds for
  what follows. 75 of the service's 800 recorded cuts differ for it; they are held to the same words and deliveries.
- **A heading is a sentence of its own (SAR-222).** One without a full stop gets it when its line ends, as a list item
  does; the Python ran it into the next line ("Steps Stir it."). One that ends in a colon leads into what follows, as
  before. Both in `tests/spoken_marks.rs`.
- **Plainer texts (2027-01-01, SAR-271).** The help of `labyrinth-ask-sarina` and the check-up's notifications are worded
  anew (`packaging/voice/src/argparse.rs`, `checkup.rs`); five recordings hold it (`--list-changed`). An echo of
  Sarina's own voice has no answer on stdout any more (LAB-293): `labyrinth-ask-sarina` exits with 3 and says why on
  stderr, and Labyrinth's `labyrinth-sarina-ask` says once that nothing was understood. Both used to say it. `tests/turns.rs`.
- **The gaming setup once a week (SAR-62).** The check-up asks `labyrinth-gaming check` when its last answer is a week old
  (`gaming` in `checkup.json`, a date) and puts its WARN and FAIL lines into the day's note as one line ([VAULT.md](VAULT.md),
  "The day's note"). The Python had nothing like it; no recording changed. `src/gaming.rs`, `tests/gaming_note.rs`.

## Not ported, on purpose

- `-warm` runs while I am still talking, and `-setting` is not on the spoken path: no gain. (`labyrinth-sarina-ask` and
  `labyrinth-sarina-speak` are ported in Labyrinth_OS's labyrinth-tools.)
