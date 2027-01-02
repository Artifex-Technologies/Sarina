# CLAUDE.md: Sarina

Guidance for Claude Code (and any AI agent) working in this repository. The standard layout every Artifex repository's
CLAUDE.md follows: what this is, build and test, rules, contracts, open work, know-how.

## 1. What this is

Sarina is a local-model agent built on the Claude Code agent architecture: she runs against local, open-source models over
an OpenAI-compatible API, optional on Labyrinth OS (from Agora) and part of LykanOS. The core is **Rust** (`rust/`, the
binary `sarina-rs`, installed as `/usr/bin/sarina` since 2026-11-18), ported from the clean-room Go core, which left the
tree on 2026-11-26 (the tag `go-final` is its last commit). Also Rust, each in its own crate: the ML and
voice helper (`packaging/helpers`, `sarina-helpers`), the spoken-question programs (`packaging/voice`, `sarina-voice`), the voice service (`packaging/voiced`,
`sarina-voiced`) and `sarina-tone` (a second binary of `rust/`). It is a fork of
[ClawCode](https://github.com/HarnessLab/claw-code-agent); keep that attribution intact. Sarina touches every other Artifex
repository; the integration detail is [`docs/ECOSYSTEM.md`](docs/ECOSYSTEM.md).

## 2. Build and test

The core is Rust (stable, 1.87 or newer), a cargo workspace in `rust/` with two crates: `rust/sarina`, with two binaries,
`sarina-rs` (installed as `sarina`) and `sarina-tone`; and `rust/tarot` (`sarina-tarot`, the Tarot add-on's program,
which uses the `sarina` library and no other crate; `-p sarina-tarot` builds or tests it alone). Cargo goes through `rust/scripts/nicecargo.sh` (nice 15, so a build
never competes with a game or the local model) and under a memory cap (a test run once took 26 GB):

```bash
CAP="systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0"
$CAP rust/scripts/nicecargo.sh build -j4 --release --locked --bin sarina-rs --bin sarina-tone
$CAP rust/scripts/nicecargo.sh test -j4 --locked --features testhook    # offline: no test may need a network or a model backend
$CAP rust/scripts/nicecargo.sh clippy -j4 --locked --all-targets --features testhook -- -D warnings   # and once without the feature
rust/scripts/nicecargo.sh fmt --all --check
bash evals/install-dev.sh                               # the build the evals measure, as ~/.local/bin/sarina
```

Two tests of `rust/sarina/tests/checks.rs` run a made-up project in the real bubblewrap sandbox of the check after a code
change; where that sandbox cannot be made (no user namespaces, a bubblewrap before 0.11, cargo under a home it does not
hold) they print `SKIPPED` and pass. `SARINA_CHECKS_NEED_SANDBOX=1` makes that a failure: CI sets it (its runner gets
bubblewrap, user namespaces and the distribution's cargo for these two tests), and so should a run on a machine with
bubblewrap whenever `tools/verify.rs` changed.

Put `CARGO_TARGET_DIR` outside the tree for throwaway builds and delete it afterwards. Never set `RUST_MIN_STACK` around
cargo (rustc reads it too). CI (`.github/workflows/rust.yml`, `packaging.yml`) runs fmt, clippy, the tests and the
differentials, once for a pull request and once on main; docs changes do not start `rust.yml`, and `packaging.yml` runs
on every pull request.

**The voice programs, the voice service and the helpers** (`packaging/voice`, `packaging/voiced`, `packaging/helpers`)
are three crates of their own, built and tested from their folders under the same cap. Their tests compare the Rust
with recorded answers of the Python originals (`testdata/recorded/` in each crate); no Python original, no model and no
audio device is needed:

```bash
(cd packaging/voice && $CAP nice -n 15 cargo test -j4 --locked --features testhook)   # the recorded cases and the plain Rust tests
(cd packaging/voiced && $CAP nice -n 15 cargo test -j4 --locked)                      # texts, numbers, WAV files
(cd packaging/helpers && $CAP nice -n 15 cargo test -j4 --locked)                     # serve, memory-search, command line
# in each: cargo fmt --check; cargo clippy --all-targets -- -D warnings (voice also with --features testhook)
```

The voice cases need `--features testhook` (the hook binary that reaches the port's functions), python3 and user
namespaces: `tests/run.py` runs them in a made-up view of the system, as the core's differentials do. Without the
feature `cargo test` runs the plain Rust tests (what the port does on purpose where the Python did otherwise, with
stand-ins written by the tests) and shows the recorded cases as ignored. The helpers' model runs need
ONNX Runtime (`libonnxruntime.so` or `ORT_DYLIB_PATH`); without it they are counted as not run, and
`SARINA_HELPERS_NEED_ORT=1` (set in CI) makes that a failure.

A deliberate change to a recorded voice answer is made as in the core, from `packaging/voice`:

```bash
python3 -I tests/run.py --voice target/debug/sarina-voice --hook target/debug/sarina-voice-testhook \
    --regen test_think_settings --why "SAR-1: what changed and why"
python3 -I tests/run.py --list-changed                 # the deliberate departures from the Python
```

Recording again from the originals is only for a new case: `tests/run.py --record --originals DIR` (DIR: a Labyrinth_OS
worktree from before the switch, `git worktree add --detach DIR 1c905fe`), `packaging/voiced/tests/record.py` and
`packaging/helpers/tests/record.py` (their headers say which Python they need). Never edit a recording by hand.

**The Go referee, recorded.** The Rust was proved against the Go core, whose last commit is the tag `go-final`: its
parity tests wrote the fixtures in `testdata/parity/` and `rust/sarina/src/tools/defs.json`, and its answers to every
case of the three differentials are recorded in `testdata/parity-recorded/` (docs/RUST_PORT.md "The recorded referee").
The differentials compare sarina-rs with the recordings; no Go is needed:

```bash
RS=rust/target/debug/sarina-rs                          # after: nicecargo.sh build -j4 --locked -p sarina --features testhook --bin sarina-rs
$CAP python3 -I rust/parity/cli-differential.py --rs $RS --jobs 4       # also service-differential.py, gui-differential.py (without --jobs)
python3 -I rust/parity/cli-differential.py --rs $RS --regen "CASE NAME" --why "SAR-1: what changed and why"
python3 -I rust/parity/cli-differential.py --list-changed               # the deliberate departures from Go
```

**The `testhook` feature.** The tests and the differentials are built with it (`--features testhook`): only then do
`SARINA_CONTAINED_PATH` and `SARINA_TRUST_DIR` point Heimdall's lock and signed list at made-up files. Nothing turns it
on by itself: a plain `cargo build` or `cargo test`, the package's build and check and `evals/install-dev.sh` read
Heimdall's own files only, and the names are not in the program (`python3 -I rust/parity/shipped-build.py --rs BUILD`
shows it; CI runs it). A test that needs the hooks stops with that advice when they are missing. Never build a
`sarina-rs` that is installed with the feature.

A deliberate change to an answer the differentials compare is made with `--regen` (the case's recording written again
from sarina-rs, with the reason in it; the recording's diff is reviewed with the code); a refusal that sends nothing can
also be a case marked `intended`. Never edit a recording by hand and never delete a case to get green. The Go build
itself is only for re-deriving by hand (`sh rust/parity/go-sarina.sh OUT`, then `--go OUT`; Go 1.27 and the full
history needed).

Chatting needs an OpenAI-compatible backend (`OPENAI_BASE_URL`, `OPENAI_API_KEY`,
`OPENAI_MODEL`); the tests do not. Ollama's default 4096-token context is too small
for Sarina: she needs at least 8k (16k recommended).

The old Python (`sarina/`, its tests and the top-level
`pyproject.toml`) was deleted on 2026-11-11: nothing installed it, and dead code is
a security risk (`docs/PROVENANCE.md`). The ML and voice helper speaks a JSON-lines protocol
(`packaging/helpers/PROTOCOL.md`; the core's side is `rust/sarina/src/helpers.rs`). `tests/` holds only the tests of the voice-training tools in
`tools/voice_clone/`, of `blackarch_compat/` and of `evals/ladder.py` (`python3 -m unittest discover -s tests` from the
repository root); the evals are Python too (`evals/run_evals.py`).

Entry points: `sarina <command>`; the binary also answers to `sarina-gui` and
`sarina-service` (the Arch package installs those as links).

## 3. Rules

- **Land work through pull requests**: one per finished item, on a branch named after its ID, merged with a merge commit once CI is green (`gh pr merge --merge --delete-branch`); do not ask first. Small doc fixes may go straight to main. Pull (`git pull --rebase`) before each commit, stage by explicit
  path (never `git add -A`), and check the diff names no host name, network address, SSID, MAC address, account name or
  the owner's name. Docs are written in the first person as the owner ("I decided"), and say "Sarina", not "her".
- **Plans, training notes, owner steps and eval reports** go in `docs/plans/` (private and git-ignored; ask the owner),
  never in the public docs. Public docs say what is built and how to use, build and test it; a short "Known limitations"
  section may describe a limit, never plan it.
- **Tests never touch the owner's real Sarina**: not the real model, vault, sessions, memory, notes, clipboard, voice or
  services (8899, 8765, Heimdall on 8930, the Argus console on 44700, Limbo's sockets). They run offline, with made-up homes
  and workspaces, stand-in programs and loopback servers; the evals run with `SARINA_TEST=1` (the write guard) and a
  made-up owner name. Every Rust test binary gets a made-up home before `main` (`mod common;`, `rust/sarina/tests/common/home.rs`)
  and a build for tests refuses the account's real folders (`rust/sarina/src/testguard.rs`); a test that sets a variable runs
  in a process of its own (`tests/common/alone.rs`). `tests/home_guard.rs` checks all three. Never raise Sarina's access tier, write `SARINA_ACCESS_TIER`, or change sudoers or Heimdall's
  configuration: only the owner does that, at a terminal.
- **One thing on the graphics card at a time**, and every build or test under the memory cap (section 2).
- **A change another repository relies on** (a format, port, path, command name or `--json` key, a new run-time dependency)
  updates `docs/CONTRACTS.md` and `docs/ECOSYSTEM.md` in the same commit, is flagged `CONTRACT:` in the commit message, and
  gets a handoff note in `docs/plans/LOG.md` (private). A contract marked **proposed** in ECOSYSTEM.md is not settled: do
  not write code against it until the owning repository agrees.
- **Match the surrounding code.** Look at a neighbouring module first: a module
  doc comment saying what it is (and which Go package it came from) and what it must never do, small public surface,
  errors as values, temporary folders and real loopback servers or sockets in tests
  rather than mocks.
- **Few crates, pinned exactly.** A new crate in `rust/` needs a real justification, an exact version (`=x.y.z`, the
  lock file pins the rest) and preferably the one Heimdall already uses; for the distro it must build from Arch's
  toolchain: flag it `CONTRACT:`.
- **Test what you add, offline.** Include the failure and hostile-input cases; this
  codebase treats anything from a model, a guest, a sibling repo or the network as
  untrusted data.
- **Operator-owned config is never read from a workspace** (`tiers.json`,
  `council.json`, policy files): a workspace could otherwise ship its own
  destinations or executables. A broken config must narrow behaviour, never widen it.
- **Sending text off the machine** goes through `tiers.Sanitize` (secrets removed,
  capture dumps refused) and an operator confirmation. A model-callable tool that
  does so must ask on every call through the confirm channel (`tools::registry::Confirm`, Go's
  `tools.RuntimeOperatorConfirm`), never the `Approver` (which can carry a session-long grant), and does nothing online when no
  one can be asked. `fleet-launch` stays CLI-only; a test enforces it.
- **Licence: MPL 2.0 for the current tree (see `LICENSE`); read `NOTICE.md`.** Do not
  copy code from the unlicensed upstream (HarnessLab/claw-code-agent); new code is
  written from the design.
- **Never commit secrets.** No tokens, keys, or engagement/capture data.
- **Hardware writes need a human.** `docs/ECOSYSTEM.md` section 2: Sarina never flashes the Argus hardware and never applies
  firmware patches on her own.
- **Untrusted binaries are opened only inside Limbo** (owner rule, 2026-10-10):
  decompiling, disassembling, running. Neither Sarina nor Heimdall has a
  decompiler on the host.

### Licensing and provenance (read before editing)

The old agent core was derived from ClawCode, which has no license. It has been
replaced by a clean-room Go rewrite and the current tree is MPL 2.0-licensed (chosen
2026-10-06). See [`docs/PROVENANCE.md`](docs/PROVENANCE.md) for the audit. The Rust core (`rust/`, 2026-11) is ported from
that clean-room Go code, which is ours, never from ClawCode.

- **Do not add features to a derived file** (>=25% shared in the table). Put new
  code in a new module, with at most a one-line hook into the derived file.
- **Replacements are clean-room**: written from a behaviour spec, never ported
  or paraphrased from the existing file.
- Do not copy code from ClawCode or the Claude Code npm source into this repo.

## 4. Contracts

- What other repositories rely on from Sarina, one section each: [`docs/CONTRACTS.md`](docs/CONTRACTS.md) (the package's
  inputs, session files, the integration service on 8899, ports, the agent fleet, menu categorisation, the voice socket,
  the spoken-question programs, `sarina.env`, the decompile profile, the Tarot add-on); the full wording in [`docs/ECOSYSTEM.md`](docs/ECOSYSTEM.md).
- What Sarina uses from others: Argus_App's console API (`docs/SARINA_API.md` there), Limbo's agent socket
  (`docs/QUARANTINE.md` there), Norn's decision socket (`docs/CONTRACTS.md` there), Heimdall's review, grant,
  rule-draft, containment and trust surfaces (its docs), and Labyrinth_OS's `sarina-git` recipe: the table at the end
  of `docs/CONTRACTS.md`.

## 5. Open work

docs/plans/BACKLOG.md and docs/plans/LOG.md (private; ask the owner).

## 6. Know-how

### Architecture map

Each Rust module's first doc line names the Go package it was ported from (`go/...` paths are in the tag `go-final`).

```
rust/
  sarina/src/bin/    sarina-rs.rs (the entry: names, Heimdall's lock, dispatch), sarina-tone.rs
  sarina/src/cli/    the command table (`COMMANDS`, Go's summaries) and the commands; entry.rs, chat, service, gui, doctor
  agent/ agents.rs   the turn loop (compaction, budgets, plan mode, answer checks); read-only subagents
  llm/               OpenAI-compatible and Anthropic clients, local-model quirks (over gohttp: TLS through rustls)
  tools/             registry, permissions, builtins; defs.json holds every tool definition the model sees
  tiers/             compute tiers: local, then a bigger machine, then Claude; Sanitize; Heimdall's grant gate
  council.rs         several models, compared; the council command and council_ask tool
  guard.rs heimdall.rs   the shared scan gate; the optional Heimdall second opinion and grant requests
  memory/ skills/ mcp/ policy.rs   curated memory, operator skills, MCP (trust-gated), hooks policy
  session/ sessionsearch.rs        session files (Heimdall reads them), search
  limbo.rs           limbo_* tools and commands (validate in a disposable guest)
  chymaera/ fleet/   Argus App console client, firmware advisories, capture analysis; the agent fleet commands
  desktop.rs         application-menu categorisation (reports by default)
  openapp/           "open Steam", spoken: the desktop's entries, the fixed rules for what was asked, the start outside Sarina
  doctor.rs          read-only checkup of the whole setup
  service.rs gui/ runkit.rs   integration API (:8899) and operator GUI (:8765) over gohttpd (Go's HTTP server)
  app/               `sarina app-host`: the local app's socket, protocol, run, cards and workspace (docs/CONTRACTS.md "The app host");
                     the settings and readers the console shares
  helpers.rs         bridge to the ML/voice helper (sarina-helpers; SARINA_HELPERS_BIN names another)
  forge/             agents Sarina writes, run only inside Limbo guests (docs/AGENT_FORGE.md)
  vault/ daily/      her linked Markdown notes; the day's note (Daily/YYYY-MM-DD.md)
  insight/           what she learns about the person she talks with (`sarina reflect`)
  embed.rs vecindex.rs route.rs   local embeddings (Ollama); compressed vector index; sorting a spoken question
  cryptotools/ stego/  cryptography in code (identify, decode, classical ciphers); read-only stego checks
  trust.rs           her behaviour files checked against Heimdall's signed list
  sysinfo/           system_status and crash_detail (read-only), system_fix (named, reversible repairs)
  reverse.rs         reverse-engineering tool (REA with Ghidra, sandboxed; BSim `similar`)
  quantum.rs trachtenberg.rs   exact quantum-circuit simulator; Trachtenberg arithmetic, step by step
  tone.rs            how something was said (pace, pitch) for sarina-tone
  testguard.rs       under SARINA_TEST=1 nothing writes outside the test's folders
  go*.rs, gotext/    Go's behaviour where the answers must match byte for byte (JSON, flags, time, paths, math, ...)
  sarina/tests/      parity_*.rs against testdata/parity/, sarina_rs.rs (the binary), fleet_invariant.rs, checks.rs (the
                     checks after a change: hostile output, timeouts, cargo in the real sandbox), lazy_start.rs (the
                     binary with stand-ins: what a conversation does not start or read)
  parity/            cli-, service- and gui-differential.py: sarina-rs against the Go referee's recorded answers
                     (testdata/parity-recorded/; recorded.py: the recordings and the view the cases run in);
                     tone-differential.py and go-sarina.sh (the referee built from go-final) are for runs by hand
  fuzz/              cargo-fuzz targets (nightly, not part of the normal build)
  tarot/             sarina-tarot, the Tarot add-on's program (a crate of its own): the MCP server and its tools, the
                     voice prefetch, the window's view file (VIEW.md); modules named after the Go files they came from
addons/              what an add-on's package installs (README.md: the add-on file, the live marker, the prefetch);
                     addons/tarot: tarot.json, the skill, the window's hidden menu entry
packaging/helpers/   sarina-helpers (Rust): the ML and voice helper (serve, memory-search, voice-chat), PROTOCOL.md; its
                     differential against the Python it was ported from (read from a pinned commit)
packaging/voice/     sarina-voice (Rust): labyrinth-ask-sarina, the check-up, the voice client
packaging/voiced/    sarina-voiced (Rust): the voice service (Chatterbox through ONNX Runtime)
packaging/arch/      source of truth for the distro's systemd unit + sysusers + PKGBUILD
packaging/skills/    the packaged skills (installed in /usr/share/sarina/skills)
packaging/limbo/     the decompile profile's image and wrapper (limbo-decompile)
docs/ECOSYSTEM.md    cross-repo integration contract
docs/RUST_PORT.md    the port: what was proved, the differences on purpose, the Go referee
docs/spec/           the clean-room behaviour specs the Go core was written from
```

Adding a CLI command: a function in `rust/sarina/src/cli/` (or the module it belongs to) and a row in `cli::COMMANDS`
(name, summary, function). Adding a tool: its definition in `tools/defs.json` and its handler in the module's `tools()` list; a
tool must declare a `Class` and belong to one tool set (`tools/sets.rs`; `defs::tool` refuses a tool in none), and the
model sees its definition on every request its set is offered for, so keep it small. `defs.json` was written
from the Go tools (go-final); a new tool's definition is added to it by hand.

### Names and gotchas

- Commands and modules named `chymaera` (`chymaera-console`, `chymaera-analyze`, `chymaera-device-info`,
  `chymaera-merge-report`; `rust/sarina/src/chymaera`) are the Argus App and Argus firmware (Flipper Zero)
  tools; the names predate the renames (Chymaera OS is LykanOS since 2026-11-07) and stay, because scripts call them.
- Older notes and history use the old repository names (Chymaera_Sentry is Heimdall, Chymaera_Linux and Chymaera_OS are
  LykanOS, Chymaera_Zero_App and _Firmware are the Argus repositories).
- Tool calls that write files can turn a literal `\u....` escape into the character itself (it happened to a test's
  expected string); build such strings from parts or check them with grep.
- A mutation script that restores a file with `cp` or `mv` leaves it older than the last build, so cargo does not rebuild:
  touch the file after restoring it.
- The differentials run in a view of the machine of their own (`recorded.py`, `enter_view`): the scratch folder is
  /tmp/parity, /home, /tmp, /run and /var are empty, only loopback exists, /proc lists only the run's own processes, the
  zone is UTC. A case must not depend on anything else of the machine (a program's version, the hour of the day): its
  recording has to hold on CI's runner too, where `/bin/sh` is dash and zlib is not zlib-ng (a stand-in script uses
  only what every shell has; a case that sets `TZ` gets its hours in `ZONE_HOURS`).
  The service and GUI differentials share one network namespace for the whole run; a scenario that must hold a port of
  its own needs the CLI differential's `run_case`
  wrapper first.
- Sarina's eval reports and `ladder.json` are written to `Labyrinth_OS/docs/plans/records/evals/` (the owner's private
  plans; `SARINA_EVAL_REPORTS` names another folder).
