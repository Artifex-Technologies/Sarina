# Add-ons

An add-on is a package that gives Sarina one more thing to do, without making the core bigger for everyone who does not
want it. Each folder here holds the files one add-on's package installs; the program behind it lives where its code
belongs (the Tarot add-on's is `rust/tarot`).

| Add-on | What it brings | Program |
|---|---|---|
| [tarot](tarot) | readings with my own cards, a card of the day, a journal, lessons and quizzes | `rust/tarot` (`sarina-tarot`) |

## What an add-on is made of

| File here | Installed as | What it is |
|---|---|---|
| `<id>/<id>.json` | `/usr/share/sarina/addons/<id>.json` | the add-on file: what the add-on is called, when a turn belongs to it, and what it brings |
| `<id>/skill/<name>/SKILL.md` | `/usr/share/sarina/skills/<name>/SKILL.md` | a skill: the flow Sarina follows with the add-on's tools |
| `<id>/*.desktop` | `/usr/share/applications/` | a menu entry for a window the add-on has, hidden (`NoDisplay=true`) when the window only follows along |
| the program | `/usr/bin/<program>` | an MCP server on standard input and output, and the prefetch command when there is one |

Everything is installed by the package manager, owned by root. An add-on never writes into Sarina's own configuration
and never needs an account or a network.

## The add-on file

One JSON object. Tarot's, in full, is [tarot/tarot.json](tarot/tarot.json).

| Key | Meaning |
|---|---|
| `id` | lower-case letters, digits and `-`, at most 32 characters; the same as the file's name without `.json` |
| `name`, `description` | what the add-on is called and what it does, for people: at most 60 and 200 characters |
| `ask` | the yes-or-no question that decides whether a turn belongs to the add-on, when its words alone do not |
| `words` | at most 16 words or phrases, each at least 4 letters and at most 40 characters, only ASCII letters and single spaces; one of them in what was said (without case, on word boundaries) gives the turn to the add-on |
| `mcpServers` | the add-on's MCP servers by name, in the shape of `mcp.json`: `command` (an absolute path under `/usr`), `args`, `timeout_seconds`, and `read_only_tools` |
| `enables` | sets of tools built into the core that the add-on switches on; `[]` when it has its own server |
| `voice.tools` | at most 64 tools a spoken turn may use when it belongs to the add-on, as Sarina names them: `mcp__<server>__<tool>` of its own servers, or a tool of a set it `enables` |
| `voice.prefetch` | a command (an absolute path under `/usr`, the same rule as a server's `command`, and at most 32 arguments) that does the plain step a spoken turn asks for, before the model; `[]` for none, and only with `voice.tools` |
| `voice.rule` | one short sentence (at most 200 characters) for the spoken rules when the turn belongs to the add-on; may be empty |

What a package may not say about itself is not in the file: no environment, no working folder, and no claim that a whole
server is read-only (Sarina ignores `env`, `cwd`, a server's `read_only` and `tools`, and `sarina doctor` names them).
`read_only_tools` lists single tools, and only tools that write nothing at all. Tarot lists one, `tarot_state`; every
other tarot tool keeps state, changes what the window shows, or starts the window.

Sarina reads the file only when it and its folder are root's and no one else may write them, and skips the whole file
when any field is out of shape: an unknown field, a field given twice, a text over its length or with a control or
hidden character, a `command` that is not the exact path of a program under `/usr` (outside `/usr/local`, no link on
the way) that root owns and no one else may write. `sarina doctor` gives each file a line: what it brings and which
package owns it, or the fixed reason it was skipped. docs/CONTRACTS.md "Add-on files" has every rule.

## The live marker

An add-on that is in the middle of something (an open reading, a quiz question waiting for its answer) says so with one
file: `$XDG_STATE_HOME/sarina-<id>/active`, or `~/.local/state/sarina-<id>/active` when the variable is unset. It holds
a Unix time as decimal digits and nothing else: until then, the next thing said belongs to the add-on even when none of
its words are in it ("another one", "that's all"). A time that has passed, or one more than 24 hours ahead, counts for
nothing. The folder and the file must be the account's own, neither of them a link. The add-on's program writes the file
from every way in: each tool call that is not read-only, the prefetch when it acted (not when it only
read), and any command its window runs.

Tarot writes a day from the start of a reading while one is open, and ten minutes from now after anything else.

## The prefetch

Sarina's core runs it, once, on the first message of a spoken turn that belongs to the add-on (by its words, its live
marker, or on `auto` Norn's yes to its `ask`), and only when one of its `voice.tools` is offered then. It runs in `/`,
with the environment the core gives any tool, with standard error discarded and in a process group of its own that is
killed after 5 seconds; it does not run while Heimdall's containment lock holds. The voice program never runs it.

The command gets what was said on standard input and prints either nothing or one JSON object on one line:

```json
{"ran": "mcp__tarot__tarot_card", "result": "Card 1 of 3: The Tower, reversed. ..."}
```

`ran` is one of the add-on's `voice.tools`: the tool the command ran in the model's place. `result` is that tool's
answer, and it is untrusted data like any tool's answer: the command writes no sentence of its own around it, and text
kept from an earlier turn appears nowhere else in the output. Printing nothing means the turn is handled as usual.

Sarina uses the answer only when it is exactly that shape: `ran` one of the add-on's `voice.tools` that is offered,
`result` not blank, at most 12,000 characters, without hidden characters, without the framing lines and with nothing
the security scan refuses. Anything else, more than 64 KiB, a failed exit or no exit in time adds nothing; nothing is
cut. A good answer goes before the message in a frame the core writes, which tells the model it is untrusted data.

## Testing an add-on

Tarot's tests are the model (`rust/tarot/tests/program.rs`). They check that the add-on file, the skill and the program
agree (every tool in `voice.tools` and in the skill's `allowed_tools` exists, `read_only_tools` matches the tools that
write nothing), and they play spoken turns the way the core handles them: a turn is the add-on's by its words or its
marker, the prefetch gets the words on standard input, and the marker's time is checked after each step.

```
CAP="systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0"
$CAP rust/scripts/nicecargo.sh test -j4 --locked -p sarina-tarot
```

## Known limitations

The prefetch runs for the first message of a spoken question only; a typed question never runs it, and neither does the
voice program's second try with the same words (when a joke had been told before). The rule and the
prefetch come with an add-on chosen at the message's start: a set that `load_tools` loads later in the turn brings its
tools, not its rule or prefetch.

## Using the Tarot add-on from a checkout

Build `sarina-tarot` (see `rust/tarot/README.md`) and name it in `~/.sarina/mcp.json` like any MCP server, with the
skill folder `addons/tarot/skill` in `~/.sarina/skills.json`:

```json
{ "mcpServers": { "tarot": { "command": "/absolute/path/to/sarina-tarot", "read_only_tools": ["tarot_state"], "timeout_seconds": 10 } } }
```
