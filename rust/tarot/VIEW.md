# The tarot window's contract

`sarina-tarot` (this crate) and the tarot window (`sarina-tarot-window`, built in another repository) share four things:
the view file the window draws from, the `close` order, the `begin` command the window runs, and the pid file the window
writes. This page is the exact shape of each. The code is `src/view.rs`, `src/menu.rs` and `src/store.rs`; the tests
there and in `tests/program.rs` hold the shapes.

## Where the files are

The state folder is `$XDG_STATE_HOME/sarina-tarot`, or `~/.local/state/sarina-tarot` when the variable is unset or not
an absolute path. `SARINA_TAROT_STATE` names another folder (tests use it). The folder has mode 0700 and every file in
it 0600. A file is written beside itself (under a name of the writer's own that ends in `.tmp`) and renamed, so a
reader never sees half of one and needs no lock. A writer holds an exclusive `flock` on the state folder itself while it
reads and writes: every tool call that is not read-only, the prefetch once it has a step to do, and `begin`. A program
that only writes `window.pid` or reads `view.json`, as the window does, does not take it.

| File | Written by | Read by |
|---|---|---|
| `view.json` | `sarina-tarot` | the window |
| `window.pid` | the window | `sarina-tarot` |
| `active` | `sarina-tarot` | Sarina's core (the live marker, see `addons/README.md`) |
| `reading.json`, `progress.json`, `notes.json` | `sarina-tarot` | `sarina-tarot` only |

Card pictures are optional: `<data folder>/cards/<card id>.png`, where the data folder is `$XDG_DATA_HOME/sarina-tarot`
or `~/.local/share/sarina-tarot`. The program never fetches them.

## view.json

One JSON object, indented with one space. The window only displays it: nothing in it is an instruction, and texts in it
(a question, a reflection, a summary) are what a person or a model said.

| Key | Type | Meaning |
|---|---|---|
| `seq` | integer | when the file was written, in Unix nanoseconds; it only grows, so a changed `seq` means a new view |
| `kind` | string | one of `idle`, `close`, `reading`, `menu`, `lesson`, `quiz`, `progress`, `daily`, `journal`, `settings` |

Each kind brings the members below and no others. A list is always a list (`[]` when empty), never `null`. A key marked
"optional" is left out when it is empty or false-by-absence; every other key is always there.

### `idle`

Nothing is in progress (a reading was set aside, or the spread menu was closed). No further members.

### `close`

The order to the window to close itself. No further members. `tarot_hide` writes it when the window is open; the program
sends no signal and talks to no window manager. A window honours it only when the view's `seq` is newer than the
window's own start. Before it starts a window, `sarina-tarot` replaces a `close` left in the file with what is in
progress (the open reading, the spread menu while it is up, else `idle`), so a new window never obeys an old order and
a window opened again in the middle of a reading shows the reading.

### `reading`: member `reading`

| Key | Type | Meaning |
|---|---|---|
| `spread` | string | `free`, `yesno`, `three`, `situation`, `mbs`, `relationship`, `horseshoe`, `celtic` |
| `spread_title` | string | the spread in words ("a Celtic Cross (ten cards)") |
| `positions` | list of strings | the spread's places in order; empty for a free pull |
| `question` | string, optional | the question asked of the reading |
| `mode` | string | `read` or `learn` |
| `cards` | list of cards | the cards drawn so far, in order |
| `last` | integer | index of the newest card in `cards`; -1 before the first |
| `finished` | boolean | the reading is complete |
| `summary` | string, optional | the overall reading in Sarina's words, once it was kept |
| `patterns` | list of strings, optional | what the cards have in common (finished readings) |
| `techniques` | list of strings, optional | elemental dignities and numerology notes (finished readings) |
| `suits` | object, optional | count per `major`, `wands`, `cups`, `swords`, `pentacles` (finished readings; only names that occur) |
| `elements` | object, optional | count per `fire`, `water`, `air`, `earth` (finished readings; only names that occur) |
| `quintessence` | card, optional | the quintessence card, with `position` "Quintessence" (finished readings with numerology on) |
| `yes_no` | string, optional | the yes-or-no convention's answer, for a `yesno` spread with its card |

A card:

| Key | Type | Meaning |
|---|---|---|
| `id` | string | the card's id (`the-tower`, `three-of-cups`) |
| `name` | string | the card's name ("The Tower") |
| `reversed` | boolean | drawn reversed |
| `position` | string, optional | its place in the spread |
| `keywords` | string | the short meaning, upright or reversed as drawn |
| `element` | string | `fire`, `water`, `air` or `earth` |
| `suit` | string, optional | `wands`, `cups`, `swords`, `pentacles`; left out for a major arcana card |
| `rank` | string, optional | `ace`, `two` ... `ten`, `page`, `knight`, `queen`, `king`; left out for a major arcana card |
| `major` | boolean | a major arcana card |
| `n` | integer | major arcana: its number, 0 to 21; minor: 1 to 14 (page 11, knight 12, queen 13, king 14) |
| `image` | string, optional | absolute path of the card's picture, when the data folder has one |

### `menu`: member `menu`

The spread menu: the person picks a spread by clicking it or by saying it.

| Key | Type | Meaning |
|---|---|---|
| `mode` | string | `read` or `learn`, kept for the reading that follows |
| `question` | string, optional | the question, kept for the reading that follows |
| `items` | list | the eight spreads in menu order: `id`, `title`, `about` (strings) and `positions` (list of strings) |

The menu order is `yesno`, `three`, `situation`, `mbs`, `relationship`, `horseshoe`, `celtic`, `free`.

### `lesson`: member `lesson`

| Key | Type | Meaning |
|---|---|---|
| `index`, `total` | integers | the lesson's number (from 1) and how many there are |
| `title` | string | the lesson's title |
| `facts` | list of strings | what the lesson teaches |
| `question` | string | the question that checks it |
| `visual` | string | the picture to draw: `structure`, `journey`, `suit:wands`, `suit:cups`, `suit:swords`, `suit:pentacles`, `numbers`, `courts`, `dignities`, `numerology`, `spreads`, `reversals`, `journal` |
| `highlight` | list of two integers | the major arcana to light up, from and to; `[-1, -1]` for none |

### `quiz`: members `quiz` and `progress`

| Key | Type | Meaning |
|---|---|---|
| `card` | card | the card asked about |
| `answered` | boolean | the answer was recorded |
| `result` | string, optional | `right`, `partly` or `wrong`, once answered |
| `meaning` | string, optional | the card's meaning, once answered |

`progress` is the member described next.

### `progress`: member `progress`

| Key | Type | Meaning |
|---|---|---|
| `known` | integer | how many of the 78 cards are known well |
| `cards` | list | all 78 cards in deck order: `id`, `name` (strings) and `box` (integer 0 to 5; 3 and above is known well) |
| `summary` | list of strings | the progress in sentences |

### `daily`: member `daily`

| Key | Type | Meaning |
|---|---|---|
| `card` | card | the card of the day, with `position` "The card for the day" |
| `date` | string | when it was drawn, RFC 3339 |
| `reflection` | string, optional | the look back on the day |

### `journal`: member `journal`

| Key | Type | Meaning |
|---|---|---|
| `entries` | list | the six newest entries: `title` (string) and `cards` (list of cards) |
| `recurring` | list of strings, optional | the cards that keep coming up |
| `card` | string, optional | the name of the card that was looked for, when the entries are only the ones with it |

### `settings`: member `settings`

| Key | Type | Meaning |
|---|---|---|
| `reversals` | boolean | reversed cards are read reversed |
| `courts` | string | `people`, `self` or `either` |
| `dignities` | boolean | elemental dignities are used |
| `numerology` | boolean | numerology and the quintessence card are used |
| `window` | boolean | the window opens by itself when something starts |
| `deck_name` | string | the name of the person's own deck; empty when none was given |

## window.pid

The window writes its own process id as decimal digits into `window.pid` when it starts and removes the file when it
ends. `sarina-tarot` treats the window as open only when `/proc/<pid>/exe` is exactly the file `sarina-tarot-window` in
the folder of its own executable (links followed). A reused number, or a program of the same name anywhere else, is not
the window.

## Starting the window

`sarina-tarot` starts exactly one program: the file named `sarina-tarot-window` in the same folder as its own
executable, with no arguments, no input or output, in a process group of its own. Nothing is looked up in `PATH` or in
the home folder and no environment variable names another program. It is started only when the session has a screen
(`WAYLAND_DISPLAY` or `DISPLAY` is set). When the file is not there, every tool works by voice alone and says nothing of
a window.

## The `begin` command

When a spread on the menu is clicked, the window runs the `sarina-tarot` beside it:

```
sarina-tarot begin SPREAD
```

`SPREAD` is exactly one of the eight menu ids. Anything else (another word, a second argument, different case, spaces
or a line end around it) prints a usage line on standard error, exits with status 2 and changes nothing. On success it
starts the reading with the mode and question kept with the menu, writes a `reading` view and the live marker, prints
what happened on standard output and exits with status 0.

While a reading is open with cards in it, `begin` starts nothing and leaves the reading and the view as they are: it
prints a line that begins `NOT STARTED: a reading is already open` and exits with status 0.
