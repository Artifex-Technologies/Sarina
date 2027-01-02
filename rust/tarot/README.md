# sarina-tarot

Tarot for Sarina: readings with my own cards as I draw them, a card of the day, a journal, eighteen lessons and quizzes
that follow my progress. It is the program of the Tarot add-on (`addons/tarot`): an MCP server on standard input and
output that Sarina starts when a conversation turns to tarot, plus a few commands. It runs on this computer only and has
no network code.

I ported it from my Go program of the same name. The state files, their JSON keys and the tools' answers are the same,
so a reading, the progress and the journal carry over as they are.

## What it does

Sarina sees fifteen tools (`src/tools.rs`):

| Tool | What it does |
|---|---|
| `tarot_begin` | starts a reading with a chosen spread, or puts the spread menu up when none was chosen |
| `tarot_card` | records the card I said I drew and gives its meaning; in learn mode it asks for my reading first |
| `tarot_state` | the reading in progress (the one tool that writes nothing) |
| `tarot_finish` | closes the reading: every card with its place, and the patterns for the overall reading |
| `tarot_cancel` | sets the reading aside, or closes the spread menu |
| `tarot_undo` | takes the last recorded card back out of the open reading; a finished reading stays as it is |
| `tarot_lesson` | the next lesson of the course |
| `tarot_quiz`, `tarot_answer` | a quiz card picked by spaced repetition, and how well I knew it |
| `tarot_progress` | how many cards I know well, lessons done |
| `tarot_settings` | reversals, court cards, elemental dignities, numerology, the window, the name of my deck |
| `tarot_daily` | the card of the day and my look back on the day |
| `tarot_journal` | past readings, recurring cards, every time one card came up |
| `tarot_show`, `tarot_hide` | open and close the tarot window |

I never let the program draw a card: every card comes from what I said, parsed by `src/parse.rs` ("three of cups
reversed", "the hanged man upside down", "XIII").

The spreads: a free pull, a yes-or-no card, three cards (past, present, future; situation, action, outcome; mind, body,
spirit; you, them, the relationship), a horseshoe of seven and a Celtic Cross of ten.

## Commands

```
sarina-tarot                       the MCP server (protocol 2025-06-18, one JSON-RPC message per line)
sarina-tarot status                the reading in progress and the learning progress
sarina-tarot card WORDS            which card some words name
sarina-tarot voice-prefetch        the plain tarot step a spoken turn asks for (below)
sarina-tarot begin SPREAD          start the reading for a spread picked on the menu (the tarot window runs this)
sarina-tarot show                  open the tarot window
```

Any other first argument prints the usage line and exits with status 2.

### voice-prefetch

Sarina's core runs this before the model on a spoken turn that belongs to tarot. What was said comes on standard input
(or as arguments after a literal `--`). When the words plainly ask for one step, the program does it and prints one JSON
object on one line:

```json
{"ran": "mcp__tarot__tarot_card", "result": "Card 1 of 3: The Tower, reversed. ..."}
```

`ran` is the tool as Sarina names it; `result` is that tool's whole answer. Otherwise it prints nothing, and the turn is
handled as usual. It acts on: a request to pull cards while no reading is open (the spread menu goes up, or the reading
starts when a spread was named with it), a spread named while the menu is up, "never mind" while the menu is up, a drawn
card told during a reading in read mode, "take that card back" during a reading in read mode, and "stop" or "that's all"
during a reading. It never acts on lessons, quizzes,
the card of the day or questions, on more than 160 bytes, or on input that is not text. Words it does not act on change
no file.

"Stop", "stop talking", "be quiet" and "enough" during a reading only end the talking: the reading stays open, no file
changes, and the answer is given under the name of `tarot_state`. The next card goes on with it.

"Take that card back", "undo that card", "remove the last card" and "that was the wrong card, take it back" take the last
recorded card out of the reading, and said twice they take two. "Undo that" and "take it back", which name no card,
count only in the ten minutes after a card was recorded. In learn mode all of them are left to Sarina, who knows whether
the card was recorded yet.

Finishing, "never mind" and a spread are taken only when they are the whole of what was said: "okay, that's all",
"finish the reading", "we're done with the reading" end a reading and "done with the dishes", "end of the world" and
"finish my coffee" do not; "let's do mind, body, spirit" and "the celtic cross please" choose a spread and "what does the
future hold", "I'm thinking about my relationship" and "never mind" choose none. The menu's numbers ("number three") count
only while the menu is up.

A card is recorded only when every word of what was said belongs to the telling of one drawn card: words that lead in
("okay", "and then"), optionally the telling ("I drew", "I've got", "it's", "the next card is", "card two is"), the
card's name with "reversed", "upside down" or "upright" before or after it, and "please" or "this time" at the end. So
"the tower", "death reversed", "I drew the Sun" and "the next card is the three of cups" are recorded, and "what's the
temperature of the sun", "the sun is out today" and "I wish I drew the sun" are not. A major arcana's name with no draw
told and nothing said of how it lies ("justice", "the world", "that's the tower", "I have the star") is an everyday word
too, and a reading stays open for a day: it is a drawn card only in the ten minutes after the reading was started or
given a card (the time `reading.json` was written), while Sarina waits for one. Left to Sarina, who asks or makes
the `tarot_card` call: a question mark, a name that is only close ("towr", "the son"), a number or a rank alone
("thirteen", "queen"), the suits of playing cards ("ace of spades"), two cards in one sentence, a card that is already
in the reading, and everything in learn mode. Before "of" and a suit, "to", "too", "for", "ate" and "won" are the
numbers they sound like ("to of cups" is the Two of Cups). The whole rule, with the sentences it is tested on, is at the
head of `src/prefetch.rs`.

Text kept from an earlier turn (the question asked of a reading) only ever appears inside `result`. The program writes
no sentence of its own around it; the caller treats `result` as untrusted data.

## Where it keeps things

| Folder | Default | Files |
|---|---|---|
| state | `$XDG_STATE_HOME/sarina-tarot` or `~/.local/state/sarina-tarot` | `reading.json`, `progress.json`, `view.json`, `window.pid`, `active`, `notes.json` |
| data | `$XDG_DATA_HOME/sarina-tarot` or `~/.local/share/sarina-tarot` | `journal.jsonl`, optional card pictures `cards/<id>.png` |
| config | `$XDG_CONFIG_HOME/sarina-tarot` or `~/.config/sarina-tarot` | `settings.json` |

`SARINA_TAROT_STATE`, `SARINA_TAROT_DATA` and `SARINA_TAROT_CONFIG` name other folders; each must be an absolute path.
Without a home folder the program refuses to run a command that needs a folder. Folders are created with mode 0700 and
files with 0600.

The server, the prefetch and the window's `begin` can run at the same moment, and each reads a file, changes it and
writes it back. So whoever writes holds an exclusive `flock` on the state folder from before it reads to after it has
written (it waits at most five seconds for another writer, then goes on without), and each file is written beside
itself under a name of the writer's own before it is renamed into place.

`active` is the live marker: a Unix time until which the next thing said belongs to tarot. Every tool but `tarot_state`,
the prefetch when it acted (not for "stop" during a reading), and `begin` write it: a day from the start of a reading
while one is open, ten minutes from now otherwise.

`settings.json` holds `reversals`, `courts`, `dignities`, `numerology`, `window` and `deck_name`. No deck's name is
written into the program: `deck_name` is empty until I tell Sarina which deck I use, and "none" clears it.

## Notes in the vault

When Sarina has a vault (`SARINA_VAULT`, which Sarina's core hands this program), a finished reading also becomes plain
Markdown there, for the Notes app or Obsidian. The journal stays the source. Without a vault, or when its folder is not
there, nothing is written and nothing fails.

| Note | What is in it |
|---|---|
| `Tarot/Readings/YYYY-MM-DD.md` | each reading of the day under `## HH:MM, <spread>`: `- Past: [[Tarot/Cards/The Tower\|The Tower]], upright` for every card, then the interpretation |
| `Tarot/Cards/<Card name>.md` | under `## When it came up` one line each time: `- 2026-10-26 21:04, Past, upright: [[Tarot/Readings/2026-10-26\|<spread>]]` |
| `Tarot/Progress.md` | what `progress.json` knows: cards known well, lessons, and every card met so far |

Only names, places and the interpretation the journal has go in. The meanings from `data/` are not copied, and neither
are the question of a reading and my guesses in learn mode, because other turns can read the vault. A card of the day is
no reading and gets no note. An interpretation that Sarina's text check refuses stays in the journal only, and its note
says so.

What I write into these notes by hand is never lost:

- A reading and a card's line are only ever added: the reading at the end of the day's note, the line after the last such
  line and whatever is written indented under it. A note that was there before gets them at its end.
- The progress is written anew between `<!-- progress: ... -->` and `<!-- end of the progress -->`, and nothing outside
  the two is touched. What is written between them is replaced.
- A reading's interpretation stands between `<!-- reading <id> -->` and `<!-- end of this reading's interpretation -->`.
  When Sarina gives the journal her own words later, they take its place, but only while it is still what the program
  wrote.

`notes.json` says which vault the notes are in and up to which journal entry. So the readings from before the vault, or
from before this was built, are written once, with the first reading that is finished, and a note I delete stays away. A
note's folder that is in use for more than 0.3 seconds is left, and what is missing comes with the next finished reading.
Where a note may be written is decided by the core's own code for the vault (`Vault::change`): never through a link that
leads out of it, nor into my own notes there. This program makes no commit; in a vault
that is a git repository the notes are in the next one `vault_write` makes.

## The tarot window

The window is a separate program, `sarina-tarot-window`, that draws what `view.json` says. This program starts only the
file of that name in the same folder as its own executable; it looks nowhere else, signals nothing, and works by voice
alone when the file is not there. `tarot_hide` closes the window by writing a view of kind `close`; a window opened
again shows what is in progress, because `tarot_show` puts that view back in place of the order to close. The exact
shape of `view.json`, the pid file and the `begin` command are in [VIEW.md](VIEW.md).

`SARINA_TAROT_NO_WINDOW` (any value) keeps the tools from opening the window by themselves.

## What changed against the Go program

- `enable`, `disable` and `fetch-cards` are gone. The add-on file makes the program known to Sarina, and nothing here
  reaches the network.
- The window is found beside the executable only (the Go program looked in `PATH`, in `~/.local/bin` and at an
  environment variable), the pid check compares the whole path, and closing is a `close` view instead of a signal.
- `voice-prefetch` reads standard input and prints the JSON object above instead of a sentence for the model.
- `voice-prefetch` records a card only when the words tell of a drawn card (above). The Go program recorded the first
  card whose name was anywhere in a sentence said while a reading was open.
- `voice-prefetch` ends a reading, closes the menu or takes a spread only when that is the whole of what was said. The
  Go program ended a reading on words that began with "done" or "end", closed the menu for "cancel" anywhere, and took
  a spread from one word of it ("mind", "future", "relationship") anywhere in a sentence.
- "Stop" during a reading only ends the talking. The Go program finished the reading and put it in the journal.
- `tarot_undo` and the notes in the vault are new.
- `tarot_card` reads "to", "too", "for", "ate" and "won" before "of" and a suit as the numbers they sound like.
- While a reading is open, words about pulling cards ("let me draw a card") no longer put the spread menu up over it,
  and a question about tarot ("how am I doing with tarot"), a sentence that says no, and "play cards" without the word
  "tarot" never put it up.
- `tarot_begin` (and the window's `begin`) no longer replaces a reading that has cards in it: the answer says one is
  open, and Sarina asks whether to finish it, set it aside or carry on.
- One writer at a time (the lock on the state folder), and no shared name for the file written beside the real one:
  two programs at the same moment lose no card and no count.
- The live marker `active` is new.
- `deck_name` is a setting; the texts are general when it is empty.
- `tarot_state` no longer rewrites `view.json`, so it writes nothing at all. `tarot_cancel` also closes the spread menu.
- Lists in `view.json` are `[]` where the Go program wrote `null`.
- A request line longer than 1 MiB is skipped and answered with a parse error, and only the first 2,000 characters of
  a string argument are used.
- State files that were changed by hand do no harm: unknown card ids are dropped, numbers out of range are clamped,
  counts stop at the largest number instead of running over, and a reading or a menu whose time lies further ahead of
  the clock than it lasts (a day, ten minutes) is over.

## Build and test

From the repository's top folder, under the memory cap and nice as for the rest of the workspace:

```
CAP="systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0"
$CAP rust/scripts/nicecargo.sh build -j4 --release --locked -p sarina-tarot
$CAP rust/scripts/nicecargo.sh test -j4 --locked -p sarina-tarot
$CAP rust/scripts/nicecargo.sh clippy -j4 --locked -p sarina-tarot --all-targets -- -D warnings
```

The tests need no network, no model and no screen. The unit tests carry over the Go program's tests (each names the Go
test it came from) and compare every hand-written word matcher with the Go regular expression it replaced, over twenty
thousand generated phrases. `tests/program.rs` drives the built program from outside: spoken turns through
`voice-prefetch`, tool calls with Sarina's own MCP client, the window's `begin` with hostile arguments, and window
programs planted in `PATH` and the home folder that must not start. Every test uses made-up home, state, data and
config folders.

The only dependency is the `sarina` library of this workspace, for Go's JSON, text and time behaviour.

## Where the meanings come from

- `data/waite.json`: A. E. Waite, *The Pictorial Key to the Tarot* (1911, public domain), the upright and reversed
  meanings, taken from the Project Gutenberg text (#43548). Waite gives no reversed meaning for the Two of Cups; none is
  made up.
- `data/teach.json`: short modern keywords, suit, number and court meanings and the Fool's journey. This is my own text,
  written for this program.

Both files are built into the program.
