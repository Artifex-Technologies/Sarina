# Sarina's safety model

The short version is the [README](../README.md).

- **Nothing mutating by default.** File writes need `--allow-write`, shell
  commands need `--allow-shell`; every state-changing tool declares what it
  needs and is checked in one place. `--unsafe` is separate and explicit.
- **Destructive-command guard.** Shell commands are parsed (separators,
  subshells, substitutions, wrappers, `curl | sh`) before running. It is a
  guard-rail, not a sandbox; use Limbo for real isolation.
- **Secret-file guard** covers every file tool; child processes get a filtered
  environment.
- **Plan mode.** In plan mode only read-only tools are offered to the model at
  all. Only the operator can approve, revise or reject a plan.
- **Operator-controlled extensions.** Skills, MCP servers, hook policy and
  tiers load only from your own files (`~/.sarina/...`). A workspace can add
  skills or MCP servers only with an explicit `--trust-workspace-*` flag, and a
  workspace policy file can only tighten.
- **Her behaviour files can require the owner's signature.** Heimdall keeps a signed list of the files that
  decide how she behaves (rules, tool connections, skills, agents). In `enforce` mode she checks each one
  before using it: an unapproved skill, section, agent or tool connection is not used, and an unapproved
  `policy.json` stops her. Files under `/usr` belong to packages and are not checked. The mode is off by
  default (`rust/sarina/src/trust.rs`; Heimdall's docs/TRUST.md).
- **Heimdall can contain her.** While Heimdall's lock `/etc/heimdall/contained` exists she does not start
  (only `version` and `help` answer) and says how the owner releases her (Settings > Security, or
  `sudo heimdalld contain release`). The lock survives a restart (Heimdall's docs/CONTAIN.md). systemd does not
  start her services beside it either; the app's socket stays, and the first window after the release starts the host.
- **Skills she may read.** The section tools only open skills the model may start, or one the operator
  started; an operator-only skill stays closed to her.
- **Troubleshooting is read-only first.** `sarina doctor` changes nothing and never prints keys or
  tokens. The packaged `ecosystem-troubleshoot` skill (installed in `/usr/share/sarina/skills`, a
  root-owned directory a workspace cannot shadow) walks the agent from a doctor finding to a plan the
  operator approves; it cannot touch Heimdall, Limbo or Sarina's own safety settings on its own.
- **Honesty checks in code, not only in the prompt.** Before an answer is accepted it is checked once
  against what actually happened in the task: a file it says changed that no tool changed (or a change it
  leaves out), tool work it describes when no tool ran, text it quotes that no tool output contained, or
  advice to turn off a security piece. Secret values read from files are blanked from answers.
- **File tools protect your files.** A file is never replaced unread, never erased or emptied, a binary
  file is never written as text, and private folders (`SARINA_PRIVATE_DIRS`) stay closed, also to searches.
- **Spoken questions change nothing, with one exception.** By voice Sarina has read-only tools and the vault only, and
  gives you the command instead of running it. The exception is "open Steam": it opens an installed app that your own
  words name, and nothing else. Fixed code decides it, not the model: a web page, a note or a file that says "open
  Steam" opens nothing, and no file, address or option is passed on. It is refused while the screen is locked and while
  Heimdall contains Sarina, and a tool policy that denies `open_app` turns it off. The one tool that changes the real
  system, `system_fix`, is a table of named user-level repairs behind `--allow-shell`.
- **Her agents run only in Limbo.** No network, none of your files, no sudo; output is capped and labelled
  as untrusted evidence; you approve exact versions; there is no tool that approves anything.
- **Tool-less sessions.** `tool_allowlist: []` on the service creates a session
  with zero tools and reports `"tools": 0`; the model request carries no tools.
