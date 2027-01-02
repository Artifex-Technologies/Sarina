# The vault

Sarina's notes (the vault) are a folder of plain Markdown files with `[[links]]` between them (`SARINA_VAULT`, on Labyrinth
`~/Documents/Obsidian/Sarina`), a git repository: every change she makes is a commit, and so is one made in her window
(Memory, on Yggdrasil). Any text editor can change them, and Obsidian can open the folder. This is the map: what each folder is
for, who writes it, who reads it. Audited 2026-10-25.

## Folders

| Folder | Written by | Read by | Notes |
| --- | --- | --- | --- |
| `Persona.md` | the owner | every spoken question (`labyrinth-ask-sarina`: the first 2500 characters go in front of the question) | protected: her vault tools refuse to write it |
| `Home.md` | `sarina vault-init` once; the owner | people | protected |
| `README.md` | written for the owner | people | plain words on this map |
| `Guides/` | the owner, or Claude on their behalf | `labyrinth-ask-sarina` (`guides()`: the guide whose keywords match the question goes in front of it), `vault-search` | the one folder that most changes how she answers about the computer |
| `Playbooks/` | the owner | her, on a pentest or reverse-engineering task (`skill_section`, `vault-search`) | protected |
| `Entities/About <owner>.md` | `sarina reflect` (daily, from Talks) | `labyrinth-ask-sarina` (`relevant()`: observations seen twice or in the last week that share a word with a chat question or are close to it in meaning, at most four, in front of it) | the owner moves wrong lines under `## Forgotten`; a line that is her own voice heard back is never used (`insight.IsEcho`) |
| `Entities/Inside jokes.md` | `labyrinth-ask-sarina` when the owner laughed | `labyrinth-ask-sarina` (`recall()`: found by `vault-search`, kept when they share a word with the question, at most three lines) | |
| `Talks/YYYY-MM.md` | `labyrinth-ask-sarina` after every spoken exchange that was not about the computer | `sarina reflect`, `recall()`, `sarina vault-tidy` | one line per exchange: `- YYYY-MM-DD HH:MM \| they said: ... \| I said: ...` |
| `Jokes/YYYY-MM.md` | `labyrinth-ask-sarina` when she told a joke | `labyrinth-ask-sarina` (a joke told before is asked for again) | |
| `Daily/YYYY-MM-DD.md` | `labyrinth-sarina-checkup` (one `- HH:MM check-up:` line per run, one more for a security review, and once a week one when the gaming setup needs a look), `sarina daily-report` (the `## Status` and `## Numbers` sections) | `sarina daily-report --max-age` (a status question reads it when fresh), `sarina trends` | format below |
| `Security/YYYY-MM-DD.md` | `labyrinth-sarina-checkup` (the security-advisor skill's proposal for Heimdall's new findings) | the owner (one notification names the note) | she never runs the commands in it |
| `Lessons/`, `Decisions/`, `Projects/`, `Reflections/` | her vault tools while she works (`vault_write`), the lessons import, homework | `vault-search` (keywords, links, recency, meaning), `vault_read`; a lesson's `rule:` line when its `status:` is `active`: every session (below) | `Reflections/Lessons index.md` lists every lesson |
| `Homework/` | Claude or the owner, after walking her through a failed test (by day, with the owner; not at night yet) | the owner (each homework links the lesson it taught) | `Homework index.md` lists them |
| `Study/` | Claude for the owner; her learning log | `vault-search` | |
| `Tarot/Readings/YYYY-MM-DD.md` | the Tarot add-on (`sarina-tarot`) when a reading is finished | the owner, `vault-search` | each reading under `## HH:MM, <spread>`: the cards with links, and the interpretation the tarot journal has |
| `Tarot/Cards/<Card name>.md`, `Tarot/Progress.md` | the same | the same | every time the card came up, with a link to the day; what is known of the cards |
| `Inbox/` | the owner (any file) | `sarina vault-ingest` (daily, after reflect) → `Sources/` | originals untouched |
| `Sources/` | `sarina vault-ingest` | `vault-search` | |

Empty today and fine that way: `Decisions/`, `Projects/`, `Inbox/`, `Sources/`. She writes Decisions and Projects only from a
working session with the vault tools, which the owner has not had many of yet.

One writer at a time: a vault write holds an exclusive `flock` on the folder of the note it writes, and so does whoever
rewrites or adds to a file in `Daily/`, `Talks/`, `Jokes/`, `Entities/` or `Security/` (`sarina daily-report`, the
check-up's line and security review, `sarina vault-tidy`, the talk, joke and laugh lines `labyrinth-ask-sarina` adds),
from reading the file to putting the new one in place or adding the line (`rust/sarina/src/dirlock.rs`, `vaultdir` in
`packaging/voice`). A file edited by hand needs no lock: vault-tidy leaves a file alone that changed while it asked.

`sarina-tarot` writes `Tarot/` through the vault's own code (`Vault::change`), so the rules of `vault_write` about links,
hidden folders and the owner's notes hold for it too. It waits 0.3 seconds for the lock; what could not be written comes
with the next finished reading. It adds to what is in a note and rewrites only the parts between its own comments
(`rust/tarot/README.md`, "Notes in the vault"). It makes no commit: its notes are in the next one `vault_write` makes.

A `Talks`, `Daily`, `Jokes`, `Entities` or `Security` that is a link is written to only when it stays inside the vault:
one that leads out of the vault, or nowhere, gets no talk line, no day's note, no joke line and no laugh line, and the
security review is then kept outside the vault (`$XDG_DATA_HOME/sarina/security-reviews`). A note in one
of them that is itself a link is not added to; when today's Security note is such a link, a folder or anything else but
a regular file, it is left alone and the review is kept outside the vault as well (the check-up says so on its error
output and finishes). So is the review when `Security` itself cannot be opened (a file in its place, a folder this
account may not enter). A `Daily` that leads out of the vault or cannot be opened the same way, or today's note that
cannot be written anew (a `Daily` this account may not write to), is left as it is too: the check-up's lines go where they
go without a vault
(`$XDG_DATA_HOME/sarina/daily/YYYY-MM-DD.md`, the same `- HH:MM check-up:` lines, without front matter), one line on its
error output says why, and the check-up finishes.

What the owner never sees unless they look: `Daily/`, `Security/` (a notification names the note), `Talks/`, `Jokes/`. The
README in the vault says so.

## The day's note

```
---
created: 2026-10-25
source: labyrinth-sarina-checkup
tags: [daily]
---

# 2026-10-25

- 10:09 check-up: crashy crashed 2 times. [what she made of it]

## Status (16:40)

- Load: 0.9 on 24 cores (idle)
- Memory: 21 GB of 64 GB used (32%)
- Disks: / 47% used (458 GB free); /boot 11% used (1 GB free)
- Services: none failed
- Crashes today: 3 (crashy 2, spotify 1)
- Security: Heimdall: running kernel has no known holes; 1 package(s) with known holes (worst low); 2 setting(s) could be safer

## Numbers

- 12:00 | disk / 46%, /boot 11% | crashes 1 (crashy 1) | failed 0 | memory 30% | load 0.5
- 16:40 | disk / 47%, /boot 11% | crashes 3 (crashy 2) | failed 0 | memory 32% | load 0.9
```

- The check-up's lines stay above the status: the check-up inserts them there, and `daily.Parse` moves a stray one back up.
- Once a week the check-up asks Labyrinth's `labyrinth-gaming check`; what it warns about or finds broken is one line of its own
  ("The gaming setup needs a look: ..."), with no notification and no question to the model. Nothing is written when all passes,
  when a warning is only about something that isn't set up (it says "optional" or "yet"),
  when Steam or the program itself is not installed, or when it does not finish within 30 seconds. It asks nvidia-smi and
  vulkaninfo, which can wake a sleeping graphics card, so it waits for the next day's check-up while one sleeps or a game runs.
- `sarina daily-report` probes the computer (`daily.Probe`: /proc, `systemctl --failed`, `coredumpctl`, the kernel log,
  Heimdall's `/v1/audit`; about half a second, no model) and replaces the status section; every probe appends one numbers line
  (at most 48 a day). With `--max-age MINUTES` it prints the note's status instead when it is at most that old (5 ms).
- `sarina trends [--days N]` reads the last numbers line of each day (the day's highest crash count) and says what stands out: a
  disk at 90% or up 5 points over the period, a program that crashed on three or more days, services failed on the last day.
- The daily check-up refreshes the status after its own lines (`refresh_status`).

## Why: the repeated status question

"How's the system doing" is asked often. Before, each time ran two full `system-status` reports (every command of the
performance and services topics) before the model even started. Now the spoken-question script asks `sarina daily-report
--max-age 15` for a general status question: the note when fresh, a half-second probe otherwise. A specific question (a program
that crashed, the network, a disk) still gets its own report, and the model still has `system_status` for anything more.

## The talk log and what she learns from it

- `sarina reflect` reads new Talks lines, asks the model what they show about the owner, and keeps only observations whose quote
  is really in what they said. Lines that are her own voice heard back (the speakers were on; her answer came in through the
  microphone and was logged as the owner's words, 2026-10-23) are skipped first: `insight.IsEcho` marks a line that repeats most
  of one of her last answers, or is phrased the way an assistant talks ("I'm right here whenever you're ready", "your custom AI").
- `sarina vault-tidy [--older-than 30] [--yes] [--dry-run]` shows and, after a yes, removes from Talks: echoes (any age) and
  small talk older than the limit (greetings, thanks, acknowledgements, "how are things", "what time is it", a status check with
  a status answer). Never removed: a laugh, the owner's name, something they like or want, a decision or plan, people and pets,
  anything said at length. The removal is one commit, so it can be undone. What is said while the question stands is
  kept: after the yes each file is read again, and a file that changed in any way but by lines added at its end is left
  alone and named.
- The About note stays within the 12,000 characters a note may hold: when it is full, `sarina reflect` takes out the
  weakest observations (seen least often, then last seen longest ago) and names each ("pruned ..."). Lines written by
  hand go last, and the `## Forgotten` list is never touched. Where the vault is a git repository the lines taken out
  are in its history.

## Lessons she always sees (2026-11-04)

A lesson note can carry two front-matter keys: `rule:` (one sentence, general, not the answer to one test) and `status:`
(`proposed`, `active` or `retired`). `sarina lessons list` shows them; `sarina lessons digest` prints the active rules, which
are installed root-owned at `/usr/local/share/sarina/lessons.md`
(`sarina lessons --path ~/Documents/Obsidian/Sarina digest > /tmp/l.md && sudo install -m 644 /tmp/l.md /usr/local/share/sarina/lessons.md`).
Every session puts them in the fixed part of her system prompt (`rust/sarina/src/agent/prompt.rs`, Go's `go/agent/lessons.go`): at most 20 rules. The owner approves a
proposed lesson by setting `status: active` in the note, then the digest is installed again. Why: on 2026-11-04 she broke a
lesson she already had (decompile-explain), because lessons were only reached through `vault-search`.
