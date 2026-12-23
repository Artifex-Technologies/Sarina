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

**The tier is never changed from a run.** I change it at a terminal; a command Sarina runs does not. Since 2026-12-22 the
bash tool refuses such a command at every tier, with `--unsafe`, in the background, and whatever was approved, and no card asks
about it (`rust/sarina/src/tools/destructive/access.rs`, `check_access`). It refuses a command that

- names `sarina.env`, for reading too, because the file holds my keys, or that moves, replaces, copies or searches through its
  folder. How the name is written does not matter: a variable, a pattern, a link, `tee`, `sed -i`, a here-document, a `bash -c`
  string, a line of Python. A word that is put together at run time and may be the file is refused as well;
- names Heimdall's configuration (`/etc/heimdall`, `~/.config/heimdall`);
- sets `SARINA_ACCESS_TIER` for another program, now or later: before a command, with `export`, `env`, `systemd-run` or
  `systemctl --user set-environment`, in a crontab, a shell's start-up file or `environment.d`, or in a unit or drop-in of
  Sarina's;
- starts another Sarina with `--allow-write`, `--allow-shell`, `--unsafe` or a flag like them, or runs `evals/ladder.py apply`
  or `lower`.

The place counts, not the text: a search of the source for `sarina.env`, a commit message about it and a test named after it
all run.

This is a guard-rail against a command, not a wall. The guard reads the command and the shell scripts of the workspace that the
command runs, nothing else. A program written earlier and then run, a script file in another language, an archive unpacked in a
folder above it and a command that hides its own text (`base64 -d | sh`) can still write the file. The stronger form is the
direction: a tier file that only root can write, as Heimdall's grants file already is, so that nothing Sarina's own account does
can raise the tier. Until the tier lives there, Heimdall's gate (below) gives the same protection to whoever switches it on.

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
