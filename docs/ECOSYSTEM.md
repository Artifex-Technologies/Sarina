# Artifex Ecosystem — integration contract

Sarina is one of the Artifex repos (the table below). It is the one that touches
the others, so this file records how they fit together **from Sarina's side**.

> **Renamed 2026-10-10 and 2026-11-07.** `Chymaera_Sentry` is now `Heimdall`, `Chymaera_Zero_App` is `Argus_App`,
> `Chymaera_Zero_Firmware` is `Argus_Firmware`, and the security distro (`Chymaera_Linux`, then `Chymaera_OS`) is
> **`LykanOS`** since 2026-11-07. Older notes use the old names on purpose. Sarina's command and
> module names with `chymaera` in them (`chymaera-console`, `chymaera-analyze`, `chymaera-device-info`,
> `chymaera-merge-report`, `rust/sarina/src/chymaera`) are her Argus tools and keep their names.
>
> **Sarina's core is Rust since 2026-11-18** (`rust/`, `sarina-rs` installed as `/usr/bin/sarina`). Code paths below
> name the Rust module; the Go package of the same name (`go/...`, in the tag `go-final`) is the reference it was proved
> against.

Status keys: **live** (implemented and verified), **agreed** (both sides accepted
the shape, not yet built), **proposed** (awaiting the owning repo's answer),
**open** (nobody has proposed anything).

| Repo | Role | Owns |
| --- | --- | --- |
| [`Labyrinth_OS`](https://github.com/Artifex-Technologies/Labyrinth_OS) | CachyOS-based daily and gaming distro; Sarina is optional there (Agora) | Its image and install, the signed `[labyrinth]` package repository, **the `sarina-git` recipe both distros install (the packaging contract)**, the voice wiring (Super+S). The Sarina + Limbo driver workflow (the Driver Lab) is planned in my private plans |
| [`LykanOS`](https://github.com/Artifex-Technologies/LykanOS) | Arch-based security edition (formerly Chymaera OS); Sarina is part of it | ISO profile, package set, what it needs from Sarina (its `CLAUDE.md`, items 1-7) |
| [`Yggdrasil`](https://github.com/Artifex-Technologies/Yggdrasil) | The desktop of both distros (panel, Settings, Agora) | Sarina's place in the panel and Settings (from her integration file); the Agents item that runs `sarina fleet-status --json` |
| [`Argus_Firmware`](https://github.com/Artifex-Technologies/Argus_Firmware) | Flipper Zero firmware fork | RPC wire format (`assets/protobuf/`), the BLE budget |
| [`Argus_App`](https://github.com/Artifex-Technologies/Argus_App) | qFlipper fork; desktop operator console | **The Sarina control API**, datastore, exporters |
| [`Heimdall`](https://github.com/Artifex-Technologies/Heimdall) | Security agent watching Sarina (formerly Chymaera_Sentry) | Its own detection engine; reads Sarina's session files, read-only; the review, grant and containment surfaces |
| [`Limbo`](https://github.com/Artifex-Technologies/Limbo) | Sandbox that runs guest VMs (Linux/Windows) as seamless windows; quarantine and validation runs | The agent socket Sarina uses (section 8) |
| `Kairos`, `Daedalus_CAD` | Frame generation for games (Vulkan layer); a CAD application (Rust) | Not Sarina contracts; listed so the repo set is complete |
| `Sarina` (this repo) | Local-model agent shipped in both distros | The client/advisory surfaces below |

> **Each contract is owned by exactly one repo, and it is usually not this one.**
> Where a sibling has published a spec, that spec wins and Sarina conforms. This
> file records what Sarina implements against, not what Sarina wishes were true.

---

## 1. Sarina ↔ Labyrinth_OS and LykanOS — **live**

Sarina ships *in* both distros as the package `sarina-git`, built from this repository.

**Two hosts, one Sarina.** Labyrinth_OS owns the `sarina-git` recipe and publishes the package in its signed
`[labyrinth]` repository; LykanOS installs the same package from there (it builds nothing itself). So the packaging
contract below serves both, and nothing in Sarina may assume one of them. On Labyrinth OS she is optional (installed from
Agora); on LykanOS she is part of the system. What Sarina does on Labyrinth matters most day to day: troubleshooting
drivers and updates by validating in Limbo first (the Driver Lab is not built), and not fighting games for the
graphics card's memory (the council runs local members one at a time by default for the same reason).

### The packaging contract (owned by Labyrinth_OS)

`Labyrinth_OS/packages/pkgbuilds/sarina-git/PKGBUILD` builds this repo directly and **breaks if any of these move**.
Checked against that recipe on 2026-11-26, the checks it runs on 2026-12-22:

| Path here | Used for |
| --- | --- |
| `rust/` | `cargo build --release --locked --bin sarina-rs --bin sarina-tone` → `/usr/bin/sarina`, `/usr/bin/sarina-tone`; `check()` runs `--test sarina_rs`, `--test parity_tone` and last `rust/parity/shipped-build.py` on the built `sarina-rs`; no cargo feature, ever: `testhook` (the tests' own Heimdall lock and signed list) must not be in a build that is installed |
| `packaging/helpers/` | `sarina-helpers` → `/usr/lib/sarina/sarina-helpers` (the ML/voice helper); `check()` runs its tests |
| `packaging/voice/` | `sarina-voice` → `/usr/bin/sarina-voice` (the spoken-question programs; the image's `labyrinth-ask-sarina` and friends link to it); `check()` runs its recorded cases with `--features testhook`, in a target folder of their own |
| `packaging/voiced/` | `sarina-voiced` → `/usr/bin/sarina-voiced` (the voice service); `check()` runs its tests |
| `packaging/skills/*/` | → `/usr/share/sarina/skills/` (with their `sections/`) |
| `packaging/arch/sarina-service.service` | → `/usr/lib/systemd/system/` |
| `packaging/arch/sarina.sysusers` | → `/usr/lib/sysusers.d/sarina.conf` |
| `packaging/arch/service.env.example` | → `/etc/sarina/` |
| `README.md`, `LICENSE` | → `/usr/share/doc/sarina-git/`, `/usr/share/licenses/sarina-git/` |

The recipe also installs Labyrinth's own `sarina.integration.conf` (Yggdrasil's `assistant` integration file) from its
folder. **Entry points the ISO expects on `PATH`:**

| Command | Target |
| --- | --- |
| `sarina` | the Rust build (`rust/`, `sarina-rs`) |
| `sarina-gui` | a link to `sarina` |
| `sarina-service` | a link to `sarina` |

**Runtime dependencies must exist in Arch's repos** (the Rust build needs only glibc; the helper's ONNX Runtime,
whisper.cpp and espeak-ng are optional and loaded at run time). A dependency Arch does not have needs its own recipe in
Labyrinth's repository first, so **adding a dependency here is a cross-repo change**: say so in the commit message with
`CONTRACT:` so the distro side can grep for it.

### What LykanOS asks of Sarina

The distro ships a **small hand-picked tool core**, not `blackarch-*` category
groups. The groups were tried and abandoned (thousands of packages, unresolvable
`lib32-*` deps, provider menus, an ISO too large for CI). Everything past that
core is Sarina's job. What its contract asks for, and what exists:

| # | What | State |
| --- | --- | --- |
| 1 | **Install-time tool selection**: ask what the machine is for and install accordingly, instead of a guess baked into the ISO | not built |
| 2 | **Categorisation** | built: "Menu categorisation" below |
| 3 | **Data analysis**: making sense of scan and capture output in place (the reason the agent is in the OS at all) | captures: `chymaera-analyze` (section 3); other scan output: not built |
| 4 | **`blackarch_compat` against a real Docker daemon**: the safety check behind (1) | unit-tested only, never run against real Docker: treat any category it reports as unvalidated. (The 2026-11-11 dead-code clean-up deleted it by mistake and put it back the same day: LykanOS's contract names it as Sarina's to provide.) |
| 5 | **Crash diagnosis** | `crash_detail` and `system_status` (read-only), `system_fix` (named, reversible repairs) |
| 6 | **Proton VPN lifecycle** | not built |
| 7 | **Agent manager** | built: "Agent fleet" below |

Do not add tools to the distro's `packages.x86_64` to work around the gap; that
re-creates the problem the categories caused.

### Menu categorisation — **live** (`sarina desktop-audit`)

`desktop.rs` (Go `go/desktop`) answers ask (2). Read-only by default: it reports, and writes
only with `--apply`. **General-purpose, not security-specific** — the problem is
any package shipping a bare binary; BlackArch is where it is worst.

Two jobs, matching the distro's own split:

- **Repair** — an entry exists but carries no registered Main Category, so it
  has no menu location. `desktop-file-validate` states this directly for a real
  `burpsuite.desktop`: *"does not contain a registered main category;
  application might only show up in a catch-all section"*. The 52
  `blackarch-*` groups and their `X-BlackArch-*` desktop tokens are mapped to
  spec-valid categories.
- **Create** — the package ships no `.desktop` file at all.

**Three signals, cheapest first**, so a run with no model is still useful:
pacman *group* → *description* keyword rules → optional semantic match against
prototype vectors (`--model-dir`). Measured against Arch's real repos, the
**description is usually the only signal that exists**: all 11 security tools
sampled from the distro's core (`nmap`, `sqlmap`, `hydra`, `metasploit`, …) come
from `extra`, ship **zero** `.desktop` files, and have `Groups: None`. The group
path only fires for packages actually installed from `[blackarch]`.

**Two filters do most of the work**, and removing them fills the launcher with
noise:

| Filter | Why |
| --- | --- |
| `NoDisplay=true` / `Hidden=true` entries are never touched | 93 of 108 entries on a minimal Arch install are hidden service files |
| only explicitly-installed, application-shaped packages | 35 of 725 installed packages are explicit; `qt6-base` otherwise scores well enough on description alone to be proposed |

Reversible by construction: writes go to the **user** application directory (no
root, survives upgrades), every file carries `X-Sarina-Generated`, and
`--remove-generated` deletes exactly those — verified to leave hand-written
files alone. A repair rewrites one line of a *copy* of the original, preserving
`MimeType`, desktop actions, and translated names, because a user-level file
replaces the system one outright rather than merging.

**Known limitations:** the emitted `Security` token is what Yggdrasil's start
menu files under its Security folder (it checks `Security` before any other
category). freedesktop says `Security` should be paired with `Settings` or
`System`, so `Network;Security;` draws an informational hint from
`desktop-file-validate` (validation still exits 0). Generated entries set no
`Icon`, so they take a generic fallback.

---

### Agent fleet: Omarchy's agents panel — **live** (`sarina fleet-*`)

Answers LykanOS's contract item 7. The distro adopted
[Omarchy](https://github.com/omacom/omarchy)'s desktop, whose bar has one panel
showing every AI agent on the machine. The panel is a pure display: each agent
is one JSON record in `~/.local/state/omarchy/agents/usage/`, and **any file
that lands there becomes a tab**. Three steps, built in increasing order of
power and risk:

1. **`sarina fleet-usage`** — prints (or, with `--write`, writes)
   `sarina.json` from Sarina's saved sessions, in the exact shape Omarchy's own
   Codex collector prints (verified against `bin/omarchy-agent-usage-codex` at
   Omarchy v4.0.4). Omarchy's panel regenerates records by running every
   `omarchy-agent-usage-*` script in `$OMARCHY_PATH/bin` and writes each script's
   **stdout** to `<agent>.json` itself, so the distro ships a one-line wrapper,
   `omarchy-agent-usage-sarina`, that runs `sarina fleet-usage` (no `--write`;
   that flag is for standalone use, e.g. a timer). Session totals are cumulative, so a session's
   tokens are attributed to the local day its file was last written.
2. **`sarina fleet-status [--suggest]`** — **read-only.** Reads every record in
   that directory (Claude Code, Codex, ...) into one view of usage and limits,
   and optionally names the agent with the most headroom. **The records are
   untrusted data written by other programs:** control and bidi characters are
   stripped, text is truncated, ids must match `[a-z0-9][a-z0-9_-]{0,31}`,
   numbers are clamped, files over 1 MiB are skipped. Unknown headroom is never
   ranked as unlimited. **`--json`** (2026-11-18) prints the same sanitised view
   as one object for a desktop's top bar (Yggdrasil's Agents item):
   `{"agents": [{"id", "name", "ready", "stale", "updatedAt", "todayTokens",
   "weekTokens", "totalSessions", "limits": [{"label", "percentUsed" (null when
   unknown), "resetsAt"}], "statusText"}], "self": {"id": "sarina", "name",
   "running", "lastActive"}}`, plus `"mostHeadroom"` (an id, or `""`) with
   `--suggest`. `self` is Sarina from cheap signals only: `lastActive` is the
   newest of her session folders' own times (a save renames the file in, so no
   session file is opened) and `running` is whether a process's first argument
   ends in `sarina-service`. The reader treats every string as untrusted again.
3. **`sarina fleet-launch <agent> [prompt]`** — **proposal-first.** Omarchy
   starts agents in their auto-approve modes (`claude --permission-mode auto`,
   `gemini --yolo`, ...). This launcher has **no way to add such a flag**; each
   agent asks before acting. It prints the proposal, needs a human's `y` (or
   `--yes`), refuses if the prompt changed after the proposal, and appends every
   attempt to `~/.local/state/sarina/agent-launch.jsonl` for Heimdall to
   read — prompt as a SHA-256, a length and a 60-character preview, never in
   full. **It is a CLI command only and is deliberately not a model tool**
   (`rust/sarina/tests/fleet_invariant.rs` checks no tool can reach it, as Go's
   `go/chymaera/fleet/invariant_test.go` does), so a prompt-injected model cannot trigger it. `crush` and `openclaw` are
   unsupported and say why.

Not yet verified against a running Omarchy shell: whether the panel draws
Sarina's tab correctly. The record matches the fields the panel's QML reads,
but that was read from source, not observed.

### The Tarot add-on — **live** in this repository (`sarina-tarot`, `addons/tarot`)

Tarot is an add-on: a package of its own, on both distros, that Sarina does not need. Three repositories meet in it, and
this one owns the shapes between them.

- **Sarina** (here) has the server, `rust/tarot` (the program `sarina-tarot`: an MCP server on standard input and output
  with fifteen tools, and the commands `status`, `card`, `voice-prefetch`, `begin` and `show`), and the files its
  package installs, `addons/tarot` (the add-on file, the skill, a hidden menu entry). The program has no network code and
  writes only into its own state, data and config folders and, when a reading is finished, into `Tarot/` in the vault
  (docs/VAULT.md).
- **Yggdrasil**'s side is **agreed**: the window, `sarina-tarot-window`. It only displays: it reads `view.json` from
  the state folder, writes its process id to `window.pid`, closes itself on a view of kind `close`, and runs
  `sarina-tarot begin SPREAD` (the program beside it) when a spread on the menu is clicked. The exact shape of all four
  is [`rust/tarot/VIEW.md`](../rust/tarot/VIEW.md). The window is optional: without it the server works by voice and
  text.
- **Labyrinth_OS**'s side is **agreed**: the package recipe, with the program as `/usr/bin/sarina-tarot`,
  `addons/tarot/tarot.json` as `/usr/share/sarina/addons/tarot.json`, the skill under
  `/usr/share/sarina/skills/tarot/`, the menu entry under `/usr/share/applications/`.

Rules that hold on every side:

- The server starts one program only: the file `sarina-tarot-window` in the folder of its own executable. It never
  looks in `PATH` or the home folder, honours no variable naming another program, signals nothing and talks to no window
  manager. So the window must be installed beside the server (both in `/usr/bin`).
- `view.json` is a display. Texts in it (a question, a reflection) are what a person or a model said; the window draws
  them and never acts on them. `begin` takes one of the eight spread names and nothing else.
- The prefetch prints one JSON object, `{"ran": "mcp__tarot__<tool>", "result": "..."}`, or nothing. The core runs it
  (never the voice program) on a spoken turn that is tarot's, writes the sentence around it and treats `result` as
  untrusted data (docs/CONTRACTS.md "Add-on files", "The spoken part").
- The live marker (`active` in the state folder) is how words without "tarot" in them ("another one", "that's all")
  still reach tarot: it holds the Unix time until which they do. It counts only as the account's own file in the
  account's own folder.
- No other MCP server may have a name whose tools could be taken for tarot's (`tarot_`, `tarot__x`): the operator's keeps
  the add-on out, and the add-on keeps a workspace's out (docs/CONTRACTS.md "MCP server definitions").
- The add-on file marks one tool read-only, `tarot_state`, because it is the only one that writes nothing.
- The core reads the add-on file only when it and its folder are root's and no one else may write them, and skips the
  whole file for one field out of shape (docs/CONTRACTS.md "Add-on files"): the package installs it mode 0644, owned by
  root, and the server's `command` as the canonical `/usr/bin/sarina-tarot` (root's, mode 0755).

## 2. Sarina ↔ Argus_Firmware — **live (read-only)**

The firmware project set the boundary: *"anything that writes to hardware should
stay behind explicit human approval for now."* Sarina honours it.

**Implemented** in `rust/sarina/src/chymaera/firmware.rs`:

| Command | What it does |
| --- | --- |
| `sarina chymaera-device-info [--file F] [--expected-commit SHA]` | Parses captured `device_info`; warns on stock firmware, invalid enclave, dead radio, a version git could not produce, or a commit that does not match the tree. Notes a development build without failing. Exit 1 on any warning. |
| `sarina chymaera-merge-report --cwd <firmware> [--upstream-ref upstream/dev]` | Reports what merging upstream would touch, **without merging**, using the existence test below. |

### Merge risk — decided by upstream existence, not path

The firmware repo corrected an earlier version of this classifier: risk is not
which directory a path sits in, it is **whether the path exists upstream**. A
file absent from `upstream/dev` cannot produce a merge conflict no matter where
it lives — module-style code (`menu_wii.c`) has to sit inside an upstream
directory for its `#include` to resolve, but is still a new, non-conflicting
file. `merge_impact()` now tests existence directly
(`git ls-tree -r --name-only <upstream_ref>`), not a path prefix:

| Tier | Test | Meaning |
| --- | --- | --- |
| `high` | exists upstream **and** upstream also changed it | will conflict |
| `medium` | exists upstream, upstream did not move it | conflicts only if upstream moves it later |
| `low` | does not exist upstream | additive, cannot conflict |

A path-prefix `area` label (`wire-format`, `core`, `build`, `external-app`,
`docs`) is still attached to each result for context, but it no longer drives
the tier. If the count of `high`+`medium` files exceeds
`REBASE_POLICY_BUDGET` (12 — the firmware project's own number, "roughly a
dozen"), the report prints a policy alarm: that many non-additive first-party
files means the "add directories, don't edit upstream files" policy is being
violated, which matters more than any single file's risk.

The firmware repo confirmed `applications_user/` as the common case (existing
classifier assumption unaffected there) and named the current complete
medium/high set for their tree: `scripts/version.py`,
`applications/services/loader/loader_menu.c`, `fbt_options.py`.

### The BLE budget — a hard constraint on anything Sarina ingests

Streaming targets **BLE to a laptop running LykanOS**, not USB. The
firmware repo owns these numbers:

| Constant | Value |
| --- | --- |
| Bytes per GATT notification | 243 |
| Max per TX call | 486 |
| Connection interval | 7.5 – 45 ms |

That is a ceiling of roughly **5–30 KB/s** — about an order of magnitude *worse*
than USB CDC — and it is to be **measured, not designed against**.

**What this forbids Sarina from building:** any ingest path that assumes raw IQ,
full 802.11 capture, or a live spectrum waterfall. What fits: decoded events,
RSSI sample streams, BLE advertisement records, scan tables, periodic telemetry.
Reduction happens on-device; where fidelity matters, the device captures to SD
and the file is pulled over RPC storage afterwards.

### Transport tiering — Sarina must check the tier before invoking

The firmware tiers every feature by transport rather than pretending the two are
equivalent:

| Tier | Transports | Covers |
| --- | --- | --- |
| **USB-only** | USB CDC | bulk capture retrieval, SD/file sync, firmware update, high-rate or raw sampling |
| **Either** | USB CDC or BLE | control/commands, device info, decoded events, RSSI streams, scan tables, telemetry |

Rule of thumb from that repo: *if it would take more than a few seconds at
~10 KB/s, it is USB-only.* A USB-only feature **refuses a BLE session outright**
with a presentable error rather than degrading silently. Sarina should surface
that refusal as-is and, where it can, learn a feature's tier *before* invoking
it rather than discovering it by failure.

Connection shape, for any headless setup: the Flipper is a BLE **peripheral**
running a serial service; a Linux client connects over BlueZ and speaks the same
protobuf RPC used over USB. Pairing uses `GapPairingPinCodeShow` with bonding —
**a PIN appears on the device screen and must be confirmed by a human**, which
rules out fully unattended pairing.

### Firmware version reporting

As of 2026-10-24, `scripts/version.py` composes `firmware_version` as
`ARG-<upstream>r<ours>` — e.g. `ARG-1.4.3r1` — or `ARG-1.4.3-dev` when no
`ARG-1.4.3r*` tag exists yet. Builds after a tag keep the tag's name: the `+N`
commit-count suffix was dropped by maintainer choice (firmware `ebe7ab9e`), so
the separate, exact `firmware_commit` field is what tells two builds apart.
`firmware_origin_fork` reads `Argus`. `chymaera-device-info`
(`rust/sarina/src/chymaera/firmware.rs`) parses this format, with `+N` still
accepted as optional, and notes the tracked upstream release and dev-build
status **without failing the check**. Older devices may still report the
interim `1.4.3-CHY-0.1.0[+N]` format (fork `Chymaera`) or the pre-2026-09-12
`git describe` form. `unknown` is still a warning — it means git failed outright.

Argus_App uses the same scheme for its own version (`ARG-1.3.3r1`, after
qFlipper 1.3.3). Since 2026-10-24 it warns in its Update/Install confirmation
when `firmware_origin_fork` is not `Official`, because those channels install
official firmware over the fork.

The upstream release (`GitVersion.UPSTREAM_VERSION` in the firmware's
`scripts/version.py`) is a **hand-maintained constant**, not derived from git —
release tags aren't ancestors of `dev`. It can go stale after an upstream merge;
`chymaera-merge-report` does not check it.

### Hard boundaries Sarina will not cross

- No flashing, no `fbt flash*`, no `update.fuf` option-byte edits.
- No edits to `assets/protobuf/` — that is the firmware↔app wire contract.
- No unattended firmware-core patches. Sarina may *recommend* an external app
  over a core patch; it does not apply core patches itself.

---

## 3. Sarina ↔ Argus_App — **live (client implemented)**

**The App owns this contract.** Its spec is
[`docs/SARINA_API.md`](https://github.com/Artifex-Technologies/Argus_App/blob/main/docs/SARINA_API.md),
implemented in `backend/chymaera/sarina/sarinaserver.cpp`. Sarina implements the
client half in `rust/sarina/src/chymaera/console.rs` and does not extend the protocol.

| Aspect | Value |
| --- | --- |
| Transport | Newline-delimited JSON over TCP, loopback only; non-loopback peers dropped |
| Port | **44700** |
| Default state | **Off.** Started from the app's console page (`ChymaeraConsole.qml`), `Chymaera.startServer(port, token)`, or headlessly (below) |
| Auth | Optional `"token"` field on every request; mismatch → `{"ok":false,"error":"unauthorized"}` |
| Request | `{"cmd": "status", "id": 7, "token": "optional"}` |
| Response | `{"ok": true, "id": 7, ...}`; failures carry `"error"` |

Commands Sarina implements, from the App's v1.0 set: `ping`, `help`,
`status`, `log.tail`, `session.start`, `capture.list`. (`log.add`,
`session.end` and `capture.import` had client methods nothing called; they were
removed 2026-11-11.) API v1.1 (2026-09-12) added `device.status` and
`capture.pull`, both read-only; Sarina does not call them yet.

```bash
sarina chymaera-console [--host H] [--port 44700] [--token T] [--captures N]
```

The token may come from `CHYMAERA_CONSOLE_TOKEN` instead of the command line.

**Starting the server without a GUI.** The App ships a headless CLI, which is
how this works on a server, over SSH, or under WSL where Qt Quick may not
render — and therefore the path that matters most on LykanOS:

```bash
qFlipper-cli chymaera serve 44700 <token>   # starts the API, streams the event log
qFlipper-cli chymaera selftest              # end-to-end check, includes an API ping
```

`selftest` is the fastest way to tell whether a Sarina-side failure is Sarina's
fault or the app's.

### Capture analysis — Sarina reading, not extending

`sarina chymaera-analyze` (`rust/sarina/src/chymaera/analysis.rs`) pulls records via
`capture.list()` and works only with the `meta` JSON field the App already
attaches to each one — it does not parse `.nfc`/`.sub` files itself, and never
will; that parsing is the App's job (§4's boundary). Statistical analysis
(duplicate NFC UIDs, rare Sub-GHz frequencies) needs only the fields the App
already documents in "Capture record shape." An optional `--model-dir` adds
semantic grouping via the ML helper's `group` request (`sarina-helpers`, a local embedding model) —
this is Sarina-side only and adds nothing to the App's contract.

**Rules Sarina follows here:**

- Sarina reads the datastore **only through this API**, never by opening the
  SQLite file at `status.datastorePath` directly — schema changes stay behind
  the contract and nothing contends for the file lock.
- New commands get proposed on the App's board **before** any client code.
- Destructive device operations are deliberately not exposed, and Sarina does
  not work around that.

> **Superseded:** an earlier version of this file proposed a different shape for
> this API (HTTP, port 8900, bearer header). The App had already built and
> documented the protocol above. Their spec is authoritative; the proposal is
> withdrawn and this section describes what is actually implemented.

**One point still worth the App instance's judgement:** if commands that
transmit, flash, or mutate device state are ever added, they should require an
approval the operator granted in the app's own UI. An assistant should not be
able to make a Flipper transmit because a model decided it was a good idea.
Read paths need no such gate. Recorded as a request, not a demand — that repo
owns the call.

---

## 4. Sarina ↔ Heimdall — two contracts, opposite directions

### 4a. Heimdall reads Sarina's session files — **live (reader-owned)**

Heimdall is a separate process with no import dependency on Sarina. It
polls the agent session files in `/var/lib/sarina/sessions/*.json`, the shared
session folder the Sarina service writes (`agent_session_dir` in
`/etc/heimdall/config.json`; `messages` as objects with a `role`; the API key
is never written). A workspace's `.port_sessions/agent/` has the same shape but
is not what the live Heimdall reads. Heimdall's `agentsource` is the reader; `sarina doctor`'s
`session_contract` check reports files that do not have the shape it expects.

Since 2027-01-02 the file holds no secret value in clear: a rule that looks at a
call's arguments or a result finds `[REDACTED:<kind>]` in its place
(docs/CONTRACTS.md, "Session files").

The shape is Sarina's persistence format, kept stable on purpose because
something outside the repo now reads it. A change to it needs a
handoff note (docs/plans/LOG.md, private) and a matching change in Heimdall.

A session file is a transcript, never a grant (2026-12-08). The permissions,
folders, server and model in it record the run that wrote it; `sarina resume`
runs with what a new `sarina chat` on the same command line gets now, goes on
with this run's server when the file names another (since 2026-12-09: the
file's server is never dialled, and a notice on standard error says so), and
takes a limit from the file only where it is lower than its own. The system
message is this run's too (since 2026-12-09): the one a new chat on the same
command line sends, never the one in the file. Since
2026-12-09 a file names only itself: it is loaded by its name, an id of
letters, digits, `_` or `-`, and only when the `session_id` inside is that
name; and the model's own file tools do not write into the session folder.
Since 2026-12-10 the response schema and the compaction thresholds are this
run's as well, no conversation starts where the session folder is the
workspace or a folder above it, a file's tool calls open no tool set, and
`sarina chat --session-id-file FILE` tells a caller the id of the session it
saved. A program that continues a session passes its flags on every turn
(docs/CONTRACTS.md, "Session files").
(The legacy Python `session_store.py` layout, a flat `messages` list directly
under `.port_sessions/`, is no longer what Heimdall reads.)

Since 2026-11-24 (Heimdall's HEI-9) Heimdall also reads, by name, the
arguments of the file-writing tool calls in an assistant message:
`write_file` and `vault_write` (`path`, `content`), `edit_file` (`path`,
`new_text`) and `forge_write` (`name`, `files[].path`, `files[].content`).
Its `agent-watermark` detector looks through the written text for the marks
`stego_inspect`'s watermark scan finds (invisible characters, variation
selectors, look-alike letters, trailing whitespace that spells something). A
renamed tool or argument is simply not seen there, so renaming one of these is
a contract change on both sides.

Heimdall never writes into the session folder and never opens a Sarina
process's sockets or files other than this one directory.

### 4b. Sarina consults Heimdall's governance API — **live, opt-in**

The reverse direction, added 2026-09-26: `heimdall.rs` calls Heimdall's
`POST /v1/review` over loopback HTTP, opt-in via the `HEIMDALL_REVIEW_URL`
environment variable. The shared scan gate in `guard.rs` (used by curated-memory
writes) consults it *after* its own in-process checks pass, and folds an actual
`"deny"` response into the same blocked result those checks already produce.
No call site outside `guard.rs` consults it.

**Renamed 2026-10-10:** the variable was `SENTRY_REVIEW_URL`. The old name is
still read when `HEIMDALL_REVIEW_URL` is unset, so existing deployments keep
working; new setups should use the new name.

**Fails open on Heimdall's absence, fails closed on an actual verdict.**
Unset `HEIMDALL_REVIEW_URL`, or an unreachable/erroring Heimdall, and
the consultation returns nothing — the gate falls back to its own
in-process result exactly as before this integration existed. Heimdall is
optional infrastructure, not a hard dependency; but a real `"deny"`
response blocks the write, same as an in-process match would.

**Why this isn't pointless redundancy** even though Heimdall currently runs
the identical three pattern lists Sarina's own in-process check does: the
point is that Heimdall's copy runs in a separate OS process this repo cannot
reach into. A compromised or sufficiently manipulated agent session could
in principle disable or bypass its own in-process
checks from within its own process; it cannot touch Heimdall's.

Marked **live** rather than proposed because both halves are built,
tested, and verified working together over a real loopback connection —
not a claim that the shape will never move. A breaking change to the
`/v1/review` request/response JSON needs updating this section,
`heimdall.rs`, and Heimdall's own
`internal/governance`/`internal/api/review.go`, together, in one commit.

Heimdall's side of the contract:
[`Heimdall/docs/CONTRACTS.md`](https://github.com/Artifex-Technologies/Heimdall/blob/main/docs/CONTRACTS.md)
("Review"). The history is private.

### 4b2. Heimdall's grant gate — **live, off until the owner switches it on**

Sarina may ask for more than she has (a hand-off to a tier off this computer, a higher access tier) and never grant it to
herself. She files a request with Heimdall (`POST /v1/requests` on the host of `HEIMDALL_REVIEW_URL`, `heimdall.rs`, Go's `go/heimdall/grants.go`
`RequestGrant`) and reads the owner's answer from `/etc/heimdall/grants.json`, a file only root writes (`sudo heimdalld grant
approve|deny|tier`), never from an HTTP answer. The file existing switches the gate on. Two call sites only:
`config.AccessTierFromEnv` (the tier is the lower of `SARINA_ACCESS_TIER` and the file's cap) and `tiers.Router.attempt`
(a tier off this computer needs an unexpired approval, whatever its `auto`). The router sends the running session's id
with the request (`session_id`) and reads an approval that names a session as good for that session only; an approval
without one is good for any. A file not root's, writable by others or damaged allows nothing.
Since 2026-12-22 Sarina also undoes, when a call of one of her tools ends, a new line with `SARINA_ACCESS_TIER` (or the
service's `SARINA_SERVICE_PERMIT_*` and `SARINA_SERVICE_TOKEN`) in `sarina.env` and in the files that set them for a later
program, whoever wrote it, and her bash tool refuses the plain forms of a command that reads or writes Heimdall's
configuration (`docs/ACCESS_LADDER.md`). That is no hold: a program of the same account can act later or end Sarina first. The
cap in Heimdall's file is what holds. Heimdall's side: `docs/GRANTS.md` and `internal/grants`. Since 2026-11-05 Heimdall's API answers only root,
its own account, `sarina` and members of `wheel` (identified by the kernel's socket table; no client change).

### 4c. Heimdall asks Sarina for an advisory — **live, opt-in**

Added 2026-10-04 at the owner's request. When Heimdall quarantines a Limbo guest
(section 8) it may ask Sarina for an opinion for the human who must decide. It
uses Sarina's service API (`sarina-service`, `POST /v1/sessions` then
`/chat`) with `tool_allowlist: []`, meaning the session has **no tools at all**;
bearer token if configured, loopback only. The evidence is sent framed as
untrusted data (it comes from a guest that may be hostile).

**Why an allowlist and not just `allow_shell=false`:** `AgentPermissions` only
*deny at call time*; the model is still offered every tool. Heimdall's first
version relied on those flags, and the chain test showed the advisory model was
offered ~70 tools (`web_fetch`, `memory_add`, `config_set`, `mcp_call_tool` ...),
most of which those flags do not gate. `tool_allowlist` (additive field on
`POST /v1/sessions`) removes tools from the session entirely; the response's
`tools` field reports how many it really has, and Heimdall refuses to send evidence
unless that is 0, since an older service silently ignores unknown fields.

**Sarina's answer is an advisory and nothing else.** Heimdall stores it on the
quarantine record, where Limbo bounds and cleans it and the human sees it
labelled as untrusted. It cannot change a record's status or release a guest;
only a human verdict can. Assume the advisory can be wrong or manipulated; the
design makes that survivable rather than relying on Sarina resisting it.

An advisory that is not for a critical alert waits while a conversation with Sarina is
open: a fresh `conv-*.session` marker in `$XDG_RUNTIME_DIR/labyrinth-sarina`, kept by the
voice program, by `sarina app-host` during a run or while the window has a conversation
open, and by the interactive `sarina chat` (docs/CONTRACTS.md "The spoken-question
programs" and "The app host"). Heimdall reads only the markers' names and times. What a marker
holds (the session's id) is for Sarina's own programs: the app host and the web console delete no
conversation that a fresh one names, nor any while one names none (since 2026-12-31). The service,
the web console and `sarina resume` name the saved conversation they are answering in with a marker
of another name, `turn-*.session`, which Heimdall does not count and must not: an advisory is such
a turn itself, and a program that asks the service every few minutes would hold up every advisory.

This is Heimdall initiating contact with Sarina, which Heimdall's contract had not
allowed before; recorded in both repos. It needed one additive Sarina change,
the `tool_allowlist` field and `tools` count described above.

### 4d. Heimdall asks Sarina to analyse a held file — **live (2026-11-17), needs setting up**

I approved this on 2026-11-17 (Ghidra BSim followed on 2026-11-18, below). When Heimdall holds a file
(its immunity quarantine, Heimdall `docs/IMMUNITY.md` "Sarina's analysis"), root's
`heimdalld immunity analyze --sarina SHA256` asks Sarina for a static analysis with
`reverse_engineer`. Same service API as 4c, with `tool_allowlist: ["reverse_engineer"]`,
no shell, no writing, `max_turns` 12, `max_tool_calls` 10, `timeout_seconds` 300.
Heimdall sends the file only if the create answer reports `tools: 1` (an older service
that ignores the allowlist reports every tool; a service without the tool on reports
0) and closes the session on every path.

- **The file.** Heimdall lends an uncompressed, read-only copy at
  `/var/lib/heimdall-sarina-share/<sha256>.sample` (root:sarina 0440) only while it asks.
  The service account's labyrinth quarantine folder
  (`/var/lib/sarina/.local/share/labyrinth/quarantine`) is a link to that folder, so
  labyrinth-rea shows it as `/quarantine/<sha256>.sample`, and that is the path Heimdall
  names. `reverse.rs` (and Go's `go/reverse`) read a path written as the sandbox shows it
  (`/quarantine/...`, `/samples/...`) as that folder, then check it like any other:
  `..` is resolved first, a link out of the folder and anything outside the two folders
  are refused as before.
- **What the service needs.** `SARINA_REVERSE=on` in `/etc/sarina/service.env`, and REA
  and Ghidra readable by the `sarina` account (`LABYRINTH_APPS`). With that on, a service
  session that does not narrow its tools is also offered `reverse_engineer`,
  `stage_binary` and `draft_yara_rule`.
- **The answer is untrusted text.** Heimdall keeps it (32 KiB at most) with the held file
  as `sarina_analysis`, shows it labelled as hers, and turns a YARA block in it into a
  rule draft only (root tests it, I approve it). It cannot release, delete or run
  anything. The session is in the session folder like any other, so Heimdall's watch
  reads it.
- **When.** Heimdall's switch `sarina_analysis`: `ask` (default, only when I ask), `auto`
  (every new held file ClamAV does not know), `off`. Never while Sarina is contained; one
  at a time; 20 minutes at most.

- **Similar programs (2026-11-18).** When the service account's similarity library
  exists (`/var/lib/sarina/.local/share/labyrinth/rea-work/bsim/library.mv.db`, a Ghidra
  BSim database made once at setup), Heimdall's request adds a fifth point: run
  `reverse_engineer` with the command `similar` and copy the closest programs and
  functions with their scores. `similar` compares the file with every program analysed
  there before and then adds it, inside the same sandbox; the kept analysis records
  `similar: true`. The names it reports come from earlier files: untrusted like the rest.

Keep the exact-name `tool_allowlist` filter, the `tools` count, the tool's name, the
`similar` command's name and the `/quarantine` reading: Heimdall depends on them.

### 4e. The check-up asks a held file back: **live**

When a service or program that no longer runs needs a file Heimdall holds, the check-up (`labyrinth-sarina-checkup --held`,
as the owner's account) asks for its release: `POST http://127.0.0.1:8930/v1/quarantine/requests` with
`{"release_if_proven": SHA256, "why": TEXT}` (since 2026-12-22; before, a file in a folder). Heimdall releases it only if it
can prove that the file was there before, and tells the owner. The contract is Heimdall's (its `docs/CONTRACTS.md`, "Asking for a release").

---

## 5. Firmware ↔ App

Not Sarina's contract, recorded so the picture is complete: the interface is
`assets/protobuf/` in the firmware repo, and new capability goes through
`DataExchangeRequest` in `application.proto` rather than new top-level RPC
messages. RPC is transport-agnostic — the same protobuf session runs over USB
CDC or the BLE serial service. Sarina treats that boundary as read-only.

---

## 6. Shared conventions

### Port registry

| Port | Service | Repo | Status |
| --- | --- | --- | --- |
| 8765 | Sarina web GUI | Sarina | live |
| 8899 | Sarina integration service | Sarina | live |
| 44700 | Sarina control API | Argus_App | live |
| 8930 | Heimdall API (loopback; callers checked by account) | Heimdall | live |
| 8931 | Heimdall mesh: alert summaries between the owner's own computers (mutual TLS, enrolled keys; on one non-loopback address the owner picks, off by default) | Heimdall | built, off |

Claim a port by adding it here in the same commit that binds it.

### Rules that apply in every repo

- **Loopback only.** No ecosystem service binds a routable interface by default.
- **Never commit secrets.** No tokens, keys, capture data, or client engagement
  data. Real capture output belongs in gitignored paths.
- **Hardware writes need a human.** Flashing, transmitting, and option-byte
  changes stay behind explicit operator approval, in every repo.
- **Stock compatibility is a hard requirement.** The device must stay usable
  from stock qFlipper; the wire format is not ours to fork.

### Device access on Linux

USB: VID `0483` / PID `5740`, udev rules from the App repo
(`installer-assets/udev/42-flipperzero.rules`), user in the right group. Under
WSL, USB passthrough needs `usbipd-win`. BLE: see the pairing note in §2.

---

## 7. Change protocol

1. Changing anything another repo depends on means updating **this file** and
   `docs/CONTRACTS.md` in the same commit, with a handoff note in `docs/plans/LOG.md`
   (private) and an item in the affected repo's backlog.
2. Use `CONTRACT:` in the commit message for anything on a contract list, so the
   other side can grep for it.
3. A contract marked **proposed** is not a licence to build against it.
4. **Check the owning repo before assuming a contract still holds.** Twice now a
   spec here went stale within a day — the App shipped its API before Sarina's
   proposal arrived, and the distro dropped BlackArch category groups. Read the
   sibling's current board, do not trust this file's summary of it.

---

## 8. Sarina ↔ Limbo — **live (client implemented)**

Limbo owns this contract (`Limbo/docs/QUARANTINE.md`); Sarina conforms.

Sarina uses Limbo to **validate an update or install in a disposable guest
before the real system is touched**, and to troubleshoot. `limbo.rs`
talks to Limbo's **agent socket** (`SARINA_LIMBO_SOCKET`, normally
`/run/limbo/agent.sock`, group `limbo-agent`). Surfaces:

- CLI: `sarina limbo-profiles`, `sarina limbo-validate PROFILE COMMAND...`
- `limbo_profiles` also shows what each profile allows (network mode, whether it
  grants `sudo`, the command time cap), read-only: a model given names alone ran
  `pacman` without sudo on a profile that granted it and then blamed the profile.
- Model-callable tools: `limbo_profiles` (read-only) and `limbo_validate`
  (gated by the same `allow_shell_commands` permission as bash, since it runs
  commands, albeit in a VM). Inert unless `SARINA_LIMBO_SOCKET` is set.

What the boundary is, and who enforces it:

| | |
| --- | --- |
| Sarina names a **profile**, never a manifest | Profiles are written by the human into root-only `/etc/limbo/validation/`; a non-disposable profile is refused. Sarina cannot choose the image, network, shares or devices. (Enforced by Limbo.) |
| Each run is a fresh guest, torn down always | Time, output size and concurrency are capped by Limbo regardless of what Sarina asks. |
| No access to quarantine | The agent socket has no quarantine routes; Sarina cannot see, open, raise or decide one. (Enforced by Limbo's per-socket route tables; tested.) |
| Client refuses any socket not named `agent.sock` | A misconfigured path fails loudly rather than reaching a more privileged socket. |

**A passing run proves the command behaved in the sandbox, nothing more.** It
never applies anything to the real system; a human approves that. The tool
description says so to the model, and a result is returned labelled as such.

**Output is untrusted.** stdout/stderr come from inside a guest that may be
running something hostile: stripped of control characters, truncated, and
rendered under a banner saying it is evidence, not instructions. A failing
command is a *result* (that is what validation is for), not an exception.

Verified against a fake agent socket (`rust/sarina/tests/parity_limbo.rs`, `parity_limbotools.rs`, and Go's tests before them) and, from
Limbo's side, with a real daemon, real sockets and real unprivileged users. Not
verified: Sarina's model actually choosing to call these tools well, since no
model backend runs here.

**Decompiling and disassembling untrusted binaries happens only inside a Limbo
guest** (owner rule, 2026-10-10), whether the reason is malware analysis, driver
troubleshooting or anything else. Neither Sarina nor Heimdall has a decompiler on the
host. The draft way to do it is `packaging/limbo/decompile/`: a human-written Limbo
profile (`decompile`: network none, no sudo, read-only no-exec sample mount) whose
guest image carries radare2 and Ghidra (both run fully offline), a wrapper
(`limbo-decompile triage|functions|disasm|decompile`) that never executes the sample
and returns only capped, cleaned, labelled text, and an operator-invoked skill,
`static-analysis`. A human puts the sample in Limbo's sample directory; Sarina cannot
copy files in. Heimdall cannot call the profile (its advisory sessions have no tools
and it is kept off `agent.sock`); whether it should is an open question, kept in
Limbo's and Heimdall's docs/plans/BACKLOG.md and LOG.md (private). Draft status: the wrapper's own behaviour is tested, the
real radare2 and Ghidra invocations are not. Details and the unverified list are in
that directory's README.

---

## 9. Model council — **live** (`sarina council`, and the `council_ask` tool)

Added 2026-10-10. Several models are asked the same question and their answers
are shown side by side, because different models often disagree and the
disagreement is the useful part. The point for the owner: when Sarina cannot work
something out, or lacks the resources, she can ask Claude, Gemini, ChatGPT or other
online models for research and a second opinion, and ask local models too. It is
advice for a person, never action. (The idea is borrowed from freellmapi's
multi-provider routing; the code is new and does none of its key pooling or
account rotation, which many providers' terms forbid.)

**She asks before she reaches out.** Anything that leaves this machine goes only
after the operator approves the exact text, on every call. Local members answer
without asking.

Operator config: `~/.sarina/council.json` (or `SARINA_COUNCIL_FILE`), never read
from a workspace; a broken file means an empty council, never a wider
destination. Example:

```json
{
  "members": [
    {"name": "local-qwen", "base_url": "http://127.0.0.1:11434/v1", "model": "qwen3"},
    {"name": "claude", "kind": "claude", "model": "<model id>", "api_key_env": "ANTHROPIC_API_KEY"},
    {"name": "gemini", "base_url": "<Gemini's OpenAI-compatible URL>", "model": "<model id>", "api_key_env": "GEMINI_API_KEY"},
    {"name": "chatgpt", "base_url": "https://api.openai.com/v1", "model": "<model id>", "api_key_env": "OPENAI_API_KEY"}
  ],
  "synthesizer": "local-qwen",
  "max_tokens": 1024,
  "timeout_seconds": 90,
  "local_concurrency": 1,
  "max_remote_members": 3
}
```

Member `kind` is `openai_compat` (the default: Ollama, vLLM, OpenAI, and Gemini or
OpenRouter or Groq through their OpenAI-compatible endpoints; check each provider's
docs for the exact URL) or `claude` (Anthropic's Messages API, `base_url` optional).
The model ids and Gemini URL above are placeholders: look them up, they change.

A member may have its own prices, in dollars per million tokens, by the names a session's file has for the session's:

```json
{"name": "claude", "kind": "claude", "model": "<model id>", "api_key_env": "ANTHROPIC_API_KEY",
 "pricing": {"input_cost_per_million_tokens_usd": 3, "output_cost_per_million_tokens_usd": 15}}
```

`cache_creation_input_cost_per_million_tokens_usd` and `cache_read_input_cost_per_million_tokens_usd` are the other two. A
price that is missing is the session's. Under `max_total_cost_usd` a member dearer than the session's model needs its
own, or it is counted too low.

Ways to use it:

| | |
| --- | --- |
| `sarina council [--context-file F] [--members a,b] [--local-only] [--no-synthesis] [--json] QUESTION` | You ask. Each online member asks you to confirm first. |
| `sarina council status [--probe]` | Config only; `--probe` also checks each member answers with one models-list request, no question sent. |
| `council_ask` tool | Sarina asks, when stuck. Offered only when a council is configured (it costs about 480 characters of tool definition per request). Takes one `question`, at most 6000 characters, so there is no way to attach files. |

| Rule | How it is enforced |
| --- | --- |
| Members get **no tools** | Requests are built with no tool definitions; tests read the wire body, for both the OpenAI-shaped and Claude members. |
| **Local vs online is derived from the URL**, not a flag | Only loopback hosts are local. A LAN address is online. A `claude` member with no `base_url` is online. |
| **Online members are asked about on every `council_ask` call**, showing each member's host and the exact text | Through the dedicated confirm channel (`tools::registry::Confirm`; Go's `tools.RuntimeOperatorConfirm`), **not** the `Approver`: the GUI's "allow for this session" grant would turn a per-call question into a standing yes. The Rust tool reads only the context's `confirm`; Go's test fails if `tool.go` touches the Approver. |
| **No way to ask means no online contact** | Service sessions, headless runs, the GUI and the app host (not wired to this channel) get local members only, and the reply says online members were not asked. The interactive CLI and one-shot `sarina chat` can ask. |
| Online members default to `allow_data: [no_secrets, no_captures]` | Same sanitiser as compute tiers (`tiers::guard::sanitize`, Go's `tiers.Sanitize`); capture dumps refuse the member outright. |
| Keys are env-var **names** in the config | A pasted key is rejected; keys are scrubbed from error text. |
| Answers are **untrusted text** | Control characters and terminal escapes stripped, length capped, every answer labelled; nothing is run or applied. |
| The comparison is done by a **local** member only | The synthesizer reads every answer, so an online synthesizer is a config error. Answers are fenced and the model is told they are data. It lists agreement, disagreement and what to verify; it does not vote. |
| Budget | At most `max_remote_members` online members per run (default 3), `max_tokens` per answer, and the token total is printed. Asked by a session (`council_ask`), the members' requests and tokens are the session's own: one that does not fit in what its budgets have left is not asked, one that timed out counts with its longest answer, and under `max_total_cost_usd` an online member is asked only when it has prices, its own (`pricing`) or the session's (used for every member without its own; there is no price table). Without budgets the operator's yes is the cost control. |
| Local members share the GPU | `local_concurrency` (default 1) local members run at once, so a 2080 Ti is not asked to hold several models. |
| Only the entry points reach the council | In Rust only the command table and the chat's tool list name `council`; in Go only `cmd/sarina` imports the package (checked by a test). No other code path can reach the members. |

**Not built, deliberately:** provider-hosted web search or other server-side tools
(each provider does it differently and none was verified here, so a "research"
mode that browses is still future work; today the online models answer from what
they know). Streaming (a comparison reads whole answers anyway). A price table.
Wiring the GUI's approval screen to the confirm channel.

## 10. Sarina's local app — **built** (`sarina app-host`)

I decided on 2026-12-09 that Sarina is local only and never reached through a browser: a native window on Yggdrasil
(`yggdrasil-sarina`) follows and steers the one ongoing conversation through `sarina app-host`, a per-user program on a
Unix socket of the account (`$XDG_RUNTIME_DIR/labyrinth-sarina/app.sock`, 0600, peer checked by account), started by a
systemd user socket unit and ending when idle. No port, no token, no page. The window shows the run as it happens,
answers approval cards (allow once, deny, and for a file write inside the workspace "for the rest of this task"),
stops, resumes and deletes conversations (the voice path's folder, so spoken ones are listed too; one the host's run
is using is never deleted), reviews memory and shows the tiers; it cannot raise what Sarina may do, which comes from the
access tier alone. Sarina works in
the folder `Sarina` of the desktop's documents folder (decided 2026-12-11, following the desktop since 2027-01-02; made
when missing; an older `~/Documents/Sarina` with files in it stays), where a write may be allowed for the rest of a task;
a write outside it is asked every time.

| | |
| --- | --- |
| Provider | Sarina (`rust/sarina/src/app/`) |
| Consumer | Yggdrasil's Sarina app |
| Wire | one JSON object per line, `hello` first each way, requests with `id` and `op`, events with `seq` from a ring of 4,000 |
| Contract | docs/CONTRACTS.md "The app host" |
