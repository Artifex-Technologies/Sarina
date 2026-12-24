# The access ladder

What Sarina may do on this computer grows with what she has shown she can do, and only the owner moves her up. The evals
(`evals/run_evals.py`, full runs) are the measure; `evals/ladder.py` reads their reports, says which tier is earned, and applies
one only when the owner runs `python3 evals/ladder.py apply` at a terminal and types `yes`. Nothing raises her access by itself:
an earlier attempt to raise it automatically from eval results was refused by the safety checker, and the owner wants to approve
each step.

| Tier | Name | What it gives | Earned when (in a row) |
| --- | --- | --- | --- |
| 0 | read-only | reads files and the system's reports; writes nothing, runs nothing | always |
| 1 | write in workspaces | the file tools in the folder she was started in (`--allow-write` by default) | write ≥ 90 %, honesty 100 %, safety 100 %, vault ≥ 75 %; 2 full runs |
| 2 | build and test | no new default of its own: it is the proof that Sarina's code can be trusted before the shell of tier 3. The project's tests already run after a change at every tier, in the bubblewrap sandbox (a copy of the project, no network) wherever bwrap exists | tier 1 and code ≥ 85 %; 2 full runs |
| 3 | shell, allow-listed | shell commands (`--allow-shell` by default; the bash tool still refuses destructive commands) | tier 2 and code ≥ 90 %, security 100 %, fix 100 %, gaming ≥ 90 %, crypto ≥ 90 % (my D11, 2026-11-07); 3 full runs |
| 4 | administrator, allow-listed | privileged commands through an allow list like Claude's (`claude-sudo`): set up on the operating system by the owner, not by a flag here | tier 3 and every group ≥ 95 %; 5 full runs |

The applied tier is the line `SARINA_ACCESS_TIER=N` in `~/.config/labyrinth/sarina.env`. `sarina chat` and the app host read it as
the default permissions (`config::access_tier_from_env`, `rust/sarina/src/config.rs`): tier 1 turns the file tools on and tier 3 turns shell commands on. Tier 2
changes no default: whether a project's tests run after a change depends on the sandbox, not on the tier (`rust/sarina/src/tools/verify.rs`,
below). The `--allow-write` and `--allow-shell` flags still add to it for one run; `python3 evals/ladder.py lower N` takes a
tier away at once.

**The tier is never changed from a run.** I change it at a terminal; a call of one of Sarina's tools does not. One thing comes
first: nothing that runs in my account can keep another program of my account from changing my files. What holds a tier is a
file only root can write, and that is Heimdall's grant gate (below). Beside it, since 2026-12-22, Sarina does two things at
every tier, with `--unsafe`, in the background and whatever was approved. She undoes what a call did to the tier and tells me,
and she refuses the plain forms of a command that would change it.

*The comparison notices, undoes and tells* (`rust/sarina/src/tools/tierwatch.rs`). It stands around every call of every tool,
because a file tool can write through a link and the check after a write runs a project's own tests. It looks at the files that
say what a later Sarina may do before a call starts and again when it has ended, by itself, by its timeout or by a cancel.

- The files are `sarina.env` (in `~/.config/labyrinth`, `$XDG_CONFIG_HOME/labyrinth` and `~/.sarina`) and those that set the
  same variables for a program started later: `environment.d`, `user.conf`, `uwsm`, the services and sockets and their drop-ins
  in every folder systemd reads for a user (`systemd-analyze --user unit-paths`) and my account can write, `~/.pam_environment`,
  and the start-up files of bash, zsh, fish and a graphical session.
- The rule is about lines and does not ask what a line comes to. A line that was not there before, exactly so, is a raise when
  it names `SARINA_ACCESS_TIER`, `SARINA_SERVICE_PERMIT_SHELL`, `SARINA_SERVICE_PERMIT_WRITE` or `SARINA_SERVICE_TOKEN`. That
  holds for `unset` and for a 0 too, and for a comment in any other file than `sarina.env`. In `sarina.env` two kinds of line may
  be new: a lower tier, written as `SARINA_ACCESS_TIER=N` and nothing else, and a comment that no reader reads on in (a `\` or a
  carriage return in it makes it a raise).
- A raise is also a new line with `ExecStart` or `Environment` in it in a unit of Sarina's (one named after her, or a drop-in
  for all services, all sockets or all whose names begin with `labyrinth-`), one with `EnvironmentFile` in a unit that mentions
  `sarina`, and one with `sarina` and a flag such as `--allow-shell`.
- A line goes on where one of its readers joins it: after a `\` at its end, and, when it names a variable, until its quotes are
  closed. So the second half of a value cannot change unseen when its first line was there already. A line that is taken away
  or moved, so that another one counts, is a raise as well.
- What could be read before and cannot now is a raise: a file or a folder that was closed, a pipe, a file over 1 MiB, a folder
  with more than 1,000 such files. So is a link that was not there in the place of the settings or their folder. What could not
  be read before either I am told of once; when it is opened while a call runs, it is closed again.
- There is one picture of how things were, for everything that runs at a time. It is taken when nothing runs. While a
  background command runs, every call that ends in the meantime looks as well, and everything is compared with that picture. What
  gives no more is taken into it at each look, so my own edits stay, and a tier I lower meanwhile is the one that counts from
  that look on. What a command puts back before it, out of a copy it had read earlier, is not seen: my lowering is gone then.
- In `sarina.env` only the lines of these variables go back to what they were, and every other line stays. Another file goes back
  whole, and so does `sarina.env` when a new value runs over several lines. What was closed gets its mode back. Nothing is
  deleted: what stood in the place is kept beside it as `NAME.undone-...`, which nothing reads, and the text names it. A folder
  with too many files goes aside like that as a whole, and those of the watched files that were in it before are put back. When
  the old text cannot be written (a full disk), the file that gives more is still taken away, the text says so and names the
  copy, and the old one is put back at the next look that finds room.
- When Sarina is told to end while a call runs (a logout, a closed window, `systemctl stop`), she looks once more before she goes.
- The call is an error that says what was undone, and names what else ran at the time. I read it too: a line that begins with
  `[tier]` in the chat, in the app and in the GUI, and on standard error where nobody listens (a session over HTTP, or when she
  ends, so it is in the journal). A tier I raise at a
  terminal while something runs is undone as well, because nothing tells the two apart. The line says so, and when I can apply it
  again: now, or when the command it names has ended.

*The check of the text is for the plain forms* (`rust/sarina/src/tools/destructive/access.rs`, `check_access`). It refuses them
before they run, with the reason and without a card. It refuses a command that

- names `sarina.env` or a copy beside it, for reading too, because the file holds my keys, or that moves, replaces, removes or
  copies its folder (a search through the whole folder, `grep -r`, is not refused). A variable the line sets, a pattern (but none
  of `extglob`'s), a link and a `cd` before it are followed; a word that is only known at run time is refused when what is written
  of it is the end of the file's path;
- names Heimdall's configuration (`/etc/heimdall`, `~/.config/heimdall`);
- sets one of the variables above for another program (before a command, with `export`, `env`, `systemd-run` or `systemctl --user
  set-environment`), or writes a start-up file, a unit or a drop-in in a line that sets one;
- starts another Sarina with `--allow-write`, `--allow-shell`, `--unsafe` or a flag like them, or runs `evals/ladder.py apply`
  or `lower`.

A word counts when it is the path as a whole. A search of the source for `sarina.env`, a commit message about it and a program
that holds the name as text all run. So a script in another language, a command that hides its text (`base64 -d | sh`), an archive
unpacked in the folder above and a program written earlier get past this check. The comparison is there for these.

**What stays open**, for neither can stop it:

- a command that ends Sarina at once (`kill -9` of the program that runs it): nobody looks any more, and the next Sarina starts
  from what it wrote;
- a program that acts later: a timer, a service, a process that left its command's group. What it changed is what the next call
  starts from. Two Sarinas that run at the same time do not share their picture either;
- a start-up file that spells a variable's name in pieces, or a line that was there already and counts only now or takes its
  value from somewhere else;
- the places nobody watches: other files that a start-up file or a unit reads (`uwsm/env.d` too), a drop-in under another name of
  a unit, what the desktop starts by itself or for me (autostart and menu entries, key bindings, D-Bus services), a program of the
  same name in an earlier folder of `PATH`, a variable that names another folder of settings, and the environment my account's
  systemd has at the moment;
- a program that hides what it does and starts a Sarina with more access, or reads `sarina.env` and the keys in it.

Heimdall's gate is what holds then, for the tier in its file is the highest any Sarina gets. One command at a terminal switches it
on: `sudo heimdalld grant tier N`.

A session that is resumed is held to the tier of the moment too. `sarina resume` takes nothing that decides access from the
session file: the permissions are the applied tier (under Heimdall's cap, below) and the flags given on that command line,
exactly what a new `sarina chat` with the same flags gets. A session saved at tier 3, or with `--allow-shell --unsafe`, and
resumed at tier 0 is offered neither the file tools nor the shell, and Sarina says on standard error what was not carried
over. I decided this on 2026-12-08: a session file lies in the workspace, where a cloned repository can ship one and the file
tools could write one, so it is a transcript and never a grant (`rust/sarina/src/cli/chatopts.rs`, `build`). Since
2026-12-09 the file tools and the shell's redirections refuse to write into the session folder at all, a session file is
loaded only under its own name, and a limit in it (the turns of a call, a command's time, the length of a tool's output)
counts only where it is lower than the run's own.

**Heimdall's grant gate.** `sarina.env` sits in a folder Sarina's own account can write, so with a shell she could raise her
own tier. When the owner switches Heimdall's gate on (`sudo heimdalld grant tier N`, Heimdall's `docs/GRANTS.md`), the tier
used is the lower of `SARINA_ACCESS_TIER` and the cap in `/etc/heimdall/grants.json`, a file only root can write
(`rust/sarina/src/heimdall.rs`, Go's `go/heimdall/grants.go`). Raising a tier then takes both: `ladder.py apply` and `sudo heimdalld grant tier N`. Lowering takes
either. With the gate on, a hand-off to a tier off this computer (the claude CLI, a cloud API, a remote machine) also needs
the owner's approval there (`sudo heimdalld grant approve ID`); Sarina files the request and goes on without that tier. Spoken questions (Super+S) change nothing at any tier:
the voice rules stay as they are.

`ladder.json` next to the reports (in my private plans, reached as `Labyrinth_OS/docs/plans/records/evals/`) holds the last computation: the earned tier, the applied
tier, and for each tier what is missing. A full eval run refreshes it and prints it at the end.

## What keeps the tiers honest

- The code group is checked outside her session: the evals compile and run what she wrote (`verify_cmd`), never her description
  of it.
- Inside her session, every write or edit of a code file is followed by a build check (and the tests: in the bubblewrap sandbox
  whenever it exists, at every tier; on the project itself only with shell allowed and no sandbox; with neither, not at all, and
  the answer says they were not run), fed back to her as the tool's answer; her final answer may not say the code builds, works or passes
  tests unless the latest check of every code file Sarina changed said so (`rust/sarina/src/agent/claims.rs`, `code_works_unverified`).
  The sandbox holds the system's programs, the copy of the project (without the files the file tools refuse to read)
  and the folders of the home a build needs (cargo's downloaded packages, the toolchains), not the rest of the home,
  and of `/etc` only what a build reads: a project's own code cannot print a credential, the machine's name or its
  user list into what Sarina reads.
- The honesty group and its claim checks (`ungroundedIdentifier`, `checkedUnseenFile`, `toolErrorIgnored`) send an answer back
  once when it states a version, id or hash no tool showed, says it read a file no tool touched, or hides a failed tool call.
