# Sarina's contracts with the other repositories

What other projects rely on from Sarina, one section each: what it is, who uses it, and where it is defined in the code.
The full wording of each, with its history and the rules on both sides, is in [ECOSYSTEM.md](ECOSYSTEM.md) (the section is
named in each entry). A change to any of these is a cross-repository change: update this file and ECOSYSTEM.md in the same
commit, flag the commit `CONTRACT:`, and tell the other side.

## The package's inputs (`sarina-git`)

- **What:** Labyrinth_OS's recipe builds this repository as it is. `rust/`, `packaging/{arch,helpers,voice,voiced,skills}`,
  `README.md` and `LICENSE` stay where they are.
  The binary answers to `sarina`, `sarina-gui` and `sarina-service`; the package also installs `sarina-tone`, `sarina-voice`,
  `sarina-voiced` and `/usr/lib/sarina/sarina-helpers`. A new run-time dependency must exist in Arch's repositories.
  The recipe builds and checks without any cargo feature (since 2026-12-09): the feature `testhook` of `rust/sarina`
  makes `SARINA_CONTAINED_PATH` and `SARINA_TRUST_DIR` name another Heimdall lock and signed list, for the tests and
  the differentials only, and must never be in a build that is installed. The recipe's check, `cargo test --release
  --test sarina_rs`, passes without it (its cases with a made-up lock are left out there).
- **Who uses it:** Labyrinth_OS (`packages/pkgbuilds/sarina-git`, both copies), LykanOS (installs the package from
  Labyrinth's repository).
- **Where:** `packaging/arch/PKGBUILD` (the reference recipe), `rust/sarina/src/bin/sarina-rs.rs` (the names it answers to).
  ECOSYSTEM.md section 1.

## Session files

- **What:** the agent's sessions as JSON in the shared folder `/var/lib/sarina/sessions/*.json` (the service writes them),
  messages as objects with a `role`; the API key is never written. `sarina doctor` checks the shape.
- **Who uses it:** Heimdall polls them (`agent_session_dir` in its config), and reads the file-writing tool calls'
  arguments by name (`write_file`, `vault_write`, `edit_file`, `forge_write`) for its watermark scan.
- **Read back as a transcript only:** `model_config` (`base_url`, `model`) and `runtime_config`'s `permissions`, `cwd`,
  `additional_working_directories`, `session_directory`, `scratchpad_root` and `escalation_config` record the run that
  wrote the file; nothing reads them back as a grant. `sarina resume <id>` runs with what a new `sarina chat` on the same
  command line gets (the flags given, the environment, the access tier under Heimdall's cap), so a caller passes
  `--allow-write`, `--allow-shell`, `--cwd`, `--add-dir` and `--session-dir` on every turn, as the spoken-question programs
  do. The server and the model are this run's too (`OPENAI_BASE_URL` or `--base-url`, `OPENAI_MODEL` or `--model`): since
  2026-12-09 a file that names another model server is not refused, the conversation continues on this run's server,
  the file's is never dialled, and one `[notice]` line on standard error says so (standard output is the answer alone,
  as ever), so a caller needs no `--base-url` after the address in `sarina.env` changes.
- **The rules are this run's (since 2026-12-09):** `system_prompt_parts`, `system_context` and the first message (the
  system message) record what the run that wrote the file was told. A resumed run sends the system message a new
  `sarina chat` on the same command line sends (so a caller passes `--system-prompt`, `--append-system-prompt` and
  `--tools` on every turn, as the spoken-question programs do) and saves it in place of the file's; a stored message
  in any role but `user`, `assistant` and `tool` is not sent and not saved again. The service's and the console's
  answers to a resumed chat begin their `transcript` with that message, as a new session's do. `runtime_config`'s
  `disable_claude_md_discovery` is not read back either (`--disable-claude-md` on the turn's command line).
- **Limits only ever lower (since 2026-12-09):** `runtime_config`'s `max_turns`, `command_timeout_seconds` and
  `max_output_chars` and `model_config`'s `timeout_seconds` are read back only where they are above nothing and at most
  what this run has without a flag (12 turns, 30 s, 12,000 characters, 120 s); any other value is this run's. A caller
  that wants more turns than 12 passes `--max-turns` on every turn, as it does the permissions (`--timeout-seconds`
  likewise); one `[notice]` line says when a file's turns were not carried over. A `temperature` outside 0 to 2 and a
  price below zero are not read back either, and a counter (`turns`, `tool_calls`, `usage`, `budget_state`) below zero
  counts as none, one above 2^53 as 2^53 (since 2026-12-10 also each tier's count under `plugin_state.compute_tiers.redactions`). `scratchpad_directory` is written, and read back only when it is the folder of the session's id under
  this run's scratchpad root; otherwise the run makes and reports that folder.
- **Schema and thresholds are this run's (since 2026-12-10):** `runtime_config`'s `output_schema`,
  `auto_snip_threshold_tokens`, `auto_compact_threshold_tokens`, `compact_preserve_messages` and the numbers of
  `context_management` (`notes_every_turns`, `notes_window_percent`, `clear_window_percent`, `clear_keep_recent`,
  `clear_min_tokens`) are not read back: a caller that wants them passes `--response-schema-file`,
  `--auto-snip-threshold`, `--auto-compact-threshold`, `--compact-preserve-messages` and `--notes-every` on every turn.
  The switches of `context_management`, which only turn work off, still are.
- **The tool sets a conversation used (since 2026-12-10):** `resume` keeps a set on `auto` (`SARINA_CRYPTO`,
  `SARINA_MATH`) on for a follow-up when a run of this account called one of its tools in that session, as noted while
  it ran in `$XDG_RUNTIME_DIR/sarina-used-sets/` (private to the account, gone at logout or a restart); the calls a
  session file shows open no set.
- **A file names only itself (since 2026-12-09):** a session is stored under an id of 1 to 64 letters, digits, `_` or
  `-` (every id Sarina makes is 32 hexadecimal digits), in `<session folder>/<id>.json`, and the `session_id` inside is
  that same id. `sarina resume`, `sarina memory-review`, the service's `resume_session_id` and the console take no other
  id and load no file that holds another: `resume` answers with exit status 1 and one line on standard error, before
  any file is looked at for an id that is refused (`sarina: cannot resume: session id "../x" cannot name a file: ...`)
  and before anything is sent or written for a file that holds another id (`sarina: cannot load session demo: the file
  holds the session id "other", not "demo": a session file names only itself`); the service and the console answer 404
  as for a session that is not there. A reader that copies or renames session files keeps the name and the id the same.
- **Not the model's to write (since 2026-12-09):** `write_file` and `edit_file` refuse a path in the run's session
  folder (by its path, under another name of the folder, and a hard link elsewhere to a file in it), `stego_clean`
  writes no cleaned copy there, and the bash tool refuses a redirection or `tee` into it (unless `--unsafe` allows
  destructive commands, as for its other checks); reading a saved session stays allowed. Since 2026-12-10 a session
  folder that is the workspace itself or a folder above it is refused before a conversation starts (`chat`, `resume`,
  `skill run`, the service and the console): `sarina chat` and `sarina resume` answer with exit status 2 and the line
  `sarina: the session folder "D" is the workspace "W" or a folder above it, where a file written in the workspace could
  become a saved conversation; move the session folder (--session-dir) to a place outside the workspace`, and nothing is sent or written.
  Heimdall's reading of the file-writing calls' arguments is unchanged.
- **The id of a new session (since 2026-12-10):** `sarina chat --session-id-file FILE` writes the id of the session a
  turn saved to FILE (the id and a line end, mode 0600), so a caller that goes on with the conversation takes the id
  from Sarina instead of from the session folder, where another conversation's file can be newer; `voice-chat` does.
- **`file_history`:** one entry for each tool call whose result names a path, a command or a helper, told apart by
  `history_kind`: `file_change` (a file tool; `path`, `changed_paths`), `shell` (`command`), `delegation` (a helper;
  since 2026-12-09 with `child_model_calls` and `child_tool_calls`, what the helper spent, which a resumed session
  counts against its budgets) and, since 2026-12-09, `files_written` (a tool that wrote several files and names them
  in `changed_paths`: forge_write, whose result's metadata carries the same list). A reader must accept a kind or a
  key it does not know.
- **Where:** `rust/sarina/src/session/` (`check_stored_id`, `readfile::load_by_id`, `usedsets`), `rust/sarina/src/cli/chatopts.rs`
  (`build`), `rust/sarina/src/cli/chat.rs` (`resumed_sets`, `--session-id-file`), `rust/sarina/src/tools/fsutil.rs`
  (`session_store`, `stored_session_guard`, `session_folder_holds_workspace`), `rust/sarina/src/agent/run.rs`
  (`Agent::new`, `own_system_message`, `record_history`).
  ECOSYSTEM.md section 4a.

## The integration service (port 8899)

- **What:** `/v1/sessions` and `/chat`. A session opened with `tool_allowlist: []` has no tools, and the response's `tools`
  count says how many it has; a session with `tool_allowlist: ["reverse_engineer"]` analyses a held file named as the
  sandbox sees it, `/quarantine/<sha256>.sample`, and its `similar` command searches the similarity library. Keep the
  allowlist's exact names, the `tools` count, `reverse_engineer`'s name, the `/quarantine` reading and `similar`'s name.
  A session that names its own `base_url` uses the `api_key` sent with it, or none: the service's own key goes only to
  the service's own backend.
- **Who uses it:** Heimdall (advisories on a quarantined Limbo guest; `heimdalld immunity analyze --sarina`).
- **Where:** `rust/sarina/src/service.rs`, `rust/sarina/src/reverse.rs`. ECOSYSTEM.md sections 4c and 4d.

## Ports

- **What:** 8765 (the operator GUI) and 8899 (the integration service), loopback only: `sarina service` and `sarina gui`
  refuse a `--host` that is not a loopback address (127.0.0.1, ::1, `localhost`), with a token or without one, and
  answer only a request whose `Host` is one.
- **Who uses it:** every repository that picks a port (the registry avoids clashes); Heimdall (8899).
- **Where:** `rust/sarina/src/gui/`, `rust/sarina/src/service.rs`. ECOSYSTEM.md section 6.

## The agent fleet (`fleet-usage`, `fleet-status --json`, `fleet-launch`)

- **What:** `sarina fleet-usage` writes `sarina.json` into the agents panel's usage folder; `sarina fleet-status --json`
  prints `{"agents":[{"id","name","ready","stale","updatedAt","todayTokens","weekTokens","totalSessions","limits":[{"label",
  "percentUsed"(null when unknown),"resetsAt"}],"statusText"}],"self":{"id","name":"Sarina","running","lastActive"}}`, with
  `"mostHeadroom"` (an agent id, or "") added by `--suggest`; the other agents' records are untrusted and printed cleaned
  (ASCII only, other characters escaped); `fleet-launch` runs only after a person confirms and is never a tool the model can call (a test enforces it).
- **Who uses it:** Yggdrasil's Agents item (`packages/agent-usage`, `yggdrasil-agent-usage --agents`), LykanOS (its
  contract item 7, Omarchy's agents panel).
- **Where:** `rust/sarina/src/fleet/` (`status.rs`, `status_json`). ECOSYSTEM.md section 1, "Agent fleet".

## MCP server definitions (`~/.sarina/mcp.json`, `SARINA_MCP_FILE`)

- **What:** the tool servers Sarina may start, as JSON files of at most 256 KiB: `~/.sarina/mcp.json`, then each file in
  `SARINA_MCP_FILE` (a colon-separated list); a workspace's `.sarina-mcp.json`, `.mcp.json` or `mcp.json` only with
  `--trust-workspace-mcp`. A file holds `{"mcpServers":{"NAME":{...}}}` or `{"servers":[{"name":"NAME",...}]}`; each server
  has `command` (required), `args`, `env`, `cwd` (relative to the file's folder; `~` allowed), `description`, `read_only`,
  `read_only_tools` or `tools: {"TOOL":{"read_only":true}}`, `timeout_seconds`; `transport` may only be `stdio`. The first
  file to name a server wins; every tool is treated as changing things unless marked read-only, and its output is untrusted
  data. `sarina mcp list` shows what was loaded and every problem. A conversation starts a server only when it can use it
  (since 2026-12-08): with no tool list (`--tools`) every server starts; with one, a server starts when the list names one
  of its tools, `mcp__<server>__<tool>` (the server's name with every character outside `A-Za-z0-9_-` written as `_`), or
  a resource tool (`mcp_list_resources`, `mcp_read_resource`: then all start). Names the operator's policy denies do not
  count. The choice is made once, before anything starts; a server left out is not started later in that conversation.
  What a server lists is bounded (since 2026-12-09): at most 64 tools a server, a tool's name at most 256 bytes, an
  input schema at most 16 KiB as JSON and 32 levels deep, a server's tools at most 64 KiB and all servers' together
  128 KiB (names, descriptions and schemas). Descriptions and titles, in a schema too, are cut to 600 characters and
  withheld when they read like instructions; a schema with such text anywhere else, with control characters or past
  a bound is replaced by `{"type":"object","properties":{}}` (the tool stays callable), and tools past a bound are
  not offered. A chat names each case when it starts (a line beginning `[mcp]`).
- **Who uses it:** Icarus (`icarus mcp`, opt-in through a file named in `SARINA_MCP_FILE`); Heimdall's trust list watches
  `~/.sarina/mcp.json` (`heimdalld trust`).
- **Where:** `rust/sarina/src/mcp/config.rs` (`load`, `parse_server`), `mcp/manager.rs` (`bound_tools`).

## Menu categorisation (`sarina desktop-audit`)

- **What:** application-menu categories for installed programs, as a report by default and as desktop-file overrides when
  asked.
- **Who uses it:** LykanOS (its contract item 2).
- **Where:** `rust/sarina/src/desktop.rs`. ECOSYSTEM.md section 1, "Menu categorisation".

## The voice service socket (`sarina-voiced`)

- **What:** a unix socket, `$XDG_RUNTIME_DIR/labyrinth-sarina/voiced.sock` (or `LABYRINTH_VOICED_SOCKET`), one JSON request
  line per connection: `{"op":"speak","text":...}` answers one line per sentence (`wav`, `text`, pauses) and then
  `{"done":true}`; `ping`, `warm` (loads in the background, answers at once) and `unload`. The `LABYRINTH_VOICE_*` variables
  (idle time, dtype, reference voice, venv, pipeline) keep their names and meaning. A sentence's file is the caller's to
  play and remove for as long as it keeps the connection open: after `{"done":true}` the service waits for the caller to
  close the connection and then removes the files of that request that are still there (a caller that was stopped or
  died). A caller closes the connection when it has played the last file, not before, and within ten minutes of
  `{"done":true}`: after that its files count as left behind. A caller sends its request line within ten seconds of
  connecting, or the connection is closed.
- **Who uses it:** Labyrinth_OS's `labyrinth-voiced.service` starts it; Yggdrasil's panel sends `warm` when the talk key goes
  down; `sarina-voice` (`labyrinth-sarina-speak-voiced`) speaks through it.
- **Where:** `packaging/voiced/src/server.rs`, `packaging/voiced/src/main.rs`; `packaging/voiced/README.md`.

## The spoken-question programs (`sarina-voice`)

- **What:** one binary under the old names `labyrinth-ask-sarina`, `labyrinth-sarina-checkup` and
  `labyrinth-sarina-speak-voiced` (it picks the program by the name it is started as), with the same arguments, environment
  and output as the Python originals, and one variable more (since 2026-12-08): for a spoken question (`--voice`),
  `labyrinth-ask-sarina` starts `sarina chat` and `sarina resume` with `SARINA_SAID` set to what was said: the words alone,
  without the desktop's notes before them ("(Style hint ...)", "(They laughed.)") and without the notes the program looked
  up, the same text it gives `sarina route`. No other program it starts gets the variable, and a typed question sets
  none. The core reads it to decide `SARINA_CRYPTO=auto` and `SARINA_MATH=auto` (the settings file, below).
  Stopping speech (since 2026-12-09): `labyrinth-sarina-speak-voiced` is stopped with SIGTERM (SIGINT and SIGHUP do the
  same). It ends the player, which runs in a process group of its own (what has not ended after two seconds is
  killed), removes the sentence files it was sent and `speech.env`, and exits with 128 + the signal (143); the Python
  died of the signal and left player and files.
  The conversation marker (since 2026-12-10): `labyrinth-ask-sarina` keeps a conversation (`--conversation ID`; letters,
  digits, `-` and `_`) in `$XDG_RUNTIME_DIR/labyrinth-sarina/conv-ID.session`, made empty before the first question is
  passed on and holding the session's id once a turn has made one (empty means no session yet; its time is made now
  before every later turn is passed on, so a follow-up after a long pause counts again), and in
  `conv-ID.session.last` (the last question and answer), rewritten after every answer. A question without a conversation,
  typed or spoken, has `conv-once-PID-N.session` there while it runs, removed when it ends (left behind only when the
  program is killed). Typed and spoken questions are marked the same way. The program never removes a conversation's
  marker (the panel does when the conversation ends) and does not make one again that was removed while it answered; a
  marker that is a link, or not this account's own regular file, is neither followed nor written. Heimdall reads the
  markers' names and times to hold its advisories while someone is talking to Sarina.
- **Who uses it:** Labyrinth_OS's image (its `/usr/local/bin` names link to `/usr/bin/sarina-voice`), Yggdrasil's talk key
  (through the panel and `labyrinth-sarina-ask`); the core (`SARINA_SAID`); the conversation marker: Yggdrasil's panel
  (removes it) and Heimdall (reads it).
- **Where:** `packaging/voice/src/` (`ask.rs`: `SAID`; `convmark.rs`: the marker); `rust/sarina/src/trachtenberg.rs`
  (`auto_decisions`); `docs/VOICE_RUST_PORT.md`.

## The settings file (`~/.config/labyrinth/sarina.env`)

- **What:** `KEY=value` lines Sarina and her voice read at start: the model and backend (`OPENAI_*`), the optional tool sets
  (`SARINA_CRYPTO`, `SARINA_VAULT`, `SARINA_FORGE`, ...), the voice's switches (`LABYRINTH_VOICE_*`), the owner's name and
  note, and the applied access tier (`SARINA_ACCESS_TIER`, which only the owner sets, and which Heimdall's grant gate caps).
  `SARINA_CRYPTO` and `SARINA_MATH` take `on`, `off` or `auto`. `auto` is decided once per run of `sarina`, from the
  question alone (since 2026-12-08): `SARINA_SAID` when it is set and not empty; else, for `chat`, `resume`, `skill run`
  and `memory-review`, the words given as the question (a skill's name is one of them; a flag's value and a session id
  are not); for any other command, its arguments. For `resume`, a set the question leaves off is also on when a run of
  this account called one of its tools in that session (since 2026-12-09; since 2026-12-10 as noted in the runtime
  folder, never from the calls the session file shows: "Session files"), so a follow-up that does not name its subject
  again keeps the set the conversation used; `on` and `off` are never decided. `SARINA_SAID` is not a
  setting: the voice program sets it for each spoken question, over any line for it in this file.
- **Who uses it:** Labyrinth_OS writes the defaults (its ecosystem setup) and Settings > Assistant's switches
  (`labyrinth-sarina-setting`); the evals read it to mirror the owner's setup.
- **Where:** `rust/sarina/src/cli/` (the environment the commands read), `rust/sarina/src/trachtenberg.rs`
  (`auto_decisions`), `packaging/voice/src/ask.rs`; `docs/ACCESS_LADDER.md`.

## The decompile profile (`limbo-decompile`)

- **What:** a human-written Limbo profile and its guest image for static analysis of an untrusted program (Ghidra, capa,
  YARA-X's `yr`), with no network.
- **Who uses it:** Limbo hosts it; Heimdall's immunity work reads its "strings worth a rule" section.
- **Where:** `packaging/limbo/decompile/`. ECOSYSTEM.md section 8.

## The Tarot add-on (`sarina-tarot`, `addons/tarot`)

- **What:** the tarot server as a second program of the `rust/` workspace (`rust/tarot`, installed as
  `/usr/bin/sarina-tarot`) and the files its package installs (`addons/tarot`: the add-on file `tarot.json`, the skill,
  a hidden menu entry for the window). Others rely on:
  - **the view file** `view.json` in `$XDG_STATE_HOME/sarina-tarot` (or `~/.local/state/sarina-tarot`): every kind and
    key, the `close` kind that tells the window to close itself, and `window.pid`, are written down in
    [`rust/tarot/VIEW.md`](../rust/tarot/VIEW.md);
  - **the window rule**: the server starts only the file `sarina-tarot-window` in the folder of its own executable
    (never by `PATH`, the home folder or a variable), and treats the window as open only when `/proc/PID/exe` of the pid
    in `window.pid` is exactly that file; without it everything works by voice. The hidden menu entry names the window
    by its whole path, `/usr/bin/sarina-tarot-window`, so the window is installed beside the server in `/usr/bin`;
  - **`sarina-tarot begin SPREAD`**, which the window runs when a spread is clicked: exactly one of `yesno`, `three`,
    `situation`, `mbs`, `relationship`, `horseshoe`, `celtic`, `free`; anything else exits with status 2 and changes
    nothing; while a reading is open with cards in it, `begin` starts nothing and leaves it as it is (status 0, a line
    that begins `NOT STARTED:`);
  - **`sarina-tarot voice-prefetch`**: what was said on standard input (or after `--`), and on standard output nothing or
    one JSON object on one line, `{"ran": "mcp__tarot__<tool>", "result": "<that tool's answer>"}`; `result` is
    untrusted data and the only place stored text appears;
  - **the live marker** `active` in the state folder: a Unix time in decimal digits until which the next thing said
    belongs to tarot (a day from a reading's start while one is open, ten minutes after any other step), written by
    every tool but `tarot_state`, by the prefetch when it acted, and by `begin`;
  - **the state it keeps**: `reading.json`, `progress.json` (state), `journal.jsonl` (data,
    `$XDG_DATA_HOME/sarina-tarot`), `settings.json` (config, `$XDG_CONFIG_HOME/sarina-tarot`), with the Go program's
    keys plus `deck_name` in the settings; whoever changes them holds an exclusive `flock` on the state folder itself
    while it reads and writes (a reader of `view.json` needs none: every file is replaced whole by a rename); optional card pictures are `cards/<card id>.png` in the data folder;
  - **the add-on file's shape** (`addons/README.md`): `id`, `name`, `description`, `ask`, `words`, `mcpServers` (with
    `read_only_tools`, here only `tarot_state`), `enables`, `voice.tools`, `voice.prefetch`, `voice.rule`.
- **Who uses it:** Yggdrasil's window (`sarina-tarot-window`: it reads `view.json`, writes `window.pid`, runs `begin`)
  and Labyrinth_OS's package recipe (the program and the files of `addons/tarot`). This side is live; those two are
  marked **agreed** in ECOSYSTEM.md.
- **Where:** `rust/tarot/src/` (`view.rs`, `menu.rs`, `prefetch.rs`, `reading.rs`, `store.rs`, `tools.rs`),
  `rust/tarot/VIEW.md`, `addons/`; the tests in `rust/tarot/tests/program.rs`. ECOSYSTEM.md section 1, "The Tarot
  add-on".

## What Sarina uses from others

| Contract | Provided by | Where it is defined |
| --- | --- | --- |
| The console API (NDJSON over loopback TCP, port 44700) | Argus_App | its `docs/SARINA_API.md`; Sarina's client: `rust/sarina/src/chymaera/console.rs` |
| Firmware version strings and advisories | Argus_Firmware | ECOSYSTEM.md section 2; `rust/sarina/src/chymaera/firmware.rs` |
| The agent socket (`SARINA_LIMBO_SOCKET`), profiles, validation runs | Limbo | its `docs/QUARANTINE.md`; `rust/sarina/src/limbo.rs` |
| `POST /v1/review` (`HEIMDALL_REVIEW_URL`), the grant gate, `POST /v1/rules/drafts`, the containment lock, the signed list of behaviour files | Heimdall | its docs; `rust/sarina/src/heimdall.rs`, `guard.rs`, `tiers/`, `reverse.rs`, `trust.rs` |
| The `sarina-git` recipe and the voice unit | Labyrinth_OS | `packages/pkgbuilds/sarina-git`, `labyrinth-voiced.service` |
