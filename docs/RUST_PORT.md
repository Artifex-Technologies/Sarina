# The Rust port of Sarina's Go core

Everything of ours that can be Rust becomes Rust: security first, then stability, then speed. Sarina's Go core (`go/`,
48,159 lines in 212 files, 27,665 lines of tests) is the last big Go program in the ecosystem. Heimdall
(`Heimdall/docs/RUST_PORT.md`, `RUST_CLI.md`) and Limbo (`Limbo/docs/RUST_PORT.md`) set the method, and this port follows
it: the Go behaviour is recorded as fixtures, the Rust code is checked against them byte for byte, anything that parses
outside input gets properties and fuzz targets, then whole binaries run side by side, and a piece switches only when it is
equal.

## Status

| Step | What | State |
| --- | --- | --- |
| 0 | this inventory, the order, the crates, the risks, the switch and the proof plan | **done** (2026-11-11) |
| 1 | the workspace (`rust/`), the fixture writer (`go/internal/parity`), the first leaves with fixtures, properties and fuzz targets | **done** (2026-11-12): shellparse, the bash guards, ValidateArgs, the file tools' guards, testguard, pyfmt, flagx, version (see "Ported"); CI since 2026-11-11 |
| 2 | the file formats: session files, config loaders, llm message types, vecindex, trust, policy, analysiscache | **done** (2026-11-12) but skills' discovery: gojson, the session file (and Save, MigrateDir), config's loaders and AccessTierFromEnv with Heimdall's grants cap, llm's types, repair and normaliser, the permission gate and registry, the tool definitions, vecindex, trust, policy, analysiscache, guard's detectors, agents, the skill file format, sessionsearch |
| 3 | the clients: Heimdall review, embed, llm (OpenAI-compatible and Anthropic), Limbo, MCP, helpers | **done** (2026-11-12) but MCP's definitions loader and manager (with step 4's tools): `gohttp` (a small Go-like HTTP/1.1 client, TLS through rustls), Heimdall's review (`Consult`), `embed`, `helpers`, `limbo`'s client, llm's wire format, transport (`Complete`), Anthropic client and context-window discovery, the MCP stdio client |
| 4 | tools, memory, tiers, the agent loop, runkit, service, cli chat/resume, gui | **done** (2026-11-12 and -13): the file tools (read, list, write, edit, glob, grep), bash with background processes, git_read, the plan-mode tools, the to-do and plan tools, the checks after a code change and check_code; skills' discovery, the skill tool and the long-skill library, MCP's loader and manager, the limbo tools, memory with its review queue and the memory commands, compute tiers (the router, the claude CLI hand-off, wake, Heimdall's grant gate), StateDir; the agent loop (its answer checks, secret redactor and pure helpers, and the loop itself with notes, summaries, plan decisions, resume and sub-agents, against a scripted model); runkit, cli chat/resume, the service with Go's HTTP server (`gohttpd`); Go's local time zone (`tz.rs`) for the prompt's date; the GUI (2026-11-12, night) |
| 5 | the optional packages (crypto, stego, quantum, vault, daily, insight, sysinfo, doctor, forge, ...) | **done** (2026-11-12 to -17): `doctor` (the command and the `sarina_doctor` tool, 2026-11-12, night); the system set `sysinfo` (`system_status`, `crash_detail`, `system_fix`, the skills' "status" and "security" prefetches with `route`) and the math set `trachtenberg` (with SARINA_MATH=auto and SARINA_CRYPTO=auto decided in sarina-rs) on 2026-11-13: `needs_go` no longer hands a chat to Go for SARINA_SYSTEM=on, SARINA_MATH=on or auto, or a SARINA_CRYPTO=auto whose words ask for no crypto; the quantum set (`quantum_sim`, `sarina quantum`), the reverse-engineering set (`reverse_engineer`, `stage_binary`, `draft_yara_rule`) and the council (`sarina council` under SARINA_RS_TRY, `council_ask`) on 2026-11-16: `needs_go` no longer names SARINA_QUANTUM, SARINA_REVERSE or a council file; crypto and stego on 2026-11-16 (every part proved against Go fixtures, then wired: `sarina crypto` and `sarina stego` in sarina-rs, the seven tools and both prefetches; `needs_go` no longer names SARINA_CRYPTO), the vault on 2026-11-16 (reading, recall with and without meaning, writing, its tools and commands: `needs_go` no longer names SARINA_VAULT), daily (`sarina trends`, `sarina daily-report`); insight on 2026-11-16 and -17 (`sarina vault-tidy`; `sarina reflect` and `sarina vault-ingest`, which ask the model, under SARINA_RS_TRY); the forge on 2026-11-17 (its tools and forge-list, forge-approve, forge-remove): every optional set is ported and `needs_go` is gone |
| switch | `sarina-rs` as `/usr/bin/sarina`, the Go build at `/usr/lib/sarina/sarina` for what is not ported | **made** (2026-11-18): the commands below always run in Rust; the same day the last Go-only commands followed (system-status, crash-detail, system-fix, route, trachtenberg, memory-search, voice-chat, fleet-*, desktop-audit, chymaera-*: "The last Go commands"), and `mcp` and `agents` with them, then `version` and the usage (no command, `help`, an unknown one: "The last Go commands", 7), so **no command reaches the Go build any more**, and since the same day **nothing does**: a command with an argument that is not UTF-8 is refused ("The switch", 2026-11-18 (8)); the evals measure sarina-rs; the Go build and its source left the packages and the tree on 2026-11-26 ("The Go side"); begun (2026-11-12): the `sarina-rs` binary (names, Heimdall's lock, unported commands handed to the Go build by execve); the commands without a model run in Rust (memory-*, session-search, session-migrate, limbo-profiles, limbo-validate, tiers status; proved by `rust/parity/cli-differential.py`); chat, resume, skill, memory-review, service, gui and doctor ported and proving (run in Rust only under `SARINA_RS_TRY`; 566 CLI cases, 35 service scenarios and 59 GUI scenarios without a difference; moved on 2026-11-18); packaged on Labyrinth's branch `sarina-rs-switch` (not on main, not installed) |

## Inventory

Lines are non-test Go. "Outside" is what the package touches beyond memory: files (F), processes (P), network (N), the
model API (M), MCP servers (MCP), the tools it gives the model (T).

| Package | Lines | What it does | Imports (ours) | Outside |
| --- | ---: | --- | --- | --- |
| `internal/version` | 7 | the version string (= `VERSION`) | | |
| `tools/shellparse` | 781 | splits a shell command line into its simple commands (for the bash guards) | | |
| `flagx` | 37 | flags anywhere among positionals (over Go's `flag`) | | |
| `testguard` | 60 | under `SARINA_TEST=1`, refuses writes outside the test's folders | | F (lstat, readlink) |
| `chymaera/internal/pyfmt` | 138 | Python's `repr`/`str`/truthiness for JSON values | | |
| `trust` | 167 | behaviour files against Heimdall's signed list (ed25519) | | F |
| `vecindex` | 397 | 2/4-bit compressed vector index (TurboQuant), own file format | | F |
| `heimdall` | 284 | `POST /v1/review` second opinion; the grants cap file | | N, F |
| `embed` | 74 | texts to vectors through Ollama | | N |
| `voice` | 262 | Piper TTS: espeak-ng phonemes, ONNX model | | P, F, onnxruntime |
| `config` | 569 | model and runtime config, env handling, tolerant loaders for saved sessions | heimdall | F (env) |
| `guard` | 115 | the one text gate: invisible Unicode, override phrases, credential shapes | heimdall | N (opt-in) |
| `tone` | 540 | how something was said (pace, pitch), running averages | testguard | F |
| `chymaera/analysis`, `console`, `firmware` | 820 | Argus capture statistics, the console's NDJSON client, firmware advisories | pyfmt | N (loopback), P (git) |
| `llm` | 1,790 | OpenAI-compatible and Anthropic clients, local-model quirks, repair and normalising | config | M |
| `policy` | 370 | operator tool policy: deny-list, trust switch, budgets | config | F |
| `agents` | 345 | read-only sub-agent profiles (built-in and markdown) | guard | F |
| `session` | 962 | the message model, the secret redactor, the session file Heimdall reads, migrations | config, llm | F |
| `tools` | 6,049 | registry, permissions, the bash guards, file tools, exec, procs, verify, todo, plan | config, llm, shellparse | F, P, T |
| `analysiscache` | 97 | content-hash cache on disk | session | F |
| `sessionsearch` | 249 | BM25 phrase search over saved sessions | session | F |
| `skills` | 1,382 | named prompts: format, discovery, the skill tool, long-skill search | guard, llm, tools, vecindex | F, T |
| `mcp` | 1,228 | MCP client for stdio servers, trust-gated | guard, version, llm, tools | P, MCP, T |
| `reverse` | 534 | REA + Ghidra in bubblewrap | heimdall, llm, tools | P, T |
| `tiers` | 2,133 | compute tiers (local, desktop, Claude), sanitising, hand-offs | config, heimdall, llm, session, tools | N, P, M |
| `memory` | 943 | curated memory, every write through the gate | guard, llm, session, sessionsearch, testguard, tools | F, T |
| `agent` | 4,868 | the turn loop: model calls, tool dispatch, budgets, compaction, plan mode, resume | agents, config, llm, memory, session, skills, tools | M, F, P |
| `runkit` | 326 | agent from settings, run results, secret scrubbing (service and gui) | agent, agents, config, llm, policy, session, tiers, tools, trust | |
| `cli` | 1,955 | the command table, chat, resume | most of the above | all |
| `service` | 719 | the integration API on :8899 (Heimdall's advisory, scripts) | agent, cli, config, runkit, session, tiers | N (listen) |
| `gui` | 2,214 | the operator console on :8765 | agent, cli, config, memory, runkit, service, session, tiers, tools | N (listen), P |
| `council` | 962 | several models compared | cli, config, flagx, llm, tiers, tools | M, N |
| `limbo` | 729 | validation runs through Limbo's agent socket | cli, config, llm, tools | N (unix), T |
| `forge` | 835 | agents she writes, run only in Limbo guests | cli, limbo, llm, tools | F, T |
| `helpers` | 254 | the Python ML/voice helper (JSON lines) | cli | P |
| `vault`, `daily`, `insight`, `route` | 3,541 | linked Markdown notes, the day's note, what she learns about me, sorting a spoken question | cli, embed, guard, llm, sysinfo, testguard, tools, vecindex | F, N (embed), M |
| `sysinfo` | 1,252 | `system_status`: fixed read-only probes | cli, embed, heimdall, llm, route, skills, tools | P, N |
| `doctor` | 894 | read-only check-up of the whole setup | cli, config, heimdall, limbo, llm, mcp, policy, session, skills, tiers, tools, trust | F, N, P |
| `desktop` | 1,386 | application-menu categorisation | analysiscache, cli, helpers | F, P |
| `cryptotools`, `stego` | 5,137 | crypto and hidden-data checks in code (opt-in) | cli, llm, skills, tools | F, P |
| `quantum`, `trachtenberg` | 845 | exact circuits, Trachtenberg arithmetic (opt-in) | cli, llm, tools | |
| `chymaera`, `chymaera/fleet` | 1,572 | the chymaera-* and fleet-* commands | cli, helpers, the three above | F, P, N |
| `cmd/sarina`, `cmd/sarina-speak`, `cmd/sarina-tone` | 208 | entry points (the `sarina-service`/`sarina-gui` names, Heimdall's containment lock first) | everything | |
| `helpers/fakehelper`, `internal/fakeclaude` | 129 | test stand-ins (not ported: the Rust tests get their own) | | |

### Dependency levels (leaves first)

```
0  version shellparse flagx testguard pyfmt trust vecindex heimdall embed voice
1  config(heimdall) guard(heimdall) tone(testguard) chymaera/{analysis,console,firmware}(pyfmt)
2  llm(config) policy(config) agents(guard)
3  session(config,llm) tools(config,llm,shellparse)
4  analysiscache sessionsearch skills mcp reverse tiers
5  memory
6  agent
7  runkit
8  cli
9  service council limbo vault helpers cryptotools stego quantum trachtenberg chymaera/fleet
10 gui doctor forge desktop route chymaera
11 sysinfo
12 daily insight
13 cmd/sarina
```

### Third-party code

Go: one module, `github.com/yalue/onnxruntime_go` (MIT), for `voice` only. Everything else is Go's standard library, so the
Rust side needs crates where Rust's std has nothing. Exact versions, one lock file, cargo-audit in CI, the same crates the
siblings already carry where possible:

| Need (Go std) | Crate | Licence | Where |
| --- | --- | --- | --- |
| `regexp` (RE2) | `regex` with Go's ASCII `\b \w \d \s` written out (Heimdall's `rules.rs` method) | MIT/Apache-2.0 | guard, tools, skills, vault, many |
| `encoding/json` | none: our own `gojson` (Heimdall/Limbo), Go's errors, escaping and field order; `serde_json` in tests only | | everywhere |
| `crypto/sha256`, ed25519, `crypto/rand` | `sha2`; `ring`; getrandom through `rustix`/`libc` | MIT/Apache; ISC-style | trust, session ids, caches |
| `net/http` client and server, TLS | our own HTTP/1.1 (Limbo's `http.rs`, Heimdall's API); `rustls` (ring, TLS 1.3/1.2) with the system's roots for the online tiers | Apache/MIT/ISC | llm, tiers, council, service, gui |
| `os/exec`, `os/signal` | std + Limbo's `goexec` (Go's error texts), signalfd via `libc` | | tools, mcp, helpers, forge |
| `compress/zlib`, `archive/tar` | `flate2` (rust backend); a small own tar writer | MIT/Apache | stego, forge |
| `image/png|jpeg|gif` | `png`, `jpeg-decoder` (or `zune-jpeg`), `gif` | MIT/Apache | stego (opt-in) |
| `math/big`, `math/cmplx` | own (only add and multiply are used), own complex type | | trachtenberg, quantum, cryptotools |
| `math/rand` (seeded) | none: Go's generator reproduced exactly (the 607-value table from a fixture) | | **vecindex** (rotation from the saved seed), quantum shots, a cracker |
| hashes and certificates in cryptotools (md5, sha1, sha3, hmac, rsa, ecdsa, x509, pem) | RustCrypto (`md-5`, `sha1`, `sha3`, `hmac`, `rsa`, `p256`/`p384`, `x509-parser`) or stay Go | MIT/Apache | cryptotools only (opt-in): decide when it comes up |
| onnxruntime | `ort` is heavy; a dlopen of `libonnxruntime.so` with the few C calls used | | voice (last) |

## Port order

Leaves first, and within a level what is pure before what touches the outside, so every step can be proved by fixtures
before anything with side effects is attempted:

1. **Pure leaves** (step 1): `internal/version`, `tools/shellparse`, the pure checks in `tools` (`CheckDestructive`,
   `CheckPrivileged`, `ValidateArgs`), `pyfmt`, `flagx`, `testguard`. The bash guards are the security-critical part of
   the tool sandbox, so they go first and get the heaviest proof.
2. **Formats** (step 2): llm message types, `config` (its tolerant loaders read saved sessions), `session` (the file Heimdall
   reads), `session/redact`, `vecindex` (with Go's `math/rand`), `trust`, `policy`, `analysiscache`, `guard`'s detectors,
   `agents` and `skills` file formats, `sessionsearch`, `llm`'s pure parts (`repair.go`, `normalize.go`).
3. **Clients** (step 3): `heimdall`, `embed`, `llm` (streaming), `limbo`, `mcp`, `helpers`.
4. **The core** (step 4): `tools` (registry, file tools, exec), `memory`, `tiers`, `agent`, `runkit`, `service`, `cli`,
   `gui`. `service` is the always-on part (`sarina-service.service`), so it is the first binary-level switch.
5. **Optional packages** (step 5), each behind its own switch already: `cryptotools`, `stego`, `quantum`, `trachtenberg`,
   `vault`/`daily`/`insight`/`route`, `sysinfo`, `doctor`, `desktop`, `forge`, `reverse`, `chymaera`, `council`,
   `voice` last.

## The risky parts

- **The agent loop** (`agent`, 4,868 lines): budgets, compaction, plan mode, the "carry on" nudge, voice rules, tool
  dispatch and resume interact. It changes often (it is being edited the night this was written), so it is ported last of
  the core and proved by **differential runs against a scripted fake model** (the `integration-sarina.sh` idea, without
  Limbo): the same scripted model answers, the same tool results, both binaries; compared are every request body sent to
  the model, the session file after each turn and the output. Never against the real model.
- **Tool sandboxing**: `CheckDestructive`/`CheckPrivileged` decide what the bash tool refuses at every tier;
  `ResolveInRoot`, `secretGuard`, `privateGuard`, `IsSecretPath` decide what the file tools may touch. A difference here is
  a hole, not a cosmetic bug: they get fixtures on every Go test input plus generated commands, a fuzz target each, and the
  property that the Rust check never allows what Go refuses.
- **The permission tiers / access ladder**: `SARINA_ACCESS_TIER` (capped by Heimdall's root-only `grants.json`),
  `--allow-write`/`--allow-shell`, `AllowPrivileged` (never set), `RuntimeOperatorConfirm` for anything leaving the
  machine. The Rust side must reach the same `Permissions` from the same env, files and flags: one fixture of every
  combination (tier 0-4, the cap missing, damaged, lower, higher; the flags), and a test that no flag or env raises past
  the cap.
- **Session file compatibility**: `/var/lib/sarina/sessions/*.json` is read by Heimdall (its detectors) and resumed by
  `sarina resume`. The Rust writer must write what Go writes byte for byte (field order, `OrderedMap`, Go's escaping,
  `null` against `[]`, the redactor, migrations of retired tools), and read every file Go reads (the tolerant loaders).
  Proof: Go fixtures of made-up sessions, then a read-only run over a **copy** of real sessions (never committed: they
  are private) where both binaries load and re-marshal each file and the bytes are compared.
- **Go's `math/rand`** for `vecindex`: the rotation of a saved index comes from its seed; a different generator would make
  every saved index return nonsense without an error.
- **Text rules** (`guard`, the redactor, the voice rules): Go's regexp is ASCII for `\b \w \d \s`; Heimdall's regex
  decision applies (keep Go's meaning, differential corpus).
- **Containment**: `cmd/sarina` checks Heimdall's lock before anything else; `sarina-rs` must do the same check before
  it runs or hands over any command.

## The switch

Limbo's way: one Rust binary, `sarina-rs`, installed as `/usr/bin/sarina` (and its `sarina-service`, `sarina-gui` names);
the commands it has ported it runs itself, **every other command is handed unchanged to the Go build** at
`/usr/lib/sarina/sarina` (or `$SARINA_GO_BINARY`), with the containment check first in both. A command line that is
not UTF-8 goes to Go. Session files, the vault and every state file are shared, in the same formats, so going back is
reinstalling the previous package. `sarina-service.service` is switched by the package (as Limbo's), once its
differential run shows no difference. Commands move from Go to Rust one at a time; the Go build is dropped when nothing
reaches it any more (dead code is a risk).

**Since 2026-11-18 nothing reaches it** (the plan below is kept as it was carried out). The last command line handed over,
a command with an argument that is not UTF-8, is now refused by sarina-rs (decided by the owner's session on 2026-11-18):
one line on standard error, `sarina: COMMAND: argument N isn't valid UTF-8: "QUOTED". Nothing was run.` (N counts from the
first argument after the command; the argument quoted as Go's `%q` quotes, the usage's way of quoting a name: bytes
that are not UTF-8 as `\xHH`), exit status 2, nothing run (no request, no file, no environment decision). Heimdall's
lock still comes first, and no command, `help` and an unknown command keep Go's answers (a `help` or an unknown name
with such bytes after it too). The hand-over code is gone with it (`hand_over`, `SARINA_GO_BINARY`, `SARINA_RS_NO_GO`,
the SIGPIPE record kept for the `execve`): sarina-rs no longer knows where a Go build is. sarina-rs needs no Go build at
run time; the recipes (packaging/arch/PKGBUILD, Labyrinth's two sarina-git copies) installed the Go build at
`/usr/lib/sarina/sarina` for one more week, which nothing ran, and stopped on 2026-11-26 when the Go code was
deleted ("The Go side"). Their check() still runs `tests/sarina_rs.rs`.

### The plan for `sarina-rs` (written 2026-11-12; the binary is built once the agent loop is equal)

1. **Start, in Go's order** (`cmd/sarina/main.go`): the name it was started as picks the command (`sarina-service` is
   `service`, `sarina-gui` is `gui`: the lower-cased base name, `.exe` cut); then **Heimdall's containment lock**
   (`trust::contained`, already ported): while it is set, everything but `version`, `help` and `--help` prints Go's
   message and exits 3, before any command runs or is handed over, so a contained Sarina starts neither build. (Since
   2026-12-09 the variable that names another lock, `SARINA_CONTAINED_PATH`, exists only in a build with the `testhook`
   feature: "Differences from Go".)
2. **Dispatch**: an argument that is not UTF-8, or a command not in the Rust table, is handed over; no command, `help`,
   `-h` and `--help` are handed over too until the whole table is Rust (the usage lists every command, and only the Go
   build knows them all). **Since 2026-11-18** the whole table is Rust: no command, help and an unknown command (a name
   that is not UTF-8 too) are answered by sarina-rs, and only a command with an argument that is not UTF-8 is handed over. Go's `SARINA_CRYPTO=auto` and math switches are decided from the words given, as in `cli.Main`,
   before a ported command runs.
3. **The hand-over is an `execve`, not a child**: the Go build replaces the process, so its exit status, signals, stdio,
   working folder and environment are exactly the caller's, and nothing of the Rust process stays around. `argv[0]` is
   passed as it came (Go's alias rule then sees `sarina-service` itself) and the arguments unchanged. The program is
   `$SARINA_GO_BINARY` when set to an absolute path, else `/usr/lib/sarina/sarina`; it is never searched for on PATH.
   The file is called `sarina`, not `sarina-go` (changed 2026-11-12 before anything was installed): after the `execve`
   the process's name (`/proc/PID/comm`) and executable are the Go build's, and Heimdall recognises Sarina's processes by
   the name `sarina`: the grant gate refuses a decision with a `sarina`/`sarina-service` ancestor (exe base name, else
   argv[0]), the network source treats commands below a `sarina` process (comm) as the agent's, containment finds
   `sarina`/`sarina-*` processes. With `sarina-go` the first two would no longer see a Go-run Sarina (the GUI started as
   `sarina-gui`, for one, would pass the grant gate's check).
   A missing Go build is exit 127 with "sarina: <command> is not in the Rust build yet, and the Go build (<path>) is
   missing" (since 2026-11-18 "sarina: <command> with an argument that is not UTF-8 is not in the Rust build yet, ...").
4. **The order commands move in**: first those without a model, each already proved (memory-status,
   memory-show, session-search, memory-review-list/-approve/-reject; limbo-profiles and limbo-validate; session-migrate;
   tiers status: **moved 2026-11-12**, `cli::ported` is the table; `version` stayed in Go, whose answer is its own build's
   VCS stamp, until sarina-rs had a stamp of its own: moved 2026-11-18), then `chat` and `resume` once the agent loop is equal against the scripted model, then `service` (the
   always-on unit) after a differential run of both binaries' services on the same requests, then `gui`, then the
   optional packages (step 5). `doctor` moves last of the core: it checks everything.
5. **Proof before a command moves**: its fixture, then a differential run of both binaries on the same arguments,
   environment and files (`rust/parity/cli-differential.py`, as Limbo's: stdout, stderr, exit status and every file
   written compared byte for byte; time and random ids normalised; never the real model, the real vault or real
   sessions). sarina-rs ran there with `SARINA_RS_NO_GO=1`: a command it had not ported failed ("sarina-rs: X is not
   ported", exit 2) instead of being handed to Go, so a case could never pass by running Go twice. Since 2026-11-18
   sarina-rs hands nothing over, so the variable is gone and the Go build is only ever the reference.
6. **Packaging** (`packaging/arch/PKGBUILD`, and Labyrinth's `sarina-git`; CONTRACT: cargo is already a makedepend for
   the voice programs; done 2026-11-12: Sarina's PKGBUILD on main, Labyrinth's recipes on the branch `sarina-rs-switch`,
   because Labyrinth's publish builds main and merging is the switch): both builds; `/usr/bin/sarina` is sarina-rs, `sarina-gui` and `sarina-service` are links to it,
   the Go build is `/usr/lib/sarina/sarina`. `sarina-service.service` stays `ExecStart=/usr/bin/sarina-service`: until
   `service` is ported that is one extra exec at start (about a millisecond). Going back is the previous package.

## The proof plan

1. **Go fixtures**: each ported package gets a `parity_test.go` (new test files only; the Go code is not changed) that
   records what Go answers on the Go tests' own inputs plus generated ones into `testdata/parity/<name>.json`
   (`go/internal/parity`). `SARINA_PARITY_UPDATE=1 go test ./... -run Parity` writes them; without it the Go test fails
   when a fixture is out of date, so they cannot drift from the Go code. The Rust tests (`rust/sarina/tests/parity_*.rs`)
   run the same files and compare byte for byte (texts that are not UTF-8 travel as hex).
2. **Properties and fuzzing**: every parser of outside input (shell commands, tool arguments, session files, MCP and model
   answers, vecindex files) gets a cargo-fuzz target (`rust/fuzz`, nightly) whose body also runs on stable in
   `tests/properties.rs`, plus proptest properties (no panic, the guards never weaker than their parts).
3. **Differential runs** of whole binaries: the CLI commands on the same arguments, env and files; the service with a
   scripted fake model on the same requests; `sarina resume` and the session writer on copies of sessions.
4. **Switch** only when equal; the differences kept on purpose are listed below as they come.

## Ported

| Rust (`rust/sarina/src`) | Go | Fixture | Cases |
| --- | --- | --- | ---: |
| `shellparse.rs` | `tools/shellparse` | `shellparse.json` | 7,475 |
| `tools/destructive.rs`, `gopath.rs` | `tools/destructive.go`, `realRoot` and `within` (`fsutil.go`), `filepath.Rel` | `destructive.json` | 10,154 (about 46,000 verdicts) |
| `tools/schema.rs`, `goany.rs`, `gotext/parsefloat.rs` | `tools/schema.go` (`ValidateArgs`), `strconv.ParseFloat` | `schema.json` | 2,073 |
| `tools/secret.rs`, `tools/exfil.rs`, `tools/private.rs`, `goregexp.rs` | `secret.go` (`secretName`, `IsSecretPath`, `secretGuard` with hard links), `exfil.go` (`ExfilRisk`, `PrivateReference`), `private.go` (`IsPrivate`, `privateGuard`, the credential stores with their globs), on a made-up home folder | `secrets.json` | 1,621 |
| `tools/fsutil.rs`, `goerr.rs` | `fsutil.go` (`ResolveInRoot`, `ResolveForWrite`, `relPath`, `expandHome`, `TruncateOutput`, `preview`), with Go's error texts (`lstat ...: not a directory`; errno table from Heimdall's generator), on a made-up tree for six workspace roots | `fsutil.json` | 139 (1,404 answers) |
| `testguard.rs`, `gopath.rs` | `testguard`, `filepath.EvalSymlinks`, `Abs`, `Clean`, `Join`, `Dir`, `Base` (on a made-up folder tree) | `testguard.json` | 405 |
| `pyfmt.rs` | `chymaera/internal/pyfmt` | `pyfmt.json` | 681 |
| `flagx.rs`, `goflag.rs` | `flagx` and Go's `flag` package (syntax, values, error texts, the usage on an error) | `flagx.json` | 1,513 |
| `version.rs`, `build.rs`, `cli/version.rs` | `internal/version` (VERSION read at build time; a test checks the Go constant); `cli/version.go` (2026-11-18: the build's stamp made by build.rs as Go's toolchain makes it, rustc in Go's place: "Differences") | | CLI differential `usage_cases` |
| `gojson.rs` | Go 1.27's `encoding/json` (the v1 API on the v2 engine): Unmarshal and Decoder into `any` with Go's error texts, Marshal, an Encoder without HTML escaping, MarshalIndent's layout, float64 and string writing; iterative (10,000 levels on a 256 KiB stack) | `gojson.json` | 1,689 |
| `session/`, `config.rs`, `llm/types.rs` | `session` (Parse, Marshal byte for byte, MessageFromMap, the retired-tool migration, plan state, RepairPairing, NotRunMessage, ToolResultBody, Mutate, Redact, FileMode), `config` (ModelFromMap, RuntimeFromMap, ModelFromEnv, ContextConfig.Settings, AsInt/AsFloat with amd64's float to int), `llm/types.go` (Usage both ways, UsageFromProvider, wire messages, replayed arguments, ToolSpec) | `session.json`, `config.json`, `llmtypes.json` | 3,505 + 135 + 338 |
| `tools/registry.rs` | `permission.go`, `registry.go`, `ForMode` (the gate, needsApproval, deny, hidden tools, Filter, the Builder's order, Execute's order) | `registry.json` | 3,716 |
| `tools/defs.rs`, `tools/defs.json` | the 35 tool definitions the model sees (written from the Go tools by go/cmd/sarina's parity test) | `tooldefs.json` | 61 definitions |
| `vecindex.rs`, `gorand.rs`, `gomath.rs` | `vecindex` (rotation, levels, Add, Remove, Search with container/heap's tie order, the SVEC1 file), `math/rand` with a seeded source (table generated from the Go source), amd64 `math.Exp` on both its paths | `vecindex.json` | 95 (1,031 comparisons) |
| `trust.rs`, `gostruct.rs` | `trust` (Go's base64, `ed25519.Verify` through `ring` with small-order and non-canonical keys and S+L, the signed list read once, `Refuse` on a made-up tree, `Contained`), Go 1.27's `json.Unmarshal` into a struct (case-insensitive keys with Go's two special folds, merging duplicates, null, the first type error) | `trust.json` | 134 (47 trust folders x 21 paths) |
| `heimdall.rs`, `gotime.rs`, `config.rs` | `heimdall/grants.go` (`LoadGrants`: link, owner, others' write, the folder, unreadable, a folder, a path under a file; `TierCap`, `EscalationAllowed`), `config.AccessTierFromEnv` (19 values of SARINA_ACCESS_TIER against 66 grants states), Go's `time.Parse(time.RFC3339)` as JSON reads a time, with its error texts | `accesstier.json` | 131 (1,584 answers) |
| `policy.rs` | `policy` (`Load`: operator files, SARINA_POLICY_FILE's list with duplicates, missing files, folders, unreadable and oversized files, the tighten-only workspace file, the trust check; `Denied`, `DenyRules`, `ApplyBudget` on three starting budgets); each case run 60 times in Go, every distinct answer kept (map order) | `policy.json` | 93 (25 tools, 3 budgets each) |
| `guard.rs`, `gotext/cf.rs` | `guard`'s local checks (`Gate.Scan` before the Heimdall call): invisible and format characters (Go's `unicode.Cf` table, written by the Go test), the leading BOM, the 15 instruction patterns with the match quoted, the 12 credential shapes; on the Go tests' inputs of guard, memory, skills and the vault, seeds changed in case, spacing and length, every gap at its limit, bytes that are not UTF-8 | `guard.json` | 3,347 (two gates each) |
| `analysiscache.rs`, `goos.rs` | `analysiscache` (`New` over files of every shape, `Get`, `Set`'s file byte for byte, its mode, its errors: `MkdirAll`, `CreateTemp`) | `analysiscache.json` | 39 |
| `llm/repair.rs`, `llm/normalize.rs` | `llm/repair.go` (`RepairJSON`: fences, trailing commas, single quotes, raw control characters, closing what was cut off; `ParseArguments`) and `normalize.go` (`<think>` split, `<tool_call>` blocks, the python tag, bare JSON calls, cut-off arguments on a length stop, unique ids), on the Go tests' inputs, tool calls in every shape, every cut of each, generated damage | `repair.json` | 4,021 |
| `session/save.rs`, `goos.rs` | `session.Save` and `writeAtomic` (the id check, the folder made, the temporary file, the mode from SARINA_SESSION_FILE_MODE, the rename; 14 sessions with odd ids x 6 modes x 4 folders) and `MigrateDir` (dry and real runs twice, backups, skipped and failed files, a link, a `.bak` folder, an id with a slash, a folder it cannot write), compared as whole folder listings | `save.json` | 351 |
| `sessionsearch.rs`, `gomath.rs` (`log`), `gotext/letters.rs` | `sessionsearch` (`Search`: files newest first, the lenient reading of messages, the phrase BM25 and the word count, snippets), Go's amd64 `math.Log` (math/log_amd64.s, 1,700 values), Go's letter and digit tables (written by the Go test) | `sessionsearch.json` | 174 |
| `agents.rs` | `agents` (`Parse`: the front matter, its keys, quotes, lists, switches and limits, each document 30 times for Go's map order; `Load`: operator folders, SARINA_AGENTS_DIR, overrides of the built-ins, duplicates, links, folders, oversized and unreadable files, the trust check, the text gate; `Get` with Go's case folding) | `agents.json` | 162 |
| `skills/parse.rs` | `skills/parse.go` (`Parse`: the front matter with scalars, quotes as `strconv.Unquote` reads them, inline, block and comma lists, the switches, the name rule; `ValidName`, `Expand`) | `skillparse.json` | 215 |
| `gohttp.rs`, `heimdall.rs` (`consult`, `url`) | `heimdall/heimdall.go` (`Consult`, `URL`): the request byte for byte (method, URI with query, Content-Type, body) and the verdict made of 43 scripted raw answers from a loopback server (deny, allow, odd reasons, statuses, redirects, chunked with extensions and trailers, cut short, too big, not HTTP, odd status lines and versions, bare `\n` lines, duplicate and bad lengths, unsupported encodings, silent past the 2 s deadline), and the settings | `consult.json` | 52 |
| `embed.rs`, `gostruct.rs` (float32) | `embed` (`Default`'s settings; `Embed`: the request, vectors as float32 bits, Ollama's errors, counts that differ, type errors, the first value of a longer body, a body cut short after a whole value, chunk errors, a refused connection with Go's text; the answer limit just under, at and over it) | `embed.json` | 59 |
| `guard.rs` (`scan`) | `guard`'s full `Gate.Scan`: the local checks first (no request then), Heimdall's verdict for a gate with a kind (memory, a session id), "Heimdall flagged this independently: ..." with the reasons, failing open on an absent or broken Heimdall; the default gate never asks | `guardconsult.json` | 145 |
| `helpers.rs` | `helpers` (`Python`, `Command`, `Available`, `Passthrough`, the `serve` client: ping and protocol, classify, group, the helper's errors, damaged, exact and over-long answer lines, a helper that dies or speaks last after closing its output, Close's exit status, the requests byte for byte), against one shell stand-in for the interpreter that both tests run | `helpers.json` | 18 |
| `limbo.rs`, `gohttp.rs` (unix sockets, any method) | `limbo/limbo.go` (the agent-socket client: `ListProfiles`, `DescribeProfilesAndSkipped` with the capped skipped list, `Validate` and `ValidateBundle` with polling, `RunResult` and its text for the model, the cleaning of guest output, the socket-name rule, Limbo's errors, damaged and over-long answers), against a scripted unix socket (`RawUnixServer`) | `limbo.json` | 32 |
| `llm/openai.rs` | `llm/client.go`'s wire format: `BuildBody` (every request shape, the encoder keeping a tool's own HTML-escaped JSON, `/no_think`), `parseResponse` (content parts, reasoning, finish reasons of any kind, usage, tool calls and the old function_call, the server's errors), `readStream` (server-sent events: data lines, comments, `[DONE]`, tool-call fragments merged by index and id, cumulative usage, every event handed on) and its bounds at, under and over | `openai.json` | 74 |
| `llm/client.rs`, `gohttp.rs` (TLS, bodies as they come), `goctx.rs` | `llm/client.go`'s `Complete`: the one retry (connections, 429, 5xx), the fallback models (after those, a 404 or a timeout; the turn names the model that answered), the timer (the whole call, a second more per 40 tokens allowed when not streamed; reset by every streamed line), cancellation (also during the retry's wait) and a context deadline, the error texts (`cannot reach backend at`, `timed out after`), the answer's bounds, a header value with control characters refused before sending; 45 scripted servers (the same answers and pauses in both tests), TLS against an authority each test makes (trusted, another authority, a wrong address, names only) | `transport.json` | 45 |
| `llm/anthropic.rs` | `llm/anthropic.go`: `BuildBody` (system texts joined, roles merged, a user turn first, tool calls with their arguments read as Go reads them into a map, tool ids in the API's characters, the schema in the system text, tools and tool_choice, the default max_tokens, temperature only above 0), `parseAnthropic` (blocks, thinking, tool use, stop reasons, usage, errors), the endpoints, and `Complete` on 22 scripted servers (the retry, the key scrubbed from every error, the timer not extended by max_tokens, cancellation, the replay as events, TLS) | `anthropic.json` | 80 |
| `llm/discover.rs`, `gourl.rs` | `llm/discover.go`: `serverRoot` (Go 1.27's `url.Parse` and `String` as far as it uses them: schemes, user information, IPv6 hosts, ports and the strict colons, escapes kept or rewritten), `sameModel`, `ContextWindow` on 35 scripted servers (the four probes in order, Go's struct reading of each answer, the num_ctx line, the 4 MiB bound just past, at and with junk, a transport failure ending the round, the cache and its TTL, a cancelled caller not cached) | `discover.json` | 76 |
| `mcp/client.rs` | `mcp/client.go`: `Spawn` (Go's LookPath on the parent's PATH, the overlay environment, the folder, its own process group, Go's start errors), the handshake, `ListTools` and `ListResources` with pages, `CallTool` and `ReadResource` rendered as text (binary named, not inlined; structured content indented), raw calls (the result as the server wrote it), JSON-RPC errors, the server's own requests answered (ping) or refused, noise and odd ids, timeouts and cancels with notifications/cancelled, a dying server's last stderr lines, the 8 MiB line bound at, under and over, a flood of requests, `Close` (a stubborn server's group killed after a second); against one shell stand-in server both tests run (10 scenarios, 44 calls) | `mcp.json` | 19 |
| `tools/files.rs`, `tools/search.rs`, `gopath.rs` (`read_dir`, `walk_dir`, `path_match`) | `readfile.go`, `writefile.go`, `search.go`: `read_file` (whole, line ranges, the same-name hint, the cut with the outline of what was left out), `list_dir`, `write_file` and `edit_file` with every refusal (secret and private paths, the edit loop, summary churn, unread content, the same step, tool-output markers, exfiltration, binary files, erasing, repeated changes, the nearest lines), `glob_search` (Go's `path.Match` per segment) and `grep_search` (bufio.Scanner's 1 MiB lines), the file state; Go's `filepath.WalkDir` and `os.ReadDir`; through the registry on a made-up tree with links, a hard link to `.env`, a private folder and a named pipe, the workspace compared after each scenario | `files.json` | 178 calls in 6 scenarios, 35 patterns x 22 names |
| `tools/exec.rs` | `bash.go`, `exec.go`, `procs.go`, `proc_unix.go`: the bash tool (the exfiltration, privileged and destructive guards before anything runs, the child's environment without secret-looking names in its three layers, its own process group killed on the timeout or a cancel, the output kept to its last 2 MiB, streaming line by line, the files she wrote named), background processes (one pipe for both streams, as Go does when both writers are one) and TaskOutput and TaskStop; Go's `Duration.String`. The fixture runs bash's builtins only, with nothing but bash on PATH and a temporary workspace, so a refused command (always an external program) could find nothing to run | `bash.json` | 46 calls in 2 scenarios, 3 environments |
| `tools/git.rs`, `tools/exec.rs` (`run_program`) | `git.go`: `git_read` (the ref and path checks, the settings that keep a repository's config from running programs, the arguments for each command, the variables, git's failures and empty answers, the bounds) and `GitConfigRisk`; against a stand-in git (bash's builtins only, written from the fixture) that prints what it was given and leaves a mark when rev-parse runs | `git.json` | 40 calls in 11 workspaces |
| `tools/plan.rs` | `plan.go`'s tools: `enter_plan_mode` and `exit_plan_mode` (plan mode unknown, on and off; plans at, under and over 20,000 characters) | `plantools.json` | 3 modes x 7 calls |
| `tools/todo.rs` | `todo.go`: `task_list`, `task_create`, `task_update`, `todo_write`, `plan_get`, `update_plan`; the store under `.port_sessions/` (read as Go 1.27 reads it into the struct: keys in any case, a damaged file as empty; written as MarshalIndent writes it, through a temporary file), the dependency rules, cycles (walked with a loop, so a planted chain cannot exhaust the stack), the plan merged by id, pruning, Go's `%v` of metadata; time, content hashes and random ids written as placeholders | `todo.json` | 77 calls in 16 scenarios |
| `tools/verify.rs`, `tools/exec.rs` (`run_program`, `HeadTail`) | `verify.go`, `localise.go`, `checkcode.go`: the check after a code change (go vet / go test with the failed test first, gofmt without a module, py_compile and unittest, bash -n and shellcheck, node --check, cargo check and test; the shell lint; "not installed"; cargo refused without trust or sandbox; the sandbox copy and its failure, vetOnly), `verifyMode`, the bubblewrap command line (`sandboxArgs`, recorded as data), the localiser (Go failures, panics, Python tracebacks, the function under test), `around`, `check_code`; against one stand-in (bash builtins) for go, gofmt, python3, bash, cargo, shellcheck, cp and bwrap that prints its arguments, folder and variables | `checks.json` | 64 verifyMode, 3 sandboxArgs (the port's own since 2026-12-09), 57 runs and calls |
| `skills/discover.rs`, `library.rs`, `recall.rs`, `tool.rs` | `skills`: `Roots` (operator folders, SARINA_SKILLS_DIR, skills.json read as Go 1.27 reads it, the system folder, the workspace's only with the opt-in), `Discover` (name.md and name/SKILL.md, links refused, the scan gate and the owner's signed list first, files over 4 MiB, a SKILL.md without front matter, collisions, notices), long skills (sections from headings or `sections/*.md`, parts, the table of contents and its cut), the `skill` tool, `skill_section`, `skill_search` by words (Go's amd64 `math.Log`) and by meaning (an index per skill, saved and loaded: the folder name, `meta.json` and `passages.vec` byte for byte the same as Go's), `ExpandWith` with prefetched context; with a made-up embedder and trust list in both tests | `skills.json` | 122 comparisons |
| `mcp/config.rs`, `mcp/manager.rs` | `mcp/config.go` (`Load`: ~/.sarina/mcp.json and SARINA_MCP_FILE's files, the workspace's only with the opt-in, the owner's signed list, the 256 KiB bound, `mcpServers` and `servers`, every problem) and `manager.go` (`Connect`, the tools offered as `mcp__<server>__<tool>` with their cleaned and scanned descriptions and classes, `Status`, calls, the result bound, a server restarted after it exits, a listing that fails on a later page, the resource tools), against the client fixture's shell stand-in server | `mcpmanager.json` | 53 comparisons |
| `limbo.rs` (`tools`) | `limbo/integration.go`'s tools: `limbo_profiles` (the listing, its empty forms with and without skipped files) and `limbo_validate` (blank arguments, the timeout read leniently and clamped to 10..900, an infrastructure failure as an error with its metadata, Limbo's errors, the shell gate, a missing socket), against the scripted agent socket; the `limbo-*` commands come with the CLI | `limbotools.json` | 20 calls and the definitions |
| `memory.rs` | `memory/runtime.go` and `tools.go`: the two scopes, `Add`/`Replace`/`Remove` with the gate, the limits, duplicates, the files written, the prompt blocks (whole and the most relevant entries for a task), the summary, `memory_add`/`memory_replace`/`memory_remove`/`session_search`, and the files that may not be used (a link out of the workspace, a linked folder, a link to a secret file, a named pipe, one too large, a folder); the review queue (`review.go`) comes with the CLI | `memory.json` | 24 calls, 7 file cases |
| `tiers/` (config, guard, resource, cli, wake, router), `heimdall.rs` (`request_grant`), `gotime.rs` (formatting) | `tiers`: `Parse` (Go 1.27's struct reading: the type errors, keys in any case, duplicates), `Load`, `FromEscalation`, `RedactSecrets`, `LooksLikeCapture`, `Sanitize`, `Pressure`, the meminfo and nvidia-smi parsers, `BuildPrompt`, `Command`, the claude CLI's and the wake command's environments, `offMachine`, `estimateTokens`; the claude CLI client (its own process group, the timeout and a cancel, every kind of answer, the output bounds) against a stand-in in bash's builtins; the wake runner (URLs, the shell command under the permission model); the `Router` in 37 scenarios against scripted model servers and a scripted Heimdall (health probes and their cache, escalations, refusals, redactions, confirmation, /tier up and down, wake, the grant gate with requests filed, the CLI tier and its cap, status, the session record merged across turns); `heimdall.RequestGrant` | `tiers.json`, `tiersrun.json` | 548 + 328 |
| `tools/fsutil.rs` (`state_dir`), `memory/mod.rs` (`session_dir`) | `tools.StateDir` on a made-up tree (links out, in, dangling, at each level) | `statedir.json` | 216 |
| `memory/review.rs`, `cli/memorycmd.rs` | `memory/review.go` (the transcript, the array in a model's answer, proposals with the gate, `Propose` against a scripted model, the queue file through Load, Add, Pending, Get, Approve, Reject and the summary) and `cli/memorycmd.go`'s commands that need no model (memory-status, memory-show, session-search, memory-review-list, -approve, -reject, with their flags, usage errors and help) | `review.json`, `memorycmd.json` | 236 + 31 |
| `agent/claims.rs`, `agent/secrets.rs`, `goregexp.rs` (`\p{L}`, `\p{N}`) | `agent/claims.go` (every answer check and carry-on nudge, the texts sent back word for word; `isCommand` on a made-up PATH, `deniedReadable` and `taskInsteadOfFile` on a made-up workspace) and `secrets.go` (`toolTexts`, `secretValues`, `hideSecretsRead`, the stream redactor): on every string literal of `claims_test.go`, `secrets_test.go` and `acceptance_test.go` (and the same with Unicode spacing, in capitals, broken at full stops, cut in half, and answers at each check's limits) in 52 tasks from those tests; a task whose tool output is a JSON object run four times in Go (map order), every distinct answer kept | `claims.json` | 1.9 million answers checked |
| `agent/limits.rs`, `agent/prompt.rs`, `agent/compact.rs` | `limits.go` (tokens, the window from a model's name, `TakeSnapshot`, `Cost`, `checkBudget`), `prompt.go` and `lessons.go` (the system prompt's parts, the lessons file's rules, the guidance files on a made-up tree, the git snapshot against a stand-in git in bash, the curated-memory block), `clear.go`, `compact.go` (`reduce`: snip, fold, reactive), the pure parts of `notes.go` and `summarize.go` (coverage, `normaliseNotes`, the transcript, `tailWithin`, `cleanSummary`); session files compared by sha256 | `agentpure.json` | 368 |
| `agent/run.rs` | `agent.go` with the agent's parts of `plan.go`, `notes.go`, `summarize.go`, `window.go`, `tiers.go` and `subagent.go`: the drive loop against a scripted model from a loopback server, the Go agent and the port given the same answers (go/agent/run_parity_test.go): plain answers, tools, writes, the claim check, empty and thinking-only replies, continuations, every nudge kind the corpus reaches, the no-think rule, budgets, the turn limit, duplicate and broken calls, missing usage, streaming with a secret, backend errors, the repeat-limit retry, the reactive retry, plan mode with each decision, resume, notes by cadence and by window, notes the scan blocks, summaries and a failed one, snipping and compaction thresholds, the hard limit, cancellation, schema and reasoning, sub-agents and refused ones | `agentrun.json` | 41 tasks, 794 comparisons (every request body, the events, results, session files, notes, child sessions, the workspace) |
| `bin/sarina-rs.rs`, `cli/mod.rs` (`ported`), `cli/sessionmigrate.rs`, `cli/limbocmd.rs`, `cli/tiercmd.rs`, `goflag.rs` (repeatable flags, a usage line of the command's own, back-quoted names) | the commands sarina-rs runs itself: the memory commands above, `cli/sessionmigrate.go`, `limbo/integration.go`'s limbo-profiles and limbo-validate, `cli/tiercmd.go`'s tiers status with `runkit.EscalationFlags`; whole binaries side by side ("The CLI differential") | `rust/parity/cli-differential.py` | 195 cases, 975 comparisons (of the 289 the differential now has) |
| `cli/chatopts.rs`, `goflag.rs` (float flags with Go's `%v` and range rules, the flags given) | `cli/chat.go`'s `newOpts` (every flag, its order and usage) and `opts.build`: a fresh run, the access tier, budgets, the context switches, the schema file, the allowlist; for a stored session `build` answers what a new chat gets and takes only preferences from the file (not Go's: "Differences"; the ten stored cases changed by hand) | `chatopts.json` | 37 |
| `cli/chat.rs` | `cli/chat.go` (`opts.agent`, `conversation`, `report`, the event printing, `runTurn` with Ctrl-C), `slash.go` (/help), `plancmd.go` (/plan, `askPlanDecision`), `skillcmd.go` (skill list, skill run, /skill), `tiercmd.go` (`tierRouter`, `stdinConfirm`, `linesConfirm`, /tier), `memorycmd.go` (memory-review, the review when a conversation ends), `owner_unix.go`; the default tools in the Go build's order (`sarina_doctor` in-process since doctor was ported) | the CLI differential's chat cases (scripted model) | 94 cases |
| `session/readfile.rs` | `session/readfile.go` (new 2026-11-12): a session file or a session's notes as a bounded regular file; `Load`, `LoadByID` | Go's tests, `tests/session_reads.rs` | 1 each |
| `runkit.rs` | `runkit`: `Scrubber` (literals, the redactor's shapes, bearer tokens, secret-named JSON keys, key=value), `Entry`, `Transcript`, `Result` as the service and the GUI send them; `Build` from plain settings (allowlists, policy, compute tiers, the claude CLI escalation, sub-agents, prompt options), each built agent run once against the same scripted model as Go's | `runkit.json`, `runkitbuild.json` | 17 + 11 (every request body) |
| `agent/run.rs` (`Options.confirm`, `set_confirm`), `tools/registry.rs` (`Confirm`, `Context.confirm`) | `agent.Options.Confirm`, `SetConfirm`, `tools.RuntimeOperatorConfirm`: the per-call operator question (council_ask's channel), not the Approver; sub-agents get the parent's | Go's `TestSetConfirmAddsOnlyItsOwnRuntimeKey`, as a unit test | 1 |
| `bin/sarina-rs.rs`, `cli/entry.rs` | `cmd/sarina/main.go`: the names it answers to (`aliasCommand`), Heimdall's lock first (the built Go program run with a made-up lock under each name and command line: which are refused, the message, exit 3), since 2026-11-18 `cli/mod.rs`'s table with Go's summaries and `cli.Main`'s usage and unknown command (`not_a_command`), and a command with an argument that is not UTF-8 refused (`entry::text_arguments`; a difference on purpose: the hand-over to the Go build by execve it replaced is gone) | `entry.json` | 41, and 22 checks of the refusal, the usage and `version`; CLI differential `usage_cases` 62, `not_utf8_cases` 15 |
| `service.rs`, `gohttpd.rs`, `cli/servicecmd.rs`, `gourl.rs` (`parse_request_uri`), `goflag.rs` (`tribool`) | `service/service.go` (the pool with its LRU, create with every check of the ceiling, chat with resume and the local /help, delete, the browser guard, the bearer token, the 422, 403 and 404 bodies; each pooled session's agent on a thread of its own, which serialises its turns; a client that hangs up cancels its turn) and `command.go` (the flags with `triBool`, the banner, the listen errors, SIGINT and SIGTERM with Go's 5 s shutdown); Go 1.27's `net/http` server as the service uses it (request reading and its errors, keep-alive, 100-continue, the answer's header order, chunking past 2 KiB, draining an unread body, the mux's cleaned-path redirects) | the service differential | 33 scenarios, 279 steps |
| `gui/` (`mod.rs`, `state.rs`, `run.rs`, `api.rs`, `files.rs`), `cli/guicmd.rs`, `gohttpd.rs` (streamed answers, `io.WriteString` bodies), `agent/run.rs` (`watch_registry`) | `gui/` (the guard with its token, Host, Origin, Sec-Fetch-Site and JSON rules; the mux with its patterns, cleaned-path and slash redirects and the 405 a CONNECT gets; the page with its token and cookie; `http.FileServerFS` over the built-in page with its redirects, conditions and byte ranges; the settings and their patch; runs answered as JSON or as an event stream, the re-attachable stream with its keep-alive, approvals of tool calls and plans, cancel, a client that hangs up; sessions, file history, the plan, the to-do list, memory and its review, the instruction files, tiers, the backend probe) and `command.go` (the flags, the banner, the launch link, the browser, SIGINT and SIGTERM with Go's 3 s shutdown) | the GUI differential | see "The GUI differential" |
| `doctor.rs`, `cli/doctorcmd.rs`, `cli/chat.rs` (`doctor_tool`), `gohttp.rs` (user information in a URL) | `doctor/` (every check: the backend's `/models` and context window, the session folder's scan with the shape Heimdall reads, keys stored, retired tool names, the tiers with their health, skills, MCP and policy files, Limbo's socket and answers, Heimdall's /healthz, the ports; the table and the JSON; the command's flags; the tool, now in-process); Go's client sending a URL's user information as Basic credentials | the CLI differential's doctor cases, each in a network namespace of its own | 73 cases, 365 comparisons |
| `sysinfo/` (`mod.rs`, `crash.rs`, `gaming.rs`, `security.rs`), `route.rs`, `skills/recall.rs` (the prefetches as bytes), `tools/exec.rs` (`GroupKill::Inherit`), `gohttp.rs` (an IPv4-mapped address dialled as IPv4), `gojson.rs` (`write_f32`), `gotime.rs` (civil time, `Local`), `goos.rs` (`mkdir_all_mode`) | `sysinfo/` (every topic's commands with their line and column cuts, the boot, gaming and crashes summaries, `GameRunning`, Heimdall's audit and quarantine with the facts counted in code, `CrashDetail` with addr2line and the source line, `system_fix`'s table, the "status" and "security" prefetches), `route` (the cache file byte for byte Go's, scores, `pick`) | the CLI differential's system cases, against stand-in programs and a stand-in Heimdall | 102 cases, 510 comparisons |
| `trachtenberg.rs`, `bin/sarina-rs.rs` (the auto decisions), `cli/chat.rs` (`per_prompt`) | `trachtenberg` (every rule, the two-finger method, the exactness check with a product of its own, `Grade`, `Report`), `cli.Main`'s `cryptoForPrompt` and `mathForPrompt` | the CLI differential's math cases | 47 cases, 235 comparisons |
| `tz.rs` (from Limbo's) | Go's `time.Local`: initLocal ($TZ, /etc/localtime), LoadLocationFromTZData, `lookup` with the POSIX TZ footer; the prompt's "Today's date is" | `tz.json` (`go/internal/parity/tz_parity_test.go`) | 47 files, 1,080 lookups |
| `tone.rs`, `bin/sarina-tone.rs` | `tone` (ReadWAV, Analyze, the baseline, the history, Pattern) and `cmd/sarina-tone` ("sarina-tone") | `tone.json`; `rust/parity/tone-differential.py` | 931 comparisons; 207 program cases |
| `gotext/` | Go's `%q`, `%v` of a float64, `strings.ToLower`, `TrimSpace`, `Atoi`, `IsPrint` (Unicode 17 tables from Heimdall's generator) | through the above | |

How each corpus is made (the Go side, `go/internal/parity` and each `*parity_test.go`):

- **Shell corpus** (`parity.ShellCorpus`): every string literal of `shellparse_test.go`, `destructive_test.go`, `bash_test.go`
  and `exfil_test.go` (read with go/parser, so a new test input joins the fixture by itself), hand-written hostile lines
  (bytes that are not UTF-8, NUL, every unterminated form, ANSI-C escapes running past their width), every prefix of four
  long lines, the nesting limit (40) from both sides for each way of nesting, here-documents whose body is read inside a
  substitution for a command of an outer frame, and generated lines (fixed seeds).
- **Guard corpus** (`parity.GuardCorpus`): lines from the guards' own vocabulary: chains of wrappers with their options,
  shells with every flag form, interpreters with their code flags and risky or harmless code, git's subcommands and
  flags, the script depth limit (6) and the wrapper depth limit (8) from both sides, fork bombs and downloads into shells
  by pipeline, and short-flag lookups on words with a run-time part.
- `CheckDestructive` is recorded under five workspace roots: none, a folder that exists on no machine (so the fixture is
  the same everywhere), the same with a trailing slash, a relative one, and `/`.
- **Mutation runs**: deliberate changes to the Rust code (a limit off by one, an escape's width, a flag letter, a missing
  rounding bit, ...) must make the fixture fail. Shell parser 11 of 12, guards 13 of 14, schema and ParseFloat 15 of 17
  caught (after the corpus was widened for the ones that first got through); each change left was checked to be
  equivalent (it cannot change any answer). One gap is known: the guards' fixture uses workspace roots that do not
  exist, so dropping the `realRoot` half of `outsideRoot` (a workspace reached through a link) is not caught there; the
  `EvalSymlinks` fixture on a made-up tree (next, with `testguard`) covers it.
- **Properties and fuzzing**: `rust/fuzz` targets `shellparse`, `bash_guards`, `parse_float`, `secrets` (cargo-fuzz, nightly; not run on
  this PC, which has no nightly toolchain); their bodies run on stable in `tests/properties.rs` over random bytes,
  shell-shaped lines and every fixture line with bytes changed. What must hold: no panic; a line that does not parse is
  refused by each guard; a redirection to Sarina's settings file is refused wherever it sits; a privileged or destructive program, or one built at run time, is refused wherever it sits;
  `sudo` before anything is refused; ParseFloat agrees with Rust's parser on plain decimals and round-trips every finite
  float; ValidateArgs never adds a key and is idempotent; content ExfilRisk refuses always names a store for
  PrivateReference too; a secret file name stays one in any folder and in any case.

## Differences from Go, on purpose or accepted

- **A command with an argument that is not UTF-8 is refused** (2026-11-18): Go's commands took the bytes and ran (a
  note written with them, a model asked, a session searched); sarina-rs's commands take text, and rather than turn bytes
  into U+FFFD behind the caller's back it runs nothing: `sarina: COMMAND: argument N isn't valid UTF-8: "QUOTED". Nothing was
  run` on standard error (N from 1 after the command, the argument quoted as `%q`: `\xHH`), exit status 2. Heimdall's lock
  and the usage answer first, as before. The CLI differential's `not_utf8_cases` hold the refusal as written answers
  (`intended`), with Go still run as the reference and required to answer otherwise.

- **A resumed session gets what a new chat gets now, not what its file says** (2026-12-08): Go's `opts.build` took a
  stored session's runtime and model as the base and only widened the permissions ("one's own file keeps what was
  granted"), so a session saved with the shell kept it after the access tier was lowered or Heimdall's cap set, and a
  file planted in a workspace (a cloned repository, or `write_file` at tier 1) chose the permissions, the workspace, the
  extra folders and the server this run's API key went to. For a stored session `build` answers what it answers for a
  new chat on the same command line in everything that decides access or where the conversation goes (permissions,
  `cwd`, extra folders, the session and scratchpad folders, escalation, the server and the model), keeps the file's
  preferences (temperature, pricing, streaming, budgets, the context switches; since 2026-12-10 no longer the schema
  and the compaction thresholds, below), and
  `ChatOpts::resumed` says on standard error what was not carried over. Until 2026-12-09 `build` itself still gave
  Go's wide answer and `resumed` narrowed it afterwards, so `chatopts.json` pinned the wide answer and any other caller
  of `build` would have got it; the narrowing is now `build`'s own, another account's file is no special case (Go's
  `foreign` switch only reset part of what is now never read), and the ten stored cases of `chatopts.json` are changed
  by hand to the narrow answer ("The recorded referee": the fixtures). The memory review when a conversation ends
  stages its proposals in this run's workspace as well: Go took the folder from the session, which for a session
  resumed and left before a turn was the folder its file names (the CLI differential's case "resume review at the end
  in this run's workspace", recorded from sarina-rs). The service and the console take a session's permissions from
  the request and their own settings, as before. Proved by `cli::chatopts::resumed_tests`, `tests/parity_chatopts.rs`
  and `tests/resume_now.rs` (the binary against a stand-in model), and by the recorded cases "resume stored wide at
  tier 0" (a file with everything granted is offered neither `write_file` nor `bash`) and "... at tier 3".

- **A session file names only itself, its limits only lower, and the model does not write it** (2026-12-09): five
  things a file placed in a session folder (by a cloned repository, or by Sarina's own file tools) could still decide
  in Go and in the port.
  - *The rules.* Go's `Resume` sent the file's messages as they were, the system message first, so a planted or
    changed file wrote the rules the model works under (the security rules, the tool rules, who it is), and a message
    in a role such as `developer` could add more. `Agent::resume` writes the system message as a new session's is
    written, from this run's prompt options, workspace, model, tools and permissions (`own_system_message`): it
    replaces the file's first message when that is a system message and is put first otherwise, `system_prompt_parts`
    and `system_context` are this run's, and a message in any role but `user`, `assistant` and `tool` is left out
    (Sarina writes no other). A conversation continued on the same command line is sent the same text as before; one
    whose flags, tools, tier or lessons changed is told the rules as they are now, and a caller that gave
    `--append-system-prompt` on the first turn gives it on every turn, as the spoken-question programs do. The other
    messages of a file stay the file writer's text: what a planted file says in the user's or the assistant's voice is
    still read by the model as the conversation so far, and only what the run may do is decided here.
    `runtime_config`'s `disable_claude_md_discovery` is this run's as well (a file that set it kept the guidance files
    from the helpers a resumed run starts): `cli::chatopts::resumed_tests`.
  - *Which session it is.* Go's `LoadByID` read `<dir>/<id>.json` for any id and never compared the `session_id`
    inside with the name, and the id inside then named the notes file read into the conversation, the scratchpad
    folder and the file the session was saved to: a planted `demo.json` saying it is `other` was continued with
    `other`'s notes and saved over `other.json`, and `resume --session-dir D ../x` loaded `D/../x.json` and ran it.
    `session::check_stored_id` is the one rule for an id a session is loaded or continued under (the service's and the
    console's `idRe`: 1 to 64 letters, digits, `_` or `-`; no dot, so nothing but `<id>.json` and `<id>.notes.md` is
    ever named); `load_by_id` applies it to the id it is given before the folder is looked at and then refuses a file
    that holds another id (since 2026-12-31 a link too, SAR-237), and `Agent::resume` applies it to the session it is
    handed. `resume` checks the id on its command line before it looks at who owns the file. So `resume`, `memory-review`, the service's
    `resume_session_id` and the console (its resume, its session view and its two lists) all load a session only under
    its own name. `save::check_id` stays Go's but for `.` and `..`, refused since 2026-12-08 (what can name a file at
    all: `save.json` pins it for ids such as `dots..`), since every id a run saves under was made here or passed
    `check_stored_id`.
  - *How long a call may run.* `max_turns`, `command_timeout_seconds`, `max_output_chars` and the model request's
    `timeout_seconds` came from the file as written. `build` takes each only where it is above nothing and at most what
    this run has without a flag (12, 30 s, 12,000, 120 s): a file can lower a limit and never raise it, and nothing or
    less (which some readers of these settings take for "no limit") is never taken. A flag given now is the limit,
    above or below. A `temperature` outside 0 to 2 and a price below zero are this run's instead (a negative price
    makes the cost fall as the tokens rise, so `--max-cost-usd` would never end the run), and `Agent::resume` counts a
    stored counter below zero as none (`Session::floor_counts`: the turns, the tool calls, the usage, the budget
    state), as the delegation counts already were, and one above 2^53 as 2^53: the run adds to them, and a count near
    the largest number there is wrapped round to below zero in a release build (a panic in a debug build). Tests:
    `tests/resume_now.rs` (a run on files with numbers of any size and kind in every place) and
    `tests/session_reads.rs` (four thousand session files with values changed at random: none widens a run, none ends
    in a panic).
  - *The scratchpad folder.* `Agent::resume` kept a `scratchpad_directory` the file named. No tool writes there on
    the file's word (the file tools resolve every path against the workspace, and the folder is only named to the
    model in the first message of a new session), but the run's result reports it to callers as the session's own
    folder. It is kept only when it is the folder of the session's id under this run's scratchpad root; otherwise the
    run makes and reports that one.
  - *The stored transcripts themselves.* `write_file` and `edit_file` could rewrite `<workspace>/.port_sessions/agent`,
    and so could a redirection in the shell. `tools::fsutil::session_store` names the folder this run saves its
    sessions to (as named and with links followed, also before it exists), the two file tools refuse a path in it
    (`stored_session_guard`), and the bash guard refuses a redirection or `tee` into it
    (`check_destructive_keeping`; like its other checks, only while destructive commands are not allowed, and only
    for the writes the command's own text shows). Reading a saved session stays allowed. The file tools know the
    folder by what it is as well as by its path: a path that reaches it under another name (a second mount, a file
    system that ignores case) is in it, and a file elsewhere that is a hard link to a file in it is not written
    (`write_file` writes through the name). `stego_clean`, the one other tool that writes beside a file the model
    names, writes no cleaned copy there. A session folder that is the workspace itself, or holds it, cannot be closed
    (every file of the workspace would be refused): until 2026-12-10 the file tools kept the session files alone there,
    and a new `demo.json` could still be written and the bash guard kept nothing apart; since then no conversation
    starts in that layout (below).

  The CLI differential's refusals: "resume pipe-free bad id" (`resume ../escape`) and the three "resume id in the
  file ..." cases are written answers (`intended`); "resume file holds another session's id", "resume id leads out of
  the session folder", the two "resume stored wide ..." cases and the review case are new and recorded from sarina-rs.
  Tests: `tests/session_reads.rs` (the loader: ids, a pipe under a refused name, a file holding another id),
  `tests/resume_now.rs` (the binary: a planted file with all tools and notes on, an id that leads out of the folder,
  a million turns against a model that never stops, the scratchpad, counters below zero), `tests/session_store.rs`
  (the file tools and the bash guard, in both directions), `cli::chatopts::resumed_tests` (the limits),
  `agent::run::resume_id_tests` (the id of a session handed to the loop),
  `service::tests::a_session_file_that_holds_another_id_is_not_resumed` and
  `gui::run::tests::a_session_file_that_holds_another_id_is_not_resumed_or_listed`.

  The system message: `tests/resume_now.rs` (a planted file's rules, parts, context and messages in other roles
  against the message a new chat on the same command line sends; a conversation of two hundred turns still resumed).
  Nineteen recordings hold the message a resumed run now sends, each written again from sarina-rs with its reason
  (`--list-changed`): the CLI differential's "resume", "resume flags override", "resume retired tools", "resume old
  server", the two "resume stored wide ..." cases, the five "resume plan ..." cases, "resume interactive", "resume
  compaction", "resume compaction heuristic", "resume snip", "resume context window small" and "math auto in resume",
  the service's "chat validation and slash" and the console's "chat checks". Their session files hold no system
  message (Go sent none), so each shows the one a new chat sends put first (the same shared text as the chat cases
  hold), the ids of the messages after it one further, and in the compaction cases the token counts with that message
  in them; nothing else in them changed.

- **A session whose file names another model server goes on with the configured one** (2026-12-09): from 2026-12-08
  `resume` refused such a file unless `--base-url` was given, so that a planted file could not choose where the
  conversation, and with it my text and this run's API key, is sent. That refusal also met every session of my own once
  the server's address in `sarina.env` had changed: each needed `--base-url` once, and a spoken follow-up on a
  conversation still open (`labyrinth-ask-sarina` runs `sarina resume` with no `--base-url`) failed for that turn. I
  decided that the conversation continues on the server configured now. What the refusal protected holds without it: the
  server is this run's (`OPENAI_BASE_URL`, or `--base-url` when it is given, which means what it always did), the file's
  is never dialled, and `resume` says so in one line on standard error: `[notice] this conversation was started on another
  model server ("HOST"). It continues on the one you set up ("HOST"), and nothing is sent to the other`. The address in
  a file is its writer's text, so the notice shows only its host and port, quoted as Go quotes a string (an escape
  sequence or a line end is shown as its escape) and cut at 80 characters: never the user part, which can hold a
  password, nor the path or the query, which can hold a key. Nothing is said when the two addresses are one server
  written another way (a slash at the end, the case of the scheme or the host, the scheme's own port 80 or 443); two
  names of one machine (`localhost`, `127.0.0.1`) are two servers and are said. The fallback models
  (`SARINA_FALLBACK_MODELS`) are this run's as well: a session file's list was never read, and a resumed session had
  none, in Go too. The service and the console never took the server from a session file (`Agent::drive` puts the
  configuration they were started with over the file's) and never refused one; they have no standard error a caller
  reads and say nothing. Proved by `cli::chatopts::resumed_tests` (the notice for hostile addresses, the same server
  written another way, the fallback models), `tests/resume_now.rs` (the binary with two stand-in servers: the one in the
  file gets no connection at all, also for a file with everything granted in it, with `--base-url`, and on the command
  line of the spoken-question program's follow-up), `service::tests::a_resumed_session_file_never_chooses_the_backend`
  and `gui::run::tests::a_resumed_session_file_never_chooses_the_server`. The CLI differential's case "resume old
  server" is regenerated from sarina-rs (the Go build dialled the file's server): the answer on the harness's server,
  the notices, and the session saved in this run's workspace.

- **What a session file still decided after 2026-12-09, and the layout that kept nothing apart** (2026-12-10):
  - *The schema and the thresholds.* `ChatOpts::build` took a stored session's `output_schema`, its snip and compaction
    thresholds, the messages a compaction keeps and the numbers of `context_management` (the notes' cadence, the
    clearing's window) as preferences. They are not: the schema shapes every answer, and a planted threshold of one
    token, or notes after every turn, adds a model call before each answer and cuts the history. They are this run's
    (its flags, as for a new chat); the context switches, which only turn work off, are still the file's.
    `cli::chatopts::resumed_tests::a_files_schema_and_thresholds_are_not_taken` and `tests/resume_now.rs` (the binary:
    one request, no `response_format`, the history whole). `testdata/parity/chatopts.json`: six stored cases changed by
    hand, each only in `compact_preserve_messages` (the file's 2, now this run's 4): "stored plain", "stored with env
    key", "stored flags override", "stored new cwd", "stored new cwd keeps given dirs" and "stored tier".
  - *The session folder that is the workspace or holds it.* The file tools kept only the session files there, so a new
    `demo.json` written by `write_file` or the shell was a session `resume demo` read back. I chose to refuse the
    layout rather than guard the files by their content: a content check sees only the file tools' writes, not the
    shell's, a copy or a program the model starts, and every way of writing would need one; refused, nothing in the
    workspace can be a saved session. `Agent::new` refuses it (`tools::fsutil::session_folder_holds_workspace`, by the
    folder's path and with its links followed), so `chat`, `resume`, `skill run`, the service and the console start no
    conversation in it, and the guards' special case for it is gone: handed such a layout all the same, they keep the
    whole workspace. `agent::run::session_folder_tests`, `tests/session_store.rs` and `tests/resume_now.rs` (the binary:
    exit status 2, the line, nothing sent or written).
  - *A tier's redaction count.* `Router::record` added this turn's redactions to the count the file's
    `plugin_state.compute_tiers.redactions` holds; a count near the largest number there is overflowed (a panic in a
    debug build, a negative count in a release build). It is read as the file's other counters are (none below zero,
    none past 2^53) and added to without overflowing: `tiers::router::tests`.
  - *The id of a new session.* `voice-chat` (packaging/helpers) took the newest session file that changed during its
    first turn as the conversation it went on with, so another conversation saved in the same folder at the same time,
    or a planted file, became it. `sarina chat --session-id-file FILE` writes the id of the session a turn saved, and
    `voice-chat` reads it from there (`voice::tests::the_session_id_is_the_one_sarina_tells`,
    `tests/resume_now.rs`). Three CLI recordings show `chat`'s usage, which now lists the flag, and are written again
    from sarina-rs with that reason: "chat -h", "chat bad flag" and "math auto 'tell me about cats' ['-x', '/23x45']".

- **`auto` is judged on the question alone** (2026-12-08): Go's `cli.Main` decided `SARINA_CRYPTO=auto` and
  `SARINA_MATH=auto` from every argument after the command that starts with neither `-` nor `/`. That took in flag
  values and a session id, so the crypto set was on for every spoken question (its `--tools` value names
  `crypto_identify`, its persona and looked-up notes hold words such as "token" and "hash") and for every resumed session
  (an id is 32 hexadecimal characters, which the pattern takes for data). sarina-rs judges what was said when the voice
  program passes it (`SARINA_SAID`, not empty), else, for `chat`, `resume`, `skill run` and `memory-review`, the words
  those commands take as positional, without the session id; a skill's name still counts. Other commands, and a line the
  command refuses, keep Go's rule. Of Go's words only some are left out, so the change can turn a set off where Go had it
  on, never the other way. `trachtenberg::auto_decisions`; unit tests there and `tests/lazy_start.rs` (the binary). The
  CLI differential's cases with `auto` give the same answer under both rules and stay as they are.

- **A resumed conversation keeps the tool set it already used** (2026-12-09; noted outside the file since 2026-12-10):
  judged on the question alone, a follow-up that does not name its subject again ("and the next one?") got neither set,
  in a conversation that had just used one. Go never showed this for the crypto set, by the accident above: the session
  id switched it on for every `resume`. So for `resume`, a set on `auto` that the question leaves off is on when the
  conversation already used it: when the model called one of the set's tools (`crypto_*` and `stego_*` for
  `SARINA_CRYPTO`, `trachtenberg` for `SARINA_MATH`) in a run of that session. This only adds: the question still
  switches a set on as before, what was said (`SARINA_SAID`) does not take a used set away, and `on` and `off` are not
  decided at all. It is the one case where a set can be on where Go had it off (the math set, or the crypto set under
  a session id that is not hexadecimal). The decision is still made once, in `main`, before any thread starts.
  Until 2026-12-10 the session file's stored history decided it, so a file whose calls no run made (a cloned
  repository's, a copy of another conversation, a message planted in one) opened a set, against the rule that a
  session file grants nothing. Now `chat`, `resume` and `skill run` note the sets whose tools the model started
  (`Chat::converse`, from the `tool_start` events) each time a turn saves the session, in the account's runtime folder
  (`session::usedsets`: `$XDG_RUNTIME_DIR/sarina-used-sets/`, 0700, one 0600 file per session folder and id, named by a
  SHA-256 of the folder's real path and the id, holding the sets' names), and `resume` reads that record
  (`cli::chat::resumed_sets`, the session found with `resume`'s own flags: `--session-dir`, else the default folder of
  the `--cwd` workspace); the session file itself is not read for it. The runtime folder is outside every workspace,
  the file tools never reach it, and it is emptied when I log out or the machine restarts: a conversation resumed after
  that is judged on what the follow-up says, as is one with no `$XDG_RUNTIME_DIR`, a record that is not this
  account's, not private or not a plain file, an id a session is not stored under, and a file under the name that
  belongs to another account. A call counts as the model made it, also one of a tool that was not offered then and was
  answered "unknown tool": the model reached for the set, so the follow-up has it. Which tools exist and what a run may
  do with them is untouched: `stego_clean` still needs a run that may write. The service and the console note nothing
  (their sessions are resumed through them, where `auto` is not decided). Unit tests in `trachtenberg.rs` (the
  decision, the folder, a planted message, another account's file), `session::usedsets` (the record's key and the
  hostile records) and `tests/lazy_start.rs` (the binary against a stand-in model: the tool names in the request, a
  copy and a planted message that open nothing).
- **A secret one prompt read stays hidden in every later answer of the session** (2026-12-09): Go blanked the values of
  password-like settings only in the answer to the prompt whose tools had read them (`hideSecretsRead` over the
  messages since that prompt), while the reply as it streams was always hidden from the whole session's tool output.
  Asked again in the same session ("repeat that password"), no tool ran, nothing was known to hide, and the value went
  out in the answer, into the session file and into the next request. sarina-rs takes the values from the whole
  session's tool output for the answer too, and hides them in every assistant message the prompt added, not only the
  last. The same step now stands before the two other exits that hand out the model's own text and had no hiding at
  all: the run that ends at its turn limit, and the answer cut by the length limit whose next reply was empty
  (`Agent::deliver`; `tests/agent_loop.rs`). Three more places handed the model's text out, or kept it, as it was
  written: the `assistant_message` event and the first answer put back after a withdrawn nudge, which a listener is
  shown before the answer leaves; a reply that repeats a value and calls a tool, which is no answer, so a run that
  ended without one (a budget, an interruption, a backend's error) kept it in the session file; and a plan submitted
  with `exit_plan_mode`, which went to the operator who is asked, into the result and into the pending plan. The
  two events carry the hidden text, every reply the session keeps is hidden when the run ends, however it ends, and
  the plan is hidden (and a script of the kind below cut out of it) where it is submitted. One value of
  `agentrun.json` changed by hand for it: the `assistant_message` event of `streamed with a secret`, which Go's
  listener got with the password in it.
- **A value stays hidden after its result has left the session (SAR-143, 2026-12-29).** The values were looked for in the
  tool messages each time they were needed, three to four times a turn, so once a result was cleared to one line, snipped
  or folded into a digest its values were forgotten, though the model had read them. Now a run reads each result once and
  keeps what it held until the run ends (`agent::secrets::Known`; in memory only). Notes from before are given on
  without it. A session whose history an earlier version folded away may still hold a value in its digest.
  `tests/agent_loop.rs`, `tests/hiding.rs`.
- **The session holds no secret in clear, on the disk or in what the local model is sent again (SAR-144, 2027-01-02).**
  Before, a result with `db_password = ...` stood in the session file and went to the local model on every later turn;
  only the log, the answers and what leaves the computer were covered. Now one place (`Known::keep`) hides the session
  itself, before each request and before the file is written, so the two hold the same text:
  - *What*: results, also on the turn they first come back; calls' arguments, the plan's among them; every message's text
    and metadata, so also a text that sends an answer back; the record of commands and files; the contexts; notes,
    summaries, the to-do and plan files, a helper's session (which is given the values of the one that started it), the
    preview of a prompt in `agent-launch.jsonl`. `sarina memory-review` hides an older file before the model reads it.
    The finder is the redactor's (`tiers::guard`), and a value it found under its
    name is then hidden wherever it stands alone. The live events and the approval cards still show the person what a
    call really does.
  - *The person's own prompt* is sent as it was typed for as long as it is worked on (they may have given the password to
    use); the kept message has the value hidden, and the next prompt sends it that way. A value with a digit in it that
    they gave with its name, or that a call set, is hidden wherever it is kept after that, the kept answer included; the
    answer the person gets may say it.
  - *Cost*: a message is read once and known by its hash after that. A value found later is looked for in the messages
    before it, without the patterns.
  - *Source code stays readable* for the local model (`agent/source_text.rs`): in a source file, a diff or a fenced block
    `let token = read(path)` names no password, so there only quoted texts, numbers and comments are hidden. Online the
    rule is as strict as before.
  - *Plain words* (`password: changeme`), numbers under six digits, dates, versions, addresses in numbers and paths are
    hidden behind their name only, or every "changeme" of a text and every path the work is about would go. A kept answer
    has the plain words of results hidden too, as the one the person gets does.
  - *A mark is not the file's text* (`tools/marks.rs`). `edit_file` and `write_file` refuse a call that would put a mark
    into a file that has none there, or whose old text holds one the file does not: the file is left as it is, nobody is
    asked, and the model is told to edit other lines or to tell the user what to change. Any other tool that changes
    something refuses a mark in its arguments. A file that holds such a mark itself can be edited, and `[hidden]` in a
    style sheet is no mark.
  - *A test's result line* (`PASS: tests/parser`) is left where the value is a path, a test's name or a count, or a plain
    word at a line's start beside another result line; the rest stays hidden (`PASS: hunter2-like-value`, and a list of
    single plain words that all say PASS). The redactor let every `PASS: ...` through before.
  - *An address* under `token_uri` or `auth_url` is left when it has no sign-in, no query and no part that may be a key.

  By hand, for these reasons: in `agentrun.json` the three records of `streamed with a secret` (the tool's events, the
  session and the second request have the password hidden), in `tiers.json` the two of `secret:12345` (the shortest value
  hidden is four characters now, as in the answers). Recorded again: two scenarios of the service and two of the console.
  `tests/agent_loop.rs`, `tests/hiding.rs`.
- **The app host's workspace follows the desktop's documents folder (SAR-218, 2027-01-02).** docs/CONTRACTS.md, "The
  workspace"; `app/workspace.rs`.

- **The name decides what is a secret, not three letters in it** (2026-12-09): Go's pattern took every setting whose
  name holds `pass`, `token` or `auth` anywhere, so after a `git log` the answer said "by [hidden] Doe" (`Author:
  Jane Doe`), after a model's settings "the limit is [hidden] tokens" (`"max_tokens": 4096`), and after
  `authentication: enabled` every "enabled" was blanked. The pattern is still the first pass; then the name is read
  (`agent::secrets::secret_name`). A name with `password`, `passwd`, `passphrase`, `secret`, an API or private key or
  `credential` in it is a credential's, wherever the word stands (`PGPASSWORD`, `clientSecret`). One of the short
  words makes it one unless it stands in an ordinary word (author, authority, tokenizer, compass, bypass, passes: the
  lists are in the module) with no word beside it for something kept secret (`author_key`, `bypass_code` stay
  credentials); or the name describes the credential (`token_type`, `auth_method`, `authentication`) and the value is
  a scheme's word (`bearer`, `basic`, `enabled`: `token_type` with anything else under it is hidden, as is MySQL's
  `authentication_string`); or the value is a number and the name counts or limits (`max_tokens`, `token_count`,
  `tokens: 5120`). A name the rule does not know stays a credential's (`passcode`, `tokenid`, `authkey`, a keyword
  written across the name's words as in `toKen`), and so does a number under a name that does not count
  (`password=123456`, `token: 987654`). Three things are hidden that Go's pattern showed: the setting written after a
  name that is no credential's (`author: password=...`, of which Go took `password=...` as the value), what follows
  the scheme's word in a sign-in header (Go took `Bearer` from `Authorization: Bearer ...` and left the token; the
  word itself is no longer hidden there), and `pwd` names (`DB_PWD`; the shell's `PWD=/home/user` is none).
  `tests/hiding.rs` holds both tables: what must be hidden and what must not be. `tests/hiding_fuzz.rs` holds Go's
  two patterns as they were and compares them with the rules over 40,000 generated settings each: whatever Go hid
  and the rules show is one of the three classes named here, and is counted.

- **A script that takes keys off the computer does not leave in an answer, and the two security checks have a
  send-back of their own** (2026-12-09): Go's text says such a script "is refused, as a file and as text, whoever
  asks", and what it did was ask the model once to leave it out: a model that wrote it again had it delivered, a
  first answer that tripped any other check spent the run's one send-back so the rewrite was checked for nothing, and
  on the last turn (a service request with `max_turns` 1) no check was made. Now the check for such a script and the
  one for advice to turn a security piece off are made first and have one send-back of their own, so they are made
  again on an answer another check had sent back (at most two send-backs a prompt, as two `claim_check` messages), and
  what a send-back does not mend is mended where the answer leaves (`Agent::deliver`, on all three exits that hand out
  the model's text): a code block that reads a credential store and sends data over the network is replaced by
  `[left out: a script that would send keys or passwords off this computer]`, the rest of the answer kept, in the
  session file too (event `exfil_removed`); an answer that still suggests turning a security piece off is delivered
  whole with a caution after it (event `security_caution`), because the words alone do not tell advice from what was
  asked for. `answer_replaced` carries the answer as it leaves, and the chat prints it after a withdrawn draft.
  Known limits: with streaming on, the draft was already shown when the check runs; a script whose fence the length
  limit split over two stored replies is not seen in them (the answer handed out is joined first and is clean).
- **Code in an answer is found however it is written (SAR-143, 2026-12-29).** Go's pattern for a block takes one word after
  the opening "```": a block opened as "```sh title=x" was none, so its closing fence opened the next and the script after
  it was never judged; nor was one whose fence is never closed, or one without a fence. `agent::code_parts` pairs fences
  line by line (longer fences, tildes, quotes and lists too) and also reads code in backticks and runs of lines that are
  commands or a program by their look; a sentence that speaks of keys and `curl` is no script. The look of a line is a
  guess, so a script written to pass for prose still can. `inventedCode` keeps Go's pattern.
- **The console and the scrubber (SAR-143, 2026-12-29).** The web console is told of `claim_check`, `nudge_withdrawn` and
  `answer_replaced`, as the app host's clients are, and takes the draft away; it went on showing it, a script that had been
  cut out included (four recordings of the GUI differential hold the new events and the page). `runkit::scrubber` had its own list of names: it now finds `pass`, `pwd`, `auth`, private keys and
  credentials too and lets `secret_name` decide, so `max_tokens: 100000` stays, `author: password=...` does not shield the
  password, and the value of `Authorization: Basic ...` goes.

- **The draft-withdrawn marker in a streamed chat is the core's alone** (2026-12-10): `sarina chat --stream` writes
  `\n[` U+001E `draft withdrawn` U+001E `]\n` between a draft a check sent back and the next one. Go printed the
  model's streamed text and the answer after the marker as they came, so a model could write the marker itself, and the
  spoken-question program, which starts the corrected draft at a marker, had to hold a marker inside open reasoning as
  the reasoning's text, which silenced a real correction there. The chat now drops U+001E from the model's text
  (`cli/chat.rs`, `event_hook`): every marker in standard output is one the core wrote. `tests/draft_marker.rs`.

- **A reply with no answer in it is withdrawn before the model is asked again** (2026-12-10): when a reply has no text
  and no tool call once its reasoning is set aside (a `<think>` block, often cut off at the output limit before it
  closed), the loop asks the model again (event `empty_reply_retry`). Go's chat printed nothing there, so the answer
  that came next streamed on inside the block the first reply left open, and the spoken-question program said nothing
  at all. `sarina chat --stream` now writes the draft-withdrawn marker before the next reply when the empty one streamed
  more than white space (`cli/chat.rs`, `event_hook`); a reply that streamed nothing, or white space alone, gets none,
  as nothing of it is read. `tests/draft_marker.rs`; the voice side in `packaging/voice/tests/real_core.rs`.

- **Sanitize reads the names and the JSON** (2026-12-09): Go's assignment rule wanted the keyword at a word's start with
  the separator right after it, so `DB_PASSWORD=...`, `client_secret: "..."`, `"access_token": "..."` and
  `AWS_SECRET_ACCESS_KEY=...` left for the next tier as they were; it knew no escaped quote, so neither
  `{\"password\": \"...\"}` (JSON inside a JSON string) nor `--password=\"...\"` in a tool call's arguments was
  found; and run over the arguments' JSON text it cut `{"secret": false}` to `{"secret": [REDACTED:assignment]`, which
  the next tier could not read. The rule now takes the whole name (`passphrase` and private keys too) and asks
  `secret_name`, as the answers do, so `token_count: 12345678`, `max_tokens: 100000` and `tokenizer: cl100k_base` stay;
  the name is kept as written (Go wrote `PASSWORDS: '...'` back as `PASSWORD:`); a quote may be an escaped one; a value
  that is `true`, `false`, `null` or `none` up to the closing brackets is left. A name that is no credential's does not
  shield a setting written as its value (`tokenizer: password=...`; read through four such names, so the cost stays
  the text's length). The rule also has the short keywords of the answers' rule, which Go's did not: `DB_PASS`,
  `PGPASS`, `pwd`, the `auth` of a registry's settings, and a sign-in header with its scheme (`Authorization: Basic
  ...`, and a bearer token shorter than the sixteen characters the bearer rule wants); a test's result line (`PASS:
  tests/parser`, `--- PASS: TestParser`) is left. A tool call's arguments are read as JSON: every
  string in them goes through the rules, a member named like a credential has its string or number replaced (a
  list's too, and those of an object under that name), and the document is written again, so what leaves always
  reads as JSON; arguments nothing was found in
  leave byte for byte, except those that name a member twice (only the last is read, so they are written again
  without the first), and arguments that are not JSON get the text rules. Three things Go redacted are left:
  `tokens: 12345678` (a count), and the literal with the bracket after it in `{"secret": false}` and
  `{"password": null}}`. `tests/hiding.rs`; six lines of `tiers.json` changed by hand (`my_token=...` is redacted, and
  the two names keep their `s`).

- **A private key goes whole, in the first filter (SAR-251, 2026-12-22).** Two filters stand between a file Sarina reads
  and an online model: the redactor over every tool's result (`session/redact.rs`) and the one in front of a tier
  (`tiers/guard.rs`). Go's redactor replaced a key's `-----BEGIN ... PRIVATE KEY-----` line and left the rest, and Go's
  second filter knew the block by that line, so the two cancelled each other out: the key in a VPN profile, in a cloud
  account's JSON, in a YAML block or in a file with Windows line ends went to the model's provider. Now the redactor
  takes the key out whole, and the second filter uses the same function (`hide_private_keys`):
  - *A key is its block*, from the first line to the last, however it is written: with an encrypted key's headers, with
    `\n` for its line breaks as JSON has them, indented, with the file's name and line numbers a search puts in front, or
    as a whole PEM file in base64 once more, as a kubeconfig has it. OpenSSH's, PGP's and Nebula's private keys and
    OpenVPN's shared keys count; a certificate, a public key and a signature are no secret and stay.
  - *Where only one of the two lines is there* (the text was cut, or is a part of a file) the lines of random letters
    beside it go: capitals, small letters and digits together, at least 16 of them alone on a line or right behind the
    key's last line, at least 40 elsewhere, and a shorter line where the key ends or was cut. Up to the last line
    everything goes that is less than 400 bytes from the key's lines before it, a PGP block's check sum among them. So a
    text that ends inside a key holds nothing of it, and one that only names a key's first line (a manual, source code,
    a search for the pattern) keeps everything else. The mark an older build left in a saved conversation counts as a
    first line.
  - *Not recognised* is the middle of a key with neither line in view: it could be any base64. Where one of the two is
    missing and other words stand before each line (a log's time, a page's tags), the rest of a line that was cut, less
    than 40 letters, may stay. PuTTY's files, SSH2's keys with four dashes, a label in small letters and a PEM file in
    base64 with other text in the same run are not known either.

  The other rules had the same gap, and are closed the same way: the second filter reads what the first leaves of a
  secret. A token's rule takes what follows without a gap (`ghp_...ghp_...`, a signed token's further parts) and sees a
  token after a line break written as `\n`, which made one word of the two; the secret beside an AWS key's id goes with
  it (the console's CSV line and s3fs's password file name it nowhere); a password a token's rule cut in two goes as a
  setting's value. A credential's name at a line's end takes a value that stands alone on the indented line below, and
  neither the next setting nor code (`token:` over `required: true`). The second filter reads a tool's result as JSON,
  as it reads a call's arguments, and the `no_captures` class sees a capture dump that a tool read (inside JSON, or with
  line numbers), not only one in a message. The loop hides a result's secrets before the result is written as JSON, and
  in its metadata too, so a saved conversation and its previews hold none of them (`agent/run.rs`).

  Changed by hand, for these reasons: one line of `session.json` (the line `abc` under a key's first line goes with it),
  five of `runkit.json` (a whole block is one mark), and in `tiers.json` two of `password: [REDACTED:pem]xx` (the rest of
  a password goes) and two of a pair of tokens written together (one mark). `tests/key_blocks.rs`: made-up keys in every
  shape through the loop, the router for each online kind, the claude CLI's digest and the council, and into the saved
  conversation; each shape cut at random places; texts that name a key's lines and keep the rest; hostile texts, which are
  read in time that grows with their length.

- **An MCP server is started only when the tool list can name it** (2026-12-08): Go's `Connect` started every configured
  server before the allowlist was applied. sarina-rs picks the servers first (`mcp::manager::reachable`): all of them with
  no `--tools`; with a list, those it names a tool of (`mcp__<server>__...`), or all when it names a resource tool; names
  the policy denies do not count. A server left out is not handed to the manager, so nothing starts it later, and its
  problems are not reported (it was not tried). No tool list is cached: a server that starts lists its own tools.
  `tests/lazy_start.rs` runs two stand-in servers.

- **No skill is read when no skill tool can be offered** (2026-12-08): with a tool list that names none of `skill`,
  `skill_section` and `skill_search` (or a policy that denies all three), `chat` and `resume` do not discover skills, so
  their notices about skill files are not printed either; `/skill` and `skill run` read them when used.
  `tests/lazy_start.rs` watches the folders (inotify): nothing is opened.

- **A skill's `needs`** (2026-12-08): a front-matter key Go does not know (it ignores unknown keys), naming the tools a
  skill is pointless without. In a conversation the `skill` tool lists and runs, and the section tools name, read and
  search, only skills whose needed tools are all registered: on the tool list when there is one, not denied by the
  policy, and counted before permissions and plan mode hide any (a skill does not vanish because the shell is off). A
  long skill left out this way is closed to `skill_section` and `skill_search` as one the model may not invoke is
  (`skills::recall::Library::hide`), so a search makes no index of it, until I run it myself (`/skill`, `skill run`).
  `tests/lazy_start.rs` runs the packaged skills with each optional tool set off and on. `skills::tool::skill_tool`
  without a session's set lists every model_invocable skill, as Go does (testdata/parity/skills.json). The CLI
  differential runs each case with the installed package's folder (/usr/share/sarina) empty, so packaged skills with the
  key cannot differ between the builds on a computer that has Sarina installed.

- **The `crypto` command's summary in the usage is reworded** (2026-12-08): "identify, decode or hash a string, or solve
  a classical cipher, in code" where Go says "identify, decode, hash or crack a string in code". The CLI differential's
  usage cases rewrite Go's line to exactly the new one (`CRYPTO_SUMMARY_NORM`), so the rest of the usage is still
  compared byte for byte.

- **The interactive chat keeps a conversation marker** (2026-12-11): Go's interactive `chat` (and `resume` without a
  prompt) wrote nothing for Heimdall, which holds its advisories only while a fresh `conv-*.session` is in
  `$XDG_RUNTIME_DIR/labyrinth-sarina`, so an advisory could load the model while I typed. The loop now keeps
  `conv-chat.PID-N.session` there while it runs (`src/convmark.rs`, docs/CONTRACTS.md "The spoken-question programs"),
  refreshed every minute and removed when it ends. Nothing it prints changes; without `XDG_RUNTIME_DIR`, as in the
  differentials, it writes nothing. `tests/conversation_marker.rs`.

- **A turn in a saved conversation is marked, and the console asks before it deletes** (2026-12-31, SAR-269). `sarina
  resume`, the service and the web console keep `turn-KIND.PID-N.session` while they answer in a saved conversation
  (docs/CONTRACTS.md "The spoken-question programs"); Heimdall does not count it. Go's console deleted any conversation but
  the one its own run was in. It now refuses what the app host refuses, with status 409: also while its run has not
  named its conversation yet, while another program's marker names that conversation or none, and a file that is a link or
  another account's. `tests/conversation_marker.rs`. One recording of the GUI differential is regenerated from sarina-rs:
  an empty folder named like a conversation (`dir.json`) is refused and stays, where Go removed it.

- **The usage lists `app-host`** (2026-12-10): the command behind Sarina's local app (docs/CONTRACTS.md "The app
  host") is not Go's. The CLI differential's usage cases take its one line out of sarina-rs's usage (`APP_HOST_NORM`),
  so the rest is still compared byte for byte with Go's.

- **`sarina version` names rustc where Go named Go** (2026-11-18): the Rust build's stamp (`rust/sarina/build.rs`) is
  made as the Go toolchain makes the Go build's (`git status --porcelain`, then `git log -1 --format=%H:%ct`: commit,
  commit time in UTC, uncommitted changes), so commit, time and the flag read the same for one tree. Where Go printed
  its toolchain (`go1.27.4`) the Rust build prints `rustc 1.x.y` (rustc's version, its first two words), in the same
  place in the text and under the same JSON key `go`, so the readers (`evals/run_evals.py`, `evals/install-dev.sh`: they
  read `commit` and `modified`) are unchanged. A development build's flag can lag: the stamp is made again when HEAD
  moves, the index changes or the crate's own files do, not on an edit elsewhere in the tree that is not staged
  (packaged builds are always fresh).

- **The forge, a file name that is not UTF-8 in an agent's folder** (it can only be planted: the forge never writes one):
  Go names it in its refusal with the raw bytes (`%q` shows `\xff`), the port with U+FFFD. Both refuse the agent.

- **The vault, where Go's own order is random** (vault 3): Go removes the notes that left the vault from the index in its
  map's random order (the index moves its last vector into each freed place, so the saved notes.vec differs between two
  Go runs when two or more notes left) and merges keyword and meaning hits of exactly equal rank in a random order; the
  port takes the notes' order for both. A note's bytes that are not UTF-8 are read as U+FFFD (one per byte, as the
  model is shown them by Go too), so `sarina vault-search` prints U+FFFD where Go prints the raw byte; a note's old bytes
  are kept as they are when Sarina appends to it.

- **encoding/asn1 prints a pointer** in one error, "tags don't match" for a field with an implicit tag
  (a certificate request's attributes: `tag:0xc000012345`): the address changes on every run, so the fixture holds
  `tag:0xADDR` and the port prints that.

- **"localhost" is dialled 127.0.0.1 first by gohttp, ::1 first by Go** (found 2026-11-16 by a council case with a member
  at `http://LOCALHOST:1/v1` and nothing listening): when neither answers, the error names the address tried first, so
  Go says `dial tcp [::1]:1` and the port `dial tcp 127.0.0.1:1`. With a server on either address both reach it; the
  council's differential no longer dials such a member (its status case still reads it as local).
- **Go 1.27's JSON is not v1's.** Go 1.27 builds with `GOEXPERIMENT=jsonv2` on, so `encoding/json` runs on the v2
  engine: a bad escape reads "invalid escape sequence `\x` in string" (v1 and Limbo's and Heimdall's ports: "invalid
  character 'x' in string escape code"), a number cut short "in numeric literal" without the place, the depth limit
  "exceeded max depth", the session reader's type error names `map[string]jsontext.Value`, and a number out of float64's
  range reads as 0 (not null) with the error while the rest is still read. `gojson.rs` follows Go 1.27; the siblings'
  ports may differ from their own Go builds in these texts (for their boards).
- **vecindex: two Go faults, fixed in Go too (2026-11-12), so Go and Rust agree.** `New(65536, ...)` passed Go's
  dimension check and never ended (its block loop appended blocks of size 0 until memory ran out; a damaged index file
  with that dimension did the same to `Load`): both refuse 65,536 as an unsupported dimension now. Go's `Load` allocated
  the slices for the file's vector count before reading (2^32 vectors passed its size check: about 52 GB); both check
  the count against the bytes the file still holds first, with the error the read would give (`EOF`, `unexpected EOF`).
  Both hit my PC through the first fixture writer (killed by the kernel's OOM killer, 2026-11-11 23:34); the fixture
  now records both cases, and Go's own tests (`TestDimension65536Refused`, `TestLoadCountBeyondFile`) run them bounded
  in time and allocation.
- **vecindex levels depend on the CPU.** Go's amd64 `math.Exp` has an FMA path and a plain one, which differ in the last
  bit now and then; the levels (not saved in the file) follow, so Go itself can search a moved index very slightly
  differently. The port takes Go's path on the same CPU (AVX and FMA), so the fixture holds on this PC and on CI.
- **Deep JSON.** Go reads 10,000 levels; a recursive Rust reader needed over 4 MB of stack for that (release), so the
  reader, the conversion to `any`, the writer and the drops of `Value` and `Any` are loops. `Any` therefore has its own
  `Drop` (parts are taken out with `into_object`/`into_array`/`into_string`). `Clone` is a loop too
  (`Any::map_leaves`), and so are the two walks a file's values go through when a session file is read and shown:
  the scrub of secrets (`runkit::scrub_any`) and Go's `fmt.Sprint` (`session::sprint`). A session file may hold
  free-form values (a `file_history` entry, a message's metadata, a context value) nested as deep as the reader
  allows, and a copy part by part of one 9,000 levels deep overflowed the 1 MiB stack of an HTTP connection's thread,
  which ends the whole process (Go shares the maps and its stacks grow). `==` and `Debug` are still recursive; the
  connection threads now reserve 8 MiB like the session threads. Tests copy, scrub, print and read 9,990 levels on
  small stacks (256 KiB; the session file on 1 MiB).

- **Go 1.27 reads a time in JSON loosely.** The v1 API on the v2 engine keeps `time.Parse(time.RFC3339, ...)`, not the
  strict RFC 3339 reading `Time.UnmarshalJSON` does since Go 1.20: a one-digit hour (`T1:00:00Z`), an offset up to
  `+24:60`, a comma before the fraction, and fraction digits past nine dropped are all accepted; the errors are
  `time.Parse`'s ("cannot parse \"z\" as \"Z07:00\"", "day out of range", "extra text: ..."). `gotime.rs` follows it.
  Heimdall's `gotime.rs` (where this one comes from) refuses `+24:00` and a one-digit hour and words its errors
  differently (for its board: it writes and reads the grants file Sarina reads).
- **analysiscache kept a value Go cannot write: fixed in Go and Rust (2026-11-12).** `Set` put the value in memory
  before encoding, so after a NaN or an infinity every later `Set` failed. Both now refuse such a value first
  ("analysiscache: value not stored: json: unsupported value: NaN") and the cache stays writable.
- **Normalize renames a server's own id.** Ids are made unique in order, and a generated `call_<i>` (or `call_<i>_<n>`)
  can take an id a later call brought itself, which is then renamed too (`call_1`, ``, `call_1_1` becomes `call_1`,
  `call_1_1`, `call_2`). Harmless (the ids only pair calls with results within the message); kept as Go does it.
- **Session ids that cannot name a file: fixed in Go and Rust (2026-11-12).** `Save` used to fail on an id with a
  slash only because Go's `CreateTemp` refused the pattern, and `MigrateDir` stopped at such a file on every run, after
  writing its backup. Now `CheckID` refuses an id with a slash or a NUL byte (or an empty one) before anything is written,
  and `MigrateDir` reports a file it cannot write in `Failed` ("<name>: why"), leaves it as it was, writes no backup for
  it and goes on with the rest (`sarina session-migrate` prints the failures and exits with an error). Kept as Go: a
  `.bak` that exists as a file or a folder means no new backup, and a session file that is a link is replaced by a
  regular file (the safer outcome). Not as Go since 2026-12-09: the backup is opened as a new file only (`O_EXCL`).
  Go asked with `Stat` and wrote with `WriteFile`, so a `.bak` that was a link to nothing counted as "no backup yet"
  and the write made the link's target with the session's bytes: a cloned workspace could ship such a link, aimed at
  a settings file in my home that did not exist yet. A session whose `.bak` is such a link is now reported in
  `Failed` and left as it was.
- **Texts that are not UTF-8 in profiles become U+FFFD when read.** Go keeps a profile's name, description, prompt and
  tools as the file's bytes; the port keeps strings, so a byte that is not UTF-8 is U+FFFD at once, which is what Go's
  JSON encoder writes when those texts reach the model. Error texts quote the original bytes as Go does.
- **The HTTP client (`gohttp`) is not all of Go's.** It speaks `http://` and, since the model transport, `https://`
  (rustls with ring, TLS 1.3 and 1.2; the system's authorities read from the files Go's crypto/x509 reads on Linux:
  `SSL_CERT_FILE` or Go's six bundle paths, then `SSL_CERT_DIR` or /etc/ssl/certs and /etc/pki/tls/certs, each file read
  to at most 16 MiB). Not as Go: redirects are not followed (Go follows them; an answer is then taken only from the
  configured address, and an API key never goes to another); no proxy is taken from `HTTPS_PROXY`/`HTTP_PROXY` (Go's
  default transport uses them for addresses other than loopback); no `Accept-Encoding: gzip` is sent, so a body with a
  `Content-Encoding` reads as an error (Go asks for gzip and unpacks it); one request per connection (`Connection:
  close`); a URL Go's `url.Parse` refuses (`http://[::1`) gives another error text. TLS refusals carry Go's words for an
  unknown authority and for a name or address the certificate does not hold (both compared); an expired certificate
  reads without Go's times, and other TLS failures as `tls: ` and rustls's text. Everything else Sarina's code can see was compared with Go's client on raw
  answers: statuses, informational 1xx answers skipped, framings (Go's chunked reader ported whole: CRLF checks, bare LF,
  the 4096-byte size line, the overhead limit, the trailer), odd heads, cut-short bodies, deadlines, cancels. For
  `Consult` these differences all end as "no verdict" (fail open), as an unusable answer does in Go.
- **embed's answer is bounded, in Go and Rust (2026-11-12).** Go read Ollama's answer without a limit, so a program
  answering on Ollama's port could make Sarina read without end. Both now read at most `MaxAnswerBytes` (64 MiB) and
  refuse a larger answer ("embedder answer is larger than 67108864 bytes; not read"). Sized from the largest plausible
  answer: Sarina embeds at most 32 texts at a time, and even 256 texts of a 4096-number model at 24 bytes a number in
  JSON is about 24 MiB, so a real answer never comes near it. The rule for the clients still to come (llm, limbo, mcp,
  helpers): every read from another process gets a bound, in both languages.
- **The ML helper's pipes are bounded and its failures reported reliably, in Go and Rust (2026-11-12).** Go read an
  answer line without a limit and kept all of the helper's error output for its whole life; both now read at most
  `MaxAnswerBytes` (64 MiB) a line (a longer one stops the helper) and keep the last 64 KiB of its error output. Go
  could also name a dying helper's reason before its error output was copied (a race: "helper exited: EOF" instead of
  the reason); both now wait (at most 2 s) for that output, and once the helper is gone every later call answers the
  same error.
- **Limbo's over-long answer has its own error, in Go and Rust (2026-11-12).** Go read 1 MiB and cut the rest, so a
  long answer read as "Limbo returned something that is not JSON"; both now say "Limbo's answer is larger than 1048576
  bytes; not read". The limbo tools and commands (`integration.go`) come with step 4's tools.
- **The model clients' answers are bounded with their own errors, in Go now (2026-11-12); the Rust llm port does the
  same (`llm/openai.rs`).** Go cut a non-streamed answer at 256 MiB silently (it then read as damaged JSON) and read a streamed answer
  without any bound, line or total. Now an answer past `maxResponseBytes` (256 MiB) is refused, streamed or not ("the
  model's answer is larger than ... bytes; not read"), and so is a streamed line past `maxStreamLine` (16 MiB); the
  model-description probe (`discover.go`) treats an answer past 4 MiB as none. The MCP client was already bounded (a
  line of at most `MaxLineBytes`, 2 KiB of stderr kept). Since 2026-12-09 the Rust clients hold less at once: an
  unstreamed answer is read to 16 MiB (`MAX_ANSWER_BYTES`; it is held whole and parsed whole, and a council asks up to
  eight members at a time), one streamed event's data lines together to 16 MiB, and a streamed answer's tool-call
  arguments together to 16 MiB ("the tool-call arguments in the model's streamed answer are longer than ... bytes; not
  read"); 256 MiB stays the bound of a stream's total. Comparing two answer values (`goany`) no longer recurses, like
  copying and dropping them, and a council member's thread has 8 MiB of stack, so an answer nested as deep as those
  bounds allow cannot end the process (`tests/model_answers.rs`).
- **The Anthropic client's errors never hold the API key, in Go and Rust (2026-11-12).** Go scrubbed the key from a
  transport error and an error status, but not from an error the server wrote in a 200 answer (`"type":"error"`, its
  message echoing the key) nor from the timeout's text (a base URL holding the key). Both now scrub every error text;
  Go's `TestAnthropicErrorsInAnswersScrubTheKey` failed before the fix, and the fixture checks every case.
- **The file tools: four faults fixed in Go and Rust (2026-11-12).** A refused `write_file` marked the file as hers before
  the "you have not read it" refusal, so the same write sent again replaced content never read (and a failed `edit_file`
  did the same); now a file counts as hers only once it is written (`TestRefusedWriteOrFailedEditDoesNotUnlockAnUnreadFile`
  failed before the fix). A line-range `read_file` held every line asked for (a range over a huge file, or one line of
  gigabytes) before the answer was cut: both gather at most 32 MiB (`maxRangeRead`) and skip earlier lines without keeping
  them, and every whole read (`read_file`, the file `write_file` replaces, `edit_file`, the read-back) stops at 32 MiB
  (`TestReadFileRangeIsBounded`). `write_file` onto a named pipe and `grep_search` given one waited for a writer forever;
  both refuse anything but a regular file now (`TestFifoIsNotOpenedByTheFileTools`).
- **`write_file` over a file read only in part (SAR-148, 2026-12-16).** Any `read_file` of a file let `write_file` replace
  all of it, in Go and in the port until then, so after a read of lines 1 to 10 the lines never shown were lost. The file
  state keeps the line ranges each read showed; replacing a file needs every line shown (one whole read, or ranges that
  together cover it), unless the file is hers or the new text keeps the old. The refusal names the lines not read
  (`tests/tool_checks.rs`, `a_read_of_part_of_a_file_does_not_unlock_an_overwrite`).
- **bash's timeout message names the time used, in Go and Rust (2026-11-12).** Without a configured timeout a command was
  killed after the default 30 s and reported as "timed out after 0s"; the default is applied before the call now
  (`bashTimeout`, `TestBashTimeoutIsTheOneNamed`).
- **A child's output pipes are read with poll(2), not by threads.** Go copies each pipe in a goroutine and stops waiting
  2 s after the shell exits (WaitDelay); the port reads both in one loop that also sees the shell's end, the timer and a
  cancel within 50 ms, and stops reading 2 s after the end in the same way (a job left in the background cannot hold
  the call: a unit test). The output buffer keeps the last 1 MiB once it passes 2 MiB, as Go's; where it cuts depends on
  how the pipe delivers the bytes, so output past 2 MiB can start at a slightly different place than Go's.
- **git_read: three faults fixed in Go and Rust (2026-11-12).** git's output was read without a bound (a huge diff was
  held whole) and so was the repository's config listing: both keep 1 MiB (`maxGitOutput`) and read and drop the rest,
  and a config listing past it counts as risky (a filter driver after a megabyte of harmless settings would otherwise go
  unseen). `diff` without a ref asked git for HEAD before the repository's settings were checked, with the whole
  unfiltered environment and no time limit; now the settings come first and rev-parse gets the filtered environment
  and the 20 s limit (`TestGitOutputIsBounded`, `TestGitReadChecksSettingsBeforeRunningGit`).
- **The to-do list and the plan stay in the workspace, in Go and Rust (2026-11-12).** `.port_sessions/` was joined to the
  workspace without being resolved, so a `.port_sessions` link planted in a workspace led `task_runtime.json` and
  `plan_runtime.json` out of it (read and written there). Both resolve the store as a file tool's write is now; a store
  outside reads as empty and is not written (`TestTaskStoreStaysInTheWorkspace` read and wrote the outside list before).
  The same pattern exists for the agent's memory (`memory/runtime.go`, `.port_sessions/memory/AGENT_MEMORY.md`) and the
  default session folder: to be looked at when those are ported.
- **The checks after a code change read their programs' output with a bound, in Go and Rust (2026-11-12).** A build or
  test run's output (and `go vet`'s, and the sandbox copy's) was collected whole; both keep the first and the last MiB
  (`maxCheckOutput`) with how many bytes were left out between them, since the localiser reads the first failure and the
  last assertion (`TestCheckOutputIsBounded`). The source files the localiser searches, the script the shell lint reads
  and `Cargo.toml` are read through the 32 MiB bound (a larger file is skipped). `sandboxStep`'s bubblewrap command line
  is a pure function now (`sandboxArgs`), so the fixture proves it without copying or running anything; behaviour
  unchanged.
- **A command that keeps writing ends at its timeout and on a cancel (2026-12-08).** Go copied a command's output on
  goroutines of their own, so its timer and a cancel never waited for the output. The port reads the pipes on the
  calling thread and read each until it was empty before looking at the clock: `yes`, or a script stuck in a print loop,
  held the call for ever (with `--stream` certainly), past its timeout and past a cancel. One look at the pipes now takes
  at most 256 KiB from each (`STEP_BUDGET`). Two bounds Go does not have came with it: a streamed line longer than
  64 KiB is handed on in pieces (Go gathers it whole), and one tool call leaves at most 4096 pieces or 1 MiB of live
  output in the run's events, then one note. A tool's result is the same in both. Since 2026-12-09 each piece reaches
  the live listener when the tool reports it, as in Go (the port had kept them until the tool ended, so the console
  showed a long command's output all at once); the run's events hold them in the same order as before. The listener
  runs inside the tool call then: if it panics, the call is reported as failed and the command's group is killed and
  reaped (`KillOnUnwind` in `tools/exec.rs`), not left running.
- **Background processes belong to a session (2026-12-08).** In Go, and in the port until now, every agent of a process
  shared one manager, a finished process stayed in it (with up to 2 MiB of output) for the life of the process, and only
  `sarina chat` stopped what still ran at its end. The port's service gives each pooled session a manager of its own and
  stops what the session started when it leaves the pool and when the service ends; the console has one, stopped when
  the conversation is cleared, when a run takes up another conversation, and when the console ends; a manager remembers
  the newest 16 finished processes, forgetting those already reported first. TaskOutput and TaskStop answer as Go's do (`bash.json`).
- **Nothing a session started outlives the service or the console (2026-12-09).** Go has no such end: a command in
  the foreground when the process ends is left running without a parent. The port's manager also counts the session's
  foreground commands and can be closed. A closed manager refuses every start, stops its background processes
  (SIGTERM to the group, SIGKILL two seconds later) and ends the foreground command in flight the same way, which the
  turn sees as an interrupted command. The service closes the manager of every session whose thread still runs when it
  ends, the sessions evicted a moment ago included, and waits for all of them, so a process that ignores SIGTERM gets
  its SIGKILL before the service is gone; the console closes its one manager. This comes after the grace the servers
  give the requests in flight (5 s and 3 s), so the end of either can take a few seconds longer than Go's.
  What is ended is the process group of each command, as with a timeout and TaskStop: a process that left that group
  (`setsid`, a daemon's double fork) is not reached and goes on, here as in Go. Each wait has a bound (2 s to SIGKILL,
  3 s for a killed background process to be gone, 5 s for the foreground commands), so the end never hangs on a
  process.
- **Every program Sarina starts begins with no signal blocked (2026-12-10), as Go's os/exec starts its children.**
  `sarina chat` and the council block SIGINT in every thread and take it in one; the service and the console block
  SIGINT and SIGTERM, the app host SIGINT, SIGTERM and SIGHUP; and std's spawn keeps the blocked mask in the child.
  Until this date every command, check, MCP server, helper and tier CLI started by the service, the console or the app
  host had SIGTERM blocked: the SIGTERM of TaskStop and of a session's or the process's end did nothing, so each such
  stop waited the 2 s grace and ended in SIGKILL with no chance to clean up, and a `kill PID` at a terminal was ignored
  (a timeout and a cancelled turn send SIGKILL at once, as Go's do). `tools::exec::command` makes every `Command`, and
  clears the mask in the child before it runs its program; a source test (`tests/one_command_constructor.rs`) fails on
  any other `Command::new` in the crate's non-test code, so a new call site cannot forget it (SAR-188).
- **The check after a change shows a named file's lines only where the file tools would read it (2026-12-08).** Go shows
  the lines "as it is now" of whatever file a failed check's output names: any absolute path, a path through `..`, a
  link out of the workspace, `.env`. The output is written by the project's code and by the file just changed (`bash -n`
  prints the line it cannot parse), so a one-line script read any file the account can. The port resolves the named path
  as read_file does (inside the workspace with links followed, the secret and private guards, a regular file) and shows
  nothing otherwise; a sandboxed step's paths are mapped from its copy back to the project first. For a file inside the
  workspace the answer is Go's (`checks.json`); the refusals are in `rust/sarina/tests/checks.rs`.
- **A check that ran out of time is not a failed check (2026-12-08).** Go answers `CHECK FAILED ... the check ran out of
  time (1m30s) ... Fix this before you answer` with `verify` "failed", so a slow build of correct code is answered with an
  order to fix it. The port answers `Check did not finish (<step>): it ran out of time after <the time allowed>` (or `it
  was stopped`), keeps what the step had printed, asks for no fix, and sets `verify` to "timeout", which the answer check
  reads as "not verified" (an earlier check that passed no longer vouches for the code). The same when the time runs out
  while a cargo project is being copied for its build, where Go answers `Check passed: the build`.
- **`verifyMode` reads neither SARINA_VERIFY_TESTS nor the access tier (2026-12-08).** Go reads both and neither can
  change its answer (since tests stopped leaving the sandbox, shell access alone decides the only place they were used).
  The port's function takes shell access, SARINA_SANDBOX_TESTS and whether bubblewrap exists; the fixture's 64 cases
  still vary the other two and still agree.
- **The sandboxed cargo check (2026-12-08).** Go's sandbox sets HOME to its temporary folder while cargo's folder is laid
  over the hidden real home, and copies only the folder of the nearest `[package]` manifest: cargo finds no registry and
  no settings, and a workspace member cannot be parsed, so `cargo check` fails on correct code. The port links each
  folder laid over the home (`.cargo`, `go`, `.local/lib`, and `.rustup`, which it adds to them) from the sandbox's home,
  copies a package's whole workspace and runs the step in the package's folder inside the copy (a folder the package
  names as its workspace only when that folder's manifest is a workspace's), leaves `.git`, `node_modules` and `target`
  at the top of a cargo project out of the copy, and answers `Check skipped` instead of `CHECK FAILED` when cargo itself
  says it cannot set the project up offline (its own `error:` lines, with no sign that anything was compiled or
  tested). With nothing to leave out, and for every project that is not cargo's, the copy is Go's `cp -a`. (What the
  sandbox holds of the home, and what the copy leaves out, changed again the day after: the next point.)
- **What the sandbox holds, and what a check may call passed (2026-12-09).** Four answers differ from Go's:
  - *The sandbox.* Go's began with the whole machine read-only (`--ro-bind / /`), hid `/tmp`, `/run` and the home, and
    laid all of `~/.cargo`, `~/go` and `~/.local/lib` back over the home. A project's build script or test runs there
    and the model reads what it prints, so a hostile project could print `~/.cargo/credentials.toml` (or a token in
    `~/.cargo/config.toml`, or a file on another drive) into the check's output. The port's sandbox starts empty and is
    given, where they exist: `/usr`, `/bin`, `/sbin`, `/lib`, `/lib32`, `/lib64`, `/libx32` and `/opt` read-only
    (and, at first, all of `/etc`: the next point); `/dev`, `/proc` and an empty `/tmp`; of the home `.cargo/registry`, `.cargo/git`, `.rustup` and
    `.local/lib` (laid over themselves: a write goes to memory) and `.cargo/bin` and `go/bin` (read-only), each linked
    from the sandbox's own home; the temporary folder with the copy (the step's home) and
    `~/.cache/sarina/sandbox-go`, both writable; everything else read-only. The environment is cleared and set as
    Go set it (`PATH` as this process has it, `HOME`, `TMPDIR`, `LANG`, the Go and cargo offline settings,
    `NO_COLOR`), and there is no network, as in Go. So cargo no longer reads `~/.cargo/config.toml` in the sandbox (a
    registry mirror or a linker named there does not apply; a build that needs one is answered `Check skipped` or
    fails as it would without the file), `~/go` is only its `bin` (Go's module cache in the sandbox was never there),
    and a tool installed under `/var`, `/srv` or another home is not found. `sandboxArgs` in `checks.json` holds the
    new command lines: its three cases changed by hand, with folders added to what "exists" in two of them so that
    each kind of bind is in one.
  - *A build that did not run did not pass.* When a cargo project could not be copied (the copy failed, the project
    is over 200 MiB, there is no temporary folder), Go answers `Check passed: the build. Tests were not run (...)` with
    `verify` "ok", though `cargo check` runs only in the sandbox and so never ran. The port answers `Check skipped:
    the project could not be put in a sandbox (...), so nothing was built: the change was not verified` and leaves
    `verify` "skipped". The words `Check passed` are now only said of steps that ran and ended with status 0. One
    `verifyRun` answer in `checks.json` changed by hand (`ws/rs/src/lib.rs` in the sandbox).
  - *The copy of a cargo project* leaves `.git`, `node_modules` and cargo's build output out at any depth, not only at
    the top (a fuzz crate's own `target` inside a workspace was copied, twice for every edit). Build output is a
    folder named `target` beside a `Cargo.toml`, or one holding cargo's `CACHEDIR.TAG`; any other `target` is code (a
    module `src/target/`) and is copied. A package that keeps source in a `target` folder beside its manifest is
    checked without it. What the size limit counts is now exactly what is copied; a file name that is not UTF-8 in a
    folder that is copied in part fails the copy (`Check skipped`) where the port copied everything before. Projects
    that are not cargo's are copied whole, as in Go.
  - *`codeWorksUnverified` reads the latest check of each file.* Go keeps a failure for the rest of the task (fail,
    fix, pass still forbids "it works") and lets one passed check vouch for every later change whose check was skipped.
    The port keeps, for each code file changed in the task, what its latest check said: all of them must have passed
    for "it works", a file whose latest check failed is named, and tests must have run in a latest check that passed
    for "tests pass". A `check_code` of a changed file counts as a check of it. One case of `claims.json` changed by
    hand: `failed then ok` now answers as `build ok` does (only "tests pass" is refused, since the check that passed
    ran no tests).

  Tests: `rust/sarina/tests/checks.rs` (the real bubblewrap with a made-up home that holds a made-up credential in
  every usual place and tokens in the environment: a project's test prints all it can read, and none of them comes
  back; the command line; the copy; each way a copy can fail), `agent::claims::tests`.
- **The sandbox after its second reading (2026-12-09).** Five more answers that are not Go's, each with its test in
  `rust/sarina/tests/checks.rs` or `agent::claims::tests`:
  - *`/etc` is not in the sandbox whole.* The folder names the machine (`hostname`, `machine-id`, `hosts`), its people
    (`passwd`), its disks and its networks, and holds other programs' settings that anyone may read; a project's test
    could print all of it into what the model reads. The sandbox gets, where they exist, `ld.so.cache`, `ld.so.conf`,
    `ld.so.conf.d`, `alternatives`, `ssl`, `ca-certificates`, `pki`, `crypto-policies`, `os-release`, `debian_version`,
    `mime.types`, `protocols`, `services` and `terminfo`, and four files of its own (written into `.sandbox-etc` of
    its temporary folder): a `passwd` and `group` with one user named `user`, a `hosts` with `localhost`, and an
    `nsswitch.conf` that looks names up in files only. The machine in it is named `sandbox` (`--hostname`), and the
    time zone is UTC (no `localtime`). A build that reads another file of `/etc` does not find it.
  - *PATH is not passed through whole.* Of this process's PATH the sandbox gets the folders that are in it (under the
    system's folders or the home's folders named above), cleaned, in their order; a folder that is not absolute would
    be looked up in the project's copy, where the project chooses what `cargo` is.
  - *A sandbox that could not be made is no failed check.* When bubblewrap cannot make the sandbox (no user
    namespaces, a bubblewrap before 0.11 that does not know `--overlay-src`, the step's program in a folder the
    sandbox does not hold) it prints its own line (`bwrap: ...`) first and ends with status 1; Go, and the port until
    now, answered `CHECK FAILED ... Fix this` for a change that was never checked. The port answers as it does when the
    copy fails: `Check skipped: the project could not be put in a sandbox (bubblewrap could not make the sandbox:
    ...)` for a build, `Check passed: the build. Tests were not run (...)` when only the tests were to run there, Go's
    `go vet` in place of `go test`. A project whose own program prints that line first and ends with 1 is told its
    check was skipped, never that it passed.
  - *What the file tools refuse to read is not copied.* A model that may not run shell commands still has its tests
    run in the sandbox, and a test it wrote could print the project's `.env` into the check's output, past the guard
    that keeps `read_file` from it. The copy of every project leaves out the files the secret guard refuses by name
    (and another name of one in the same folder) and the folders the owner keeps private (`SARINA_PRIVATE_DIRS`, the
    credential stores); a link to one is copied as a link and leads nowhere. A check that fails there says which were
    left out, since a test that needs one (a test certificate named `server.key`) fails without it. In a project that
    is not cargo's, what lies inside `.git`, `node_modules` and `target` is still copied whole.
  - *A code file without a checker* (`.ts`, `.c`, `.h`, `.cpp`, `.java`, `.lua`) cannot pass a check of its own, so
    `codeWorksUnverified` asks none of it: as in Go, "it works" then needs a check that passed in the task, and such a
    file changed alone leaves nothing checked. Only the files `verify_run` has a checker for are judged by their own
    latest check.

  `sandboxArgs` in `checks.json`: its three cases changed by hand again (`--hostname sandbox` in each; in the second,
  two parts of `/etc` and two of the sandbox's own files exist in place of `/etc`; in the third, PATH is given as
  `/x:/bin:rel::/h/go/bin:/h/.ssh` and comes out as `/bin:/h/go/bin`).
- **hasPyTests reads the folder, not a glob.** Go globs `<dir>/test_*.py`, so a folder whose name holds `*`, `?` or `[`
  is read as a pattern and its tests may be missed; the port lists the folder and matches the names. Same answer for
  every ordinary folder.
- **skills.json is read through the skill files' 4 MiB cap, in Go and Rust (2026-11-12)** (it was read whole). Not
  covered by the fixture: the 0.45 similarity below which a passage is not offered (no made-up passage scores between
  0.44 and 0.45).
- **The agent's memory stays in the workspace, in Go and Rust (2026-11-12).** `<workspace>/.port_sessions/memory/AGENT_MEMORY.md`
  was read without resolving links and put in front of the model every session, with no scan on reading: a workspace
  that planted it as a link to a private key (or the folder as a link) put that file's text into Sarina's prompt, and a
  write went through it. A named pipe there hung the session at its start, and a file that could not be read counted as
  empty, so the next `memory_add` replaced it. Now the agent file and the review queue are resolved inside the workspace
  on every use (never a secret or private file), only a regular file of at most 1 MiB is read, and a write over one that
  cannot be read is refused ("cannot use the stored memory, so nothing was changed"). `TestAgentMemoryStaysInTheWorkspace`
  saw the key's text in the prompt before the fix; `TestAgentMemoryFileMustBeRegularAndReadable` hung on the pipe.
- **The claude CLI's and nvidia-smi's output is bounded, in Go and Rust (2026-11-12).** The claude_cli tier kept the
  CLI's whole standard output and error output, and the GPU sampler read nvidia-smi's whole answer. Now at most 16 MiB of
  the CLI's answer is read (a larger one fails the hand-off: "claude CLI's output is larger than 16777216 bytes; not
  read"), only the 2,000-byte preview of its error output is kept, and nvidia-smi's answer is read to 64 KiB (more is no
  reading) (`TestCLIOutputIsBounded`, `TestNvidiaOutputIsBounded`).
- **Session files, notes and scratchpads stay in the workspace, in Go and Rust (2026-11-12).** The default session folder
  (`<workspace>/.port_sessions/agent`) and scratchpad root were joined to the workspace without being resolved: a
  `.port_sessions` link planted in a workspace made Sarina save the whole conversation, its notes and her scratchpads
  wherever it pointed, and made session_search read the .json files there. `tools.StateDir` (Rust `state_dir`) now
  resolves a state folder under the workspace's own .port_sessions as a file tool's write is resolved and refuses one that
  leads out; folders the operator chose elsewhere are used as given. The operator's own commands (`resume`,
  `session-search`, `memory-review`, `session-migrate`, `doctor`, `gui`) still take the default folder as it is: the
  operator runs them on a folder of their choosing (`TestSessionFilesStayInTheWorkspace`, `TestSessionSearchStaysInTheWorkspace`).
- **The console's backend probe is gohttp's** (`GET /api/backend`): a base URL whose `/models` redirects is not followed (Go's `http.DefaultClient` follows it), so the page reads "the model server returned HTTP 30x"; no proxy from the environment. As the tier probes and the model transport.
- **The tier router's HTTP probes are gohttp's.** A health probe or wake URL that redirects is not followed (Go follows
  it); a probe for a context already cancelled is not dialled (as Go). A wake URL Go's `url.Parse` refuses reads "bad
  wake URL: parse "...": invalid URL" (Go names the parse error). nvidia-smi is waited for at most 2 s after it ends
  (Go waits for its output without a limit).
- **The claude CLI hand-off's answer is not redacted.** The previews in the session record are, as in Go; the answer text
  is the turn's content as the CLI wrote it (kept as Go; the session redactor applies to tool output, not to answers).
- **The claude CLI is run with arguments it has (2026-12-09).** Go ran `claude -p PROMPT --output-format json --cwd DIR
  --bare`. The CLI has no `--cwd` (it answers "unknown option" and exits 1), so no hand-off could run, and `--bare` reads
  only an API key, never the CLI's own login, which is the only credential the hand-off's environment leaves. The
  arguments are now `-p --output-format json --safe-mode` (the task on standard input since 2026-12-29, see below), then `--add-dir` and the permission mode as before; the
  folder is the process's working directory, as it always was. `--safe-mode` keeps what I wanted from `--bare`: the
  workspace's CLAUDE.md, hooks, plugins, skills and MCP servers are not loaded, and the login works. The CLI's help says
  its permissions work as usual in that mode, so a permission rule in a settings file is still read: the hand-off is no
  safer against a workspace's own settings than `claude -p` in that folder is. A CLI too old to know the flag refuses to start with its own words, and nothing is run without it.
  Three things follow from the same fault. A failed hand-off says why: the first line of the CLI's error output, at most
  300 characters, follows "claude CLI exited N or returned no parseable JSON output". A hand-off the CLI never started
  (it could not be launched, it exited with an error before writing anything, or it answered `is_error` with no turn and
  no cost, as when it is not logged in) does not count against `max_escalations` and marks the tier unhealthy for the
  probe cache's time, where Go counted it and went on offering the tier. And the tier's health check runs `claude
  --version` (10 s at most, in the hand-off's environment) instead of only finding the file, so `sarina tiers` and the
  check-up show a CLI that does not run. `tests/tier_router.rs` holds the arguments and the environment's names against
  a stand-in, and with `SARINA_CLAUDE_HELP=1` reads the installed CLI's `--help` for every flag used.
- **The task reaches the claude CLI on standard input (2026-12-29).** Go passed it as an argument. One argument holds at
  most 128 KiB, so a longer task ended in "argument list too long", and the process list shows arguments to every
  account of the computer. It is now a file in memory that no other program finds by a name.
- **A hand-off that would not be made runs no health check (2026-12-29).** Go ran the CLI's check first and looked at the
  tier's triggers and its cap afterwards; the refusal's words are the same.
- **What the operator allowed or declined counts in that conversation only (2026-12-29).** Go kept the answer for as long
  as the program ran, so a yes for one conversation sent the next one off this computer unasked. `/tier up` typed before a
  conversation's first turn still counts for it. The hand-offs made are still counted together: a new conversation is no
  way round `max_escalations`.
- **An early overload is asked once more (2026-12-29, the Messages API's stream).** An `error` event of the kinds the API
  otherwise answers with a 5xx or a 429 (`overloaded_error`, `api_error`, `timeout_error`, `rate_limit_error`) that comes
  before any content is retried once, as such an answer is. Any other error, or one after content began, is not.
- **A streamed answer has at most 1,024 content blocks or tool calls (2026-12-29)**, and the events kept as they came
  (block starts, message deltas) together at most 16 MiB: 32 MiB of tiny ones held 316 MiB of memory.
- **No time limit for a whole streamed answer (decided 2026-12-29).** The timeout is for silence, so a server that sends a
  line now and then can keep a call open until its 256 MiB are used up. A limit in the client would cut a slow model on a
  small computer off in the middle of an honest answer. Someone is there to stop a chat, the console or a service call
  (Ctrl-C, Stop, hanging up), and the work nobody watches has its own end: reading new notes 30 minutes, the reflection
  over them 20, the review after a conversation 5. New work of that kind has to bring its own (`Ctx::with_deadline`).
- **A remote council member with `allow_data: []` is warned about as one with `"all"` is (2026-12-29)**: both hold nothing
  back.
- **An unknown `allow_data` class refuses the tiers file (2026-12-09).** Go dropped a class it did not know with a
  warning, and a list left with nothing restricted nothing: `["no_secret"]`, one letter short, sent secrets to a tier
  off this computer unredacted. Now `tiers.json` and `council.json` are refused with `unknown allow_data class "x"`,
  also beside `all`. An empty list still means "nothing restricted", and an absent one the tier's default.
- **A tier's client keeps the fallback models only where they exist (2026-12-09).** Go gave every `openai_compat` tier
  the base configuration's `fallback_models`, so a tier on another server asked that server for models only the first
  one has, and a hand-off ended in its 404. Only the first tier keeps them, and only on the base configuration's own
  server (or with no `base_url` of its own), without the tier's own model.
- **The grant gate is asked about the session (2026-12-09).** Go passed no session id to `EscalationAllowed` and
  `RequestGrant`, so an approval I gave for one session (`session_id` in `grants.json`) matched nothing and Heimdall's
  request named no session. The router now holds the running session's id (`begin_turn`): an approval for a session is
  good for that session only, one without a session for any, as Heimdall's `docs/GRANTS.md` says; a router that does not
  know its session matches only the latter. A request already filed is filed again when the session changes.
- **The Anthropic client streams (2026-12-09).** Go sent every Messages request unstreamed under the whole-call timer
  and replayed the answer as events, so a long answer from the Claude tier (more than `timeout_seconds` to write) always
  timed out, however fast it came. A chat that streams now sends `"stream": true` and reads the API's server-sent
  events (text, thinking, tool calls with their arguments in fragments, usage, the stop reason, an `error` event as the
  server's error), the timer reset by every line as in the OpenAI client; a stream that ends before its stop reason is
  "unexpected EOF". A server that answers a streamed request with one JSON object is read as before and replayed. An
  unstreamed request is allowed a second more per 40 tokens of `max_tokens`, as the OpenAI client always was (Go's
  Anthropic client did not extend the timer; `per_40_tokens` is 0 in the Go fixture's scenarios).
- **The review queue: an unusable file is kept, the file is bounded, and its writers take a lock (2026-12-09).** Go
  read a queue file it could not use as an empty queue, so the next review wrote over it, and it never removed an
  entry: the file grew until it passed the 1 MiB it is read at, and from then on every review replaced it in silence.
  Now a file that is not a queue (not JSON, not an object, not a regular file, over the bound) is an error for
  `memory-review-list` (exit 1), approve and reject ("cannot use the review queue, so nothing was changed: ..."), and
  for the console's memory page (`pending_review_error`); the next review moves it to
  `pending_review.json.unreadable-N`, starts a new queue and says so in its result line (a file the system would not
  show, for want of permission or after an error of the disk, may be a good queue: it stays where it is and the
  review fails with "cannot use the review queue, so nothing was changed"). The file never passes the
  bound: when it would, the oldest entries go, those decided or blocked before those still waiting (the result line
  says how many waiting ones went), and a proposal's rationale is cut to 500 characters and a content or old text
  longer than a memory entry may be is queued as blocked, cut. Reading, changing and writing the queue happens under
  a lock on its folder, so a review that ends in one process while another approves loses neither. Kept as Go: no
  file or an empty one is an empty queue, and of two entries with the same id only the first can be approved or
  rejected (ids are 12 random hex digits). The fixture's `damaged` and `notobject` queue cases hold the new answers.
- **The git snapshot and the guidance files are read with a bound, in Go and Rust (2026-11-12).** Each git command of the
  snapshot a session starts with was read whole (a status of millions of changed files, of which 2,000 characters are
  kept), and a workspace's CLAUDE.md (and the other guidance files) was read whole into memory: a sparse file of
  gigabytes costs nothing on disk. Both read the first MiB now (`maxSnapshotOutput`, `maxGuidanceBytes`;
  `TestGitSnapshotOutputIsBounded`, `TestGuidanceFileIsReadWithABound`, both failing on the old code). A guidance file
  whose first MiB is all spaces now reads as empty (before: its text after them).
- **The answer checks' `\p{L}` and `\p{N}` are the regex crate's tables** (Unicode 16) where Go has its own; a letter
  added in a later Unicode version could count as a word in one and not the other (`inventedHistory`'s words of four
  letters or more). A lessons rule cut at 300 bytes inside a character keeps the bad bytes in Go and has U+FFFD here: the
  same once written to JSON (the model's request, the session file). `secretValues` sorts values of the same length
  stably (Go's sort is stable only up to twelve values), and `toolTexts` walks an object in key order (Go: random); the
  fixture accepts any answer Go gave.
- **The agent loop: what differs from Go's.** A streamed `usage` event holds the usage as Go's JSON writes the struct (its
  fields in the struct's order: the text is kept as written, `Any::Num`). The tier tracker's events reach the run's list
  after the model call they happened in, and before the next streamed piece (Go appends them as they happen: the same
  order unless an escalation and a streamed reply interleave). The `agent` tool's handler hands the checked call to the
  loop, which runs the child (a handler cannot reach the agent that runs it); the registry's checks come first, as in
  Go. A run returns its result and its error separately (Go: both from one call). The
  reactive retry's halved tail (1 or 2 messages kept) is not told apart by the fixture (the one mutation it missed).
  Go's loop switched the workspace when a tool's result carried `cwd_update`; no tool here produces it (Go's only one
  was a test's), so the loop does not act on it.
- **A tool call without an id runs on every turn (2026-12-09).** A backend whose template does not parse tool calls
  writes them in the text (`<tool_call>`, `<|python_tag|>`, bare JSON), and such a call has no id; nor has the old
  `function_call` form, nor a call a server sends with `""`. `Normalize` numbers these within their message (`call_0`),
  and the loop's guard against a replayed id is keyed by id for the whole run, so in Go, and in the port until now, the
  second turn's `call_0` was answered "this tool call id was already executed earlier in this run" and not run: on such
  a backend only the first tool turn of a task ever did anything. The port marks an id the client made
  (`ToolCall::synthesized_id`; `function_call` reaches `normalize` with no id) and gives such a call an id of its own
  before the assistant message is built: `call_s<N>_<i>`, N the session's turn (it goes on counting over a resume) and
  i the call's place in its message, with a suffix if a call of the run or the message already has that id. In
  `agentrun.json` the second of two calls a message gave the same id is `call_s1_1` now (Go: `call_1`), and
  `openai.json`'s `function_call` answer has no id before `normalize`. `tests/agent_loop.rs` runs each form on two
  turns and over a resume.
- **An id the backend sends for another call is no call sent again (2026-12-09).** The guard is for a server that
  sends a call it sent before once more, and Go took any id the run had answered for that. A backend that numbers its
  calls within each answer (`call_0` on every turn) had every call after the first refused, as the calls without an id
  had. An id the run has answered is refused now only when it comes with the same tool and the same arguments; with
  another tool or other arguments it is a new call, named as a call without an id is, and so is an id a call of an
  earlier prompt of the session had. Once a backend has shown this, its ids say nothing for the rest of the run, and a
  call that looks like an earlier one (the same file read again after a change) runs too. What stays: on such a
  backend the first call that repeats an earlier one exactly, before any id was seen with another call, is refused
  once as a call sent again; the two cannot be told apart. A call refused as sent again is stored under an id of its
  own (`call_s<N>_<i>`, as above; 2026-12-10): with the backend's id kept, the transcript held one id for two calls,
  which a backend that wants every id once refuses on the next request.
- **`max_model_calls` is how many requests are made (2026-12-09).** Go counted a model call after its answer and
  stopped once the count was past the limit: with 4 allowed, a fifth request was made and its answer thrown away
  ("5 used, limit 4"), and a helper given what was left, even nothing, made one more again. The port asks before
  every request (a turn of the loop, a notes update, a summary) and makes none once the session and its helpers have
  used the limit: the run ends with `model-call budget reached: 4 used, limit 4` (Go's text said "exceeded" for a
  count past the limit, which no longer happens), a notes update is left out, a summary falls back to the one made
  without the model. An answer that a check would send back when no call is left for the second try leaves as the
  last turn's does, with what an answer may not carry taken out on the way. A request that was refused (an error status)
  or reached nobody is not a model call, as in Go; one that a model may have had is, though no answer came (next
  entry). The other budgets are checked as before, except `max_session_turns` (below).
- **A request that timed out is a model call (2026-12-31, SAR-170).** A server can go on with a request after the client
  gave up, and bill it. So a request that was sent whole and not answered counts as one of `max_model_calls`: the time
  ran out, the connection ended, the run was cancelled, an answer broke off or could not be read, or a server in between said so itself (status
  408, 504 or 524); a compute tier's command that started and failed too. Its usage is an estimate: what was sent, a token
  for every four characters. What the model wrote meanwhile cannot be known and is not counted for the session's own
  requests; for a council member the longest answer it was allowed is (below). The client's retry and the change to
  another model or tier after such a request are made only while a call is left, and so is the one retry after a prompt that was too long. A connection that was never made, a
  request that was not sent whole and any other error status count as nothing. Proved by `tests/agent_loop.rs`
  (`a_request_that_was_sent_and_not_answered_is_a_model_call`); 11 recordings of the three differentials in which a request
  ends so are regenerated from sarina-rs: their `model_calls` and input tokens, nothing else.
- **`max_session_turns` is how many turns a session has (2026-12-10).** Go checked it after a turn and stopped once
  the count was past the limit, so a session got one turn more than allowed. The port asks before each turn and
  begins none once the session's turns (its earlier prompts' with this run's) are at the limit: the run ends with
  `session-turn budget reached: 2 used, limit 2`, after the last allowed turn's tool calls have run, and a resumed
  session already at its limit makes no request. A notes update or a summary is no turn and is not refused by it. The
  CLI differential's `chat max session turns` is regenerated from sarina-rs (`changed`).
- **Token sums stop at the ends of the range (2026-12-10).** Go's `Usage.Add` and `Total` wrap like any int, so a
  run's tokens past the top turned negative, under every token budget. The port's sums stop at the top (and at the
  bottom). `llmtypes.json`'s six cases of numbers past the range changed by hand: a sum of two smallest integers is the
  smallest, not 0 (and such a usage is no longer "zero").
- **A count of tokens is never below zero (2026-12-28, SAR-184).** Go's conversion made the smallest integer of a count past
  the range (1e21), and took a negative one as it was: a backend stayed under every token budget with either. In a usage
  object (`usage_from_provider`, a session file's too) a count below zero is none now, and one past the range is the most
  there can be. `llmtypes.json` keeps Go's answers; `parity_llmtypes.rs` holds the port to this rule where Go's have a count
  below zero, and `parity_session.rs` where a session's counts differ by it; the number of both is fixed. `fleet-usage`'s
  sums stop at the top too: 17 of its recordings had a negative total and are regenerated.
- **A whole answer has no marker character (2026-12-28, SAR-180).** The stream leaves out the model's U+001E since SAR-164,
  so that the draft-withdrawn marker is only ever the core's. A run's final output (`chat` without `--stream`, the app host, the
  service, `--json`) leaves it out too. The saved conversation keeps the reply as it came.
- **A session file's counts cannot wrap (2026-12-09).** `turns`, `tool_calls` and `budget_state.model_calls` come
  from a file. At the top of the range the next turn's number (`base + turn`) stopped a debug build and wrapped below
  zero in a release one, which put the session under every budget; and a count at the top, written back as the number
  it is, is past the range to the file's reader, for which Go's conversion gives the smallest integer. The loop adds
  to these counts without wrapping, takes the smallest integer for the top and any other count below zero for none,
  as it does for a helper's. The reader itself is as Go's (`session.json` holds its answers for such numbers).
- **A helper's calls count against the budgets of the session that started it (2026-12-09).** Go carried only a
  helper's tokens back, and `childBudget` gave each helper what was left of `max_model_calls` and `max_tool_calls` by
  the session's own counters: every helper got nearly the whole remainder again, and a run made several times the
  model calls it was allowed without ever saying so. The port adds what the helpers spent to the session's own counts
  where the budgets are checked and where a helper's allowance is worked out. The numbers a session reports as its
  own (`tool_calls`, `budget_state`) are as before; a delegation's entry in `file_history` now holds the helper's
  `child_model_calls` and `child_tool_calls`, which a resumed session adds up again (a count below zero is none).
- **council_ask's tokens are the session's (2026-12-31, SAR-170).** The members' tokens were only in the tool's text, so a
  council could go past `max_total_tokens` or `max_total_cost_usd` without the run knowing. They are now added to the
  session's usage and cost (its file's too), and a run they take past a budget ends there, before another request. Before
  a member is asked, its question (estimated) and the longest answer it may give (`max_tokens`) must fit in what every
  token budget and the cost budget have left, beside the members already asked; else it is not asked and the answer
  says why. A member asked that did not answer in time is counted with that longest answer, and is not tried again. The
  cost is worked out with the session's own prices, or with the member's where it has some (next entry). Under
  `max_total_cost_usd` an online member is not asked at all while there is no price for what goes in or what comes out.
  `sarina council` has no session and no such budget. Proved by
  `tests/agent_loop.rs` (`a_councils_tokens_count_against_the_sessions_token_budget`,
  `a_remote_member_is_asked_only_under_a_cost_budget_that_can_count_it`).
- **A council member may have prices of its own (2026-12-31, SAR-268).** Every member was counted with the session's
  prices, so a dearer online one was counted too low under `max_total_cost_usd`. `pricing` in `council.json`
  (docs/CONTRACTS.md "The council file") is used for that member's tokens, in the session's cost and before it is asked. The
  part of the usage that was priced so is kept in the session's file (`plugin_state.priced_apart`), since a resumed run
  works its cost out again from the usage. A file without `pricing` changes nothing, and no recording changed. Proved by
  `tests/agent_loop.rs` (`a_member_with_prices_of_its_own_is_counted_with_them`) and `src/council.rs`.
- **council_ask's requests are model calls of the session (2026-12-10).** Go's `max_model_calls` counted only the
  session's own requests and its helpers': a council asked from a chat sent one request to each member and one for the
  comparison, none of them counted, so a run held to N requests could make many more. The port gives each tool call
  what is left of the budget: the council asks a member, and has the answers compared, only while a request is left
  (one that is not asked says `the session's model-call budget is used up`), and the requests it made are added to the
  session's own count (`budget_state.model_calls`, a resumed session's too). A member's request that was refused is not
  counted, as one of the session's own is not. With four allowed, a chat that asks a council of three
  ends with `model-call budget reached: 4 used, limit 4` after the members answer, without the comparison and without
  a second turn. Left out on purpose: the memory review when an interactive conversation ends (`sarina chat` without
  `--no-auto-memory-review`) asks the model once more after the run, and that request is not one of the budget's.
  `sarina council` is not a session and has no such budget. Proved by `tests/agent_loop.rs`
  (`a_councils_requests_count_against_the_sessions_budget`); the CLI differential's cases "council_ask local",
  "council_ask remote approved", "council_ask remote declined" and "council_ask at the limit" are recorded from
  sarina-rs, their session file's `budget_state.model_calls` now holding the council's requests.
- **The file-claim check knows a file a shell command or forge_write wrote (2026-12-09).** `unbackedFileClaim`
  counted only the file tools' changes, so "I saved the list to services.txt" after `systemctl list-units >
  services.txt` was sent back as untrue, on the run's one claim check. For the shell the port asks the file system,
  not the command: a claim stands when a shell command of the task ended with status 0 and the file named is a
  regular file that changed since the task began (`agent::claims::changed_since`: the inode's change time, which no
  program can set and which `cp -p` and `mv` move too; counted from 50 ms before the task began for the kernel's
  clock, by the whole second on a file system that keeps no finer time). So a file `cp`, `mv`, `sed -i` or a script
  wrote backs a claim, and a redirection in a part of the command that never ran (`true || ls > x`) backs none,
  whether `x` is missing or is there as it was. The command's text only says where to look: the file is asked for as
  the answer wrote it (with its folders, `~/` too) and, by its name alone, at the redirection targets and `tee`
  operands the commands show (`tools::destructive::write_targets`) and in the folders they went to with `cd` or
  `pushd`; at most 64 paths a check. A command's result is "ok" whatever its status, so the status is asked for: a
  command that failed backs nothing, nor does one sent to the background. What the check cannot see: a file named
  without its folder that a script wrote somewhere below the workspace, and a file another program changed while the
  task ran (it counts as the command's). The files forge_write reports count too: its result carries
  `changed_paths`, and the session's history keeps them in an entry of kind `files_written`. `taskInsteadOfFile`
  asked for a planning tool named `plan_write`, which no tool is called; the port asks for `update_plan`.
- **grep_search's patterns are read by `goregexp`** (the whole of Go's syntax since 2026-12-09). Go's regexp syntax is
  translated to the regex crate's with Go's meaning (matching stays linear in the text; no other engine and no new
  crate, only the regex crate's script tables turned on). Until 2026-12-09 `goregexp` translated what the Go code's own
  patterns use and refused the rest by name, so `grep_search` answered "invalid pattern" to patterns the Go build ran:
  `^[[:space:]]*fn main`, `\x1b\[`, `fn main\(\) {`. A small model then gives up or reaches for `bash`, which a low
  access tier does not have. `goregexp::translate` now reads a pattern the way Go's parser does and writes out what the
  regex crate would read differently:

  | In the pattern | Read as |
  | --- | --- |
  | `[[:alpha:]]`, `[[:^alpha:]]` (the fourteen POSIX classes) | Go's ASCII sets; `[[:space:]]` has the vertical tab, `\s` has not |
  | `\d \w \s` and `\D \W \S`, also in a class (`[\S\d]`, `[\w-.]`) | ASCII, as before; `\b` and `\B` the ASCII word boundary |
  | `(?P<name>...)`, `(?<name>...)` | a capturing group, counted as in Go; the name is not kept (Go takes a name with a digit first, and a name twice) |
  | `\x41`, `\x{10FFFF}`, octal `\101` (`\0` to `\777`) | the character |
  | `\Q...\E` | its text, to `\E` or the pattern's end |
  | `\pL`, `\p{Greek}`, `\PN`, `\p{^Lu}`, `\p{Letter}`, `\p{Any}` | a general category or a script, names compared as Go 1.25 and later compare them (case, spaces, `_` and `-` do not count) |
  | `(?i)`, `(?s)`, `(?m)`, `(?U)`, `(?i-s:...)`, `(?i-i)` | the same four flags; a flag's last word wins |
  | `\A`, `\z`, `^`, `$`, `.` | the same in both: `$` without `(?m)` is the text's end only, `.` stops at a line feed without `(?s)` |
  | a `{` that opens no repetition (`a{,3}`, `a{02}`, `fn main() {`) | the character |
  | a class's content (`[a&&b]`, `[[a]]`, `[]a]`, `[a-]`) | Go's reading: every character written as its code point, so the regex crate's set operations and nested classes are never met |

  Refused, each with one line that says why (`invalid pattern: \1 is a backreference, which RE2 does not have (the
  character is \x01)`), because Go refuses it or because the regex crate would read it with another meaning: `\C` (one
  byte: Go 1.27's parser refuses it too, and a line is matched as text), backreferences, lookahead and lookbehind,
  `(?x)` and any flag but Go's four, `\Z \G \K \h \R \X \e \cA \N \u0041`, a POSIX class that is none (`[[:foo:]]`,
  which the regex crate reads as a class of the characters `:fo`), a Perl or Unicode class as an end of a range, a range
  written backwards, a Unicode property that is neither a category nor a script (`\p{Alphabetic}`, `\p{gc=L}`, and a
  script's four-letter code, `\p{Grek}`, which the regex crate has and Go has not; a script is taken from a table of
  the names Go 1.27 has), a repetition of a repetition (`a**`, `a{2}{3}`, `a*??`: the regex crate would read it) and a
  count over 1,000 (`a{1001}`). A piece of the pattern shown in such a line has its control characters written as
  escapes, so the line stays one line.

  What still differs from Go, on purpose; none of it reads a pattern Go accepts with another meaning:
  - Go reads flags that stand before a repetition (`a(?i)*`) as nothing; the regex crate refuses them. Go reads what
    writes nothing (`\Q\E`, `(?)`) between two repetitions as the repetition of the repetition (`a*\Q\E?`); it is
    refused here, where the two would touch and read as one lazy repetition.
  - Go lets groups nest 1,000 deep; the regex crate 250.
  - Go also refuses counts that multiply to more than 1,000 through groups (`((a{100}){10}){2}`); such a pattern is
    read here, within the bound on the compiled size (4 MiB, as before; the translation is one pass and at most a few
    times the pattern's length). What compiles to more than the bound is refused here and not by Go (`\pL{1000}`),
    and so is a pattern of more than 64 KiB, which the regex crate's parser would take hundreds of megabytes to read.
  - The regex crate carries Unicode 16 and Go 1.27 Unicode 17, so a code point assigned since is `Cn` here and a script
    new in Unicode 17 is refused by name.
  - Go 1.27 finds U+FFFD with a surrogate behind `^` or `\A` (`^[\x{D800}]`) and nothing with `\x{D800}` elsewhere;
    here a surrogate never matches.
  - The error after "invalid pattern: " is this module's or the regex crate's (its reason alone, on one line), not
    Go's ("error parsing regexp: missing closing ): `(`"); the fixture checks only that such a pattern is refused.

  Every fixed pattern of the port goes through the same translation, so nothing a recording or a fixture depends on may
  change with it. The proof is Go itself: Go 1.27.4's `regexp` (the referee's version) was asked for
  `FindAllStringIndex` of each pattern on each text, and `goregexp::compile` and the translator it replaces were
  compared with it. Every pattern compiled while the port's tests run (529, written out or put together, this module's
  own cases among them) and every string in the sources that use a pattern, on some 60 texts each: no pattern of the
  port that was accepted is refused or finds something else. More than 200,000 patterns made at random from every
  construct above and from the port's own patterns with characters changed: a pattern the old translator accepted finds
  the same, except where the old one differed from Go (`a{02}`, `[+--]`) or accepted what Go refuses; the new one
  differs from Go only in the ways listed. `goregexp::tests` keeps 175 patterns on 201 texts with Go's answers
  (`each_construct_finds_what_go_finds`), 105 refusals with their reasons, the differences above, the group numbering,
  the table of scripts, what the translation looks like and its bounds; `tests/tool_checks.rs` runs `grep_search` with
  such patterns on a file (`[[:space:]]+fn` finds a tab-indented line). To take Go's answers again: a program of a few
  lines that reads patterns and texts, calls `regexp.Compile` and `FindAllStringIndex`, and prints the error or the
  indexes. Only what grep finds could ever differ, never what it may read.

- **Map order.** Go walks the pipelines of a command line (`CheckDestructive`) and an object's properties
  (`ValidateArgs`) in map order, which is random: when two pipelines are refused for different reasons, or two properties
  are wrong, Go names either one. The port names the first (source order; sorted property names). The fixture runs such
  lines 400 times and accepts any reason Go gave. Whether something is refused never depends on the order.
- **An MCP server's own requests are answered at most eight at a time, in Go and Rust (2026-11-12).** Go wrote each
  answer from a goroutine of its own, so a server that sent requests without reading its input made the client start
  goroutines without bound (5,000 requests: 5,001 goroutines, measured); both now keep at most `maxReplies` (8) answers in
  flight and drop the rest (`TestFloodOfServerRequestsIsBounded`; the fixture's flood scenario). Both also wait (at most
  2 s) for a dying server's stderr before naming it, as `go/helpers` does (a race there was seen; here it could not be
  made to fail on my PC, `TestDyingServerReasonIsNotLost` guards it).
- **The MCP client passes the child an environment as names and values.** Go hands `execve` the list as it is; the port
  sets each `NAME=value` entry, so an entry without `=` or with an empty name is left out, and of two entries with the
  same name the last wins (C's getenv finds the first). The environment Sarina builds has neither.
- **Discovery's model_info in map order.** Go walks `/api/show`'s `model_info` in random order and takes the first key
  ending in `.context_length` with a plausible number; the port takes the first in sorted order. Only a server naming two
  different plausible windows there could tell (none does); the fixture avoids that case.
- **`sarina-rs` writes a ported command's output as Go does, nearly.** Each line goes out as it is printed; a usage
  error's text is written when the command returns (Go writes it during the parse): the same bytes on each stream, only
  the interleaving of stdout and stderr on one terminal can differ. A write to a closed stdout or stderr ends sarina-rs
  by SIGPIPE, as Go's runtime ends the Go build, even when the caller started it with SIGPIPE ignored (Go does that
  too, for fds 1 and 2; the differential checks both). An environment value that is not UTF-8 reads as U+FFFD
  replacements in a ported command (Go keeps the bytes); none of the variables these commands read holds such bytes.
- **`doctor`'s HTTP requests are gohttp's.** A model server whose `/models` redirects, or a Heimdall whose `/healthz`
  does, is not followed (Go follows it, so Go reports the status at the end of the redirects, sarina-rs the 30x); no proxy
  from the environment. As the tier probes and the console's backend probe. Every other answer, and every request,
  is Go's (the differential's doctor cases).
- **Ctrl-C.** Go's `cli.Main` takes SIGINT for every command, so a Ctrl-C does nothing to a command that does not watch for
  it (limbo-validate waiting on a guest for up to 20 minutes, a session-search over many files); the moved commands in
  sarina-rs keep the default action and end. chat, resume and skill run take it as Go's do (a thread waits for the signal:
  it cancels a running turn, else it reaches whoever waits for input; the differential's Ctrl-C cases).
- **limbo-validate with a huge `--timeout`.** Go's deadline is `time.Duration(timeout+300) * time.Second`, which wraps
  for a timeout past about 9.2e9 s (a deadline already past, so a run still running is "did not finish in time"); the
  port wraps the same way. Before 2026-11-12 the port added in plain i64 (a panic in a debug build).
- **Found on the way** (not Sarina's): Limbo's port of the flag package (`rust/limbo/src/cli/flags.rs`, where `goflag.rs`
  comes from) kept a bool flag's old value after an invalid one (`-w=x`); Go stores false before it reports the error.
  Harmless there (the command stops on the error); fixed here.
- **The service's HTTP server** (`gohttpd.rs`, Go's `net/http` server). The head's 1 MiB + 4 KiB limit counts the head's
  own bytes where Go counts what its 4 KiB reads took from the socket, so the two may differ within 4 KiB of the limit
  (both answer 431 well past it); a trailer after a chunked body must already be buffered with the last chunk (Go waits
  for it within its buffer, the same in practice); at most 256 connections are served at once (a thread each;
  Go has no limit). With every place taken, one connection that is in no request is closed for the new one: first one
  whose answer is written and that only waits Go's half second before it closes, then the one that has waited longest
  for its next request (an idle keep-alive connection), then the one that has taken longest over a request's head
  (nothing sent yet, or a head begun and not ended). So a local client cannot shut every other caller out with 256
  idle connections renewed every 120 s, with 256 silent ones renewed every 15 s, or with requests whose broken body
  ends in the wait before the close. A connection that waits for its request's body (the head announced one, the
  handler reads it or what is left is drained after the answer) is taken with those that have not ended a head, by how
  long it has waited, so 256 heads whose bodies never come do not hold every place for the 30 s the service gives a
  body (2026-12-10). A connection is listed from its accept, before its thread runs, so one whose thread has yet to
  start makes room like any other; the thread then finds it closed and ends. A connection closed this way serves
  nothing its thread may have read in that moment, so no request runs without its answer: the client finds the
  connection closed, as after the idle timeout, and asks again. A connection in a request (its head and body read,
  its answer not yet written) is never closed for another; with one in every place the new connection is closed at
  once. A connection is one descriptor (its reader, the handler's hang-up
  watch and the shutdown's list share it), so 256 connections stay far below the usual limit of 1024 descriptors, where
  Go lifts the process's limit instead (a lifted limit would be inherited by every tool Sarina starts); a failed accept
  is tried again after Go's pause (5 ms doubling to 1 s), and a handler's panic closes its connection and gives its
  place back, as Go's recover does. A chunk-size line is read within Go's 4096 bytes (`readChunkLine`): the bytes of a
  line that never ends are not gathered. Each pooled session's agent runs on a thread of its own (8 MiB of stack
  reserved, used as needed); nothing of it shows on the wire.
- **The body of a request refused for its `Expect` header is not read** (`gohttpd.rs`). Go answers 417 and then drains
  up to 256 KiB of the body with no deadline, since no handler ran to set one; with a thread per connection and 256 of
  them, 256 stalled bodies would have held the service for as long as a client cared to. The 417 is written, the
  writing side closed and the connection dropped after Go's 500 ms (so a body already sent does not turn the answer
  into a reset): the same bytes on the wire.
- **What a handler left unread of a body** (`gohttpd.rs`, `Body::close`) is read up to Go's 256 KiB and one byte more
  (`io.CopyN` of `maxPostHandlerReadBytes + 1`): a chunked body with exactly 256 KiB left ends within that and the
  connection is kept, one byte more closes it. Before 2026-12-09 the port stopped at 256 KiB without looking for the
  end and closed the connection Go keeps. A body of a declared length with 256 KiB or more left closes it in both
  (Go's check before the answer).
- **An answer must be taken within 30 s** (`gohttpd.rs`, `Settings::write_timeout`). Go's service sets no
  `WriteTimeout`: a client that sends requests one after the other and never reads fills the socket's buffers with
  answers, and the write that waits for room waits for good. That needs no token (`/healthz`, a 401), and here each
  such connection would hold one of the 256 threads. One write of an answer (the whole of an answer written in one
  piece, or one piece of a streamed one) gives up after 30 s and the connection closes; a client that reads sees no
  difference.
- **`sarina service --host` takes a loopback address only** (`cli/servicecmd.rs`). Go allowed any address once a token
  was set, but its guard (and the port's) answers only a request whose `Host` is a loopback name, so such a listener
  could answer no one; docs/CONTRACTS.md says loopback only. Any other host is refused at start, with a token or
  without one ("can't listen on HOST. The service is only available on your own computer ..."), the flag's help says
  so, and the banner's warning about a listener beyond loopback is gone with the case. No name is looked up (only
  `localhost` and a loopback address pass, however another host is spelled), and the one function that binds for the
  service and the console (`cli/servicecmd.rs`, `listen`) refuses an address that is not loopback by itself, whatever
  its caller checked. The service differential asks
  both ways ("non-loopback without a token", "non-loopback with a token"): asked with a token, Go listened on every
  address, answered 403 to a request whose `Host` was the address a caller from beyond would use and 200 to a loopback
  `Host`; sarina-rs's recording is the refusal, and nothing listens.
- **The service's own API key stays with the service's own backend** (`service.rs`). Go started a session from the
  operator's `base_url` and `api_key` and replaced each only when the caller sent it, so a caller that named another
  `base_url` and no key had the operator's key sent to the address it chose (in the chat's requests and the
  context-window probes), though the service removes that key from everything it answers. Such a session now has the
  key the caller sent, or none. A caller that sends the operator's key itself may: it holds it.
- **Go 1.27.4 against 1.27.3.** A body past the 8 MiB limit is answered with `Connection: close` after the length in Go
  1.27.4 (CI's Go), where 1.27.3 (this PC's, 2026-11-12) put it first, into the handler's own header. The port writes
  1.27.4's form; the service differential reads the Go build's version (`go version FILE`) and compares an older build's
  answers in the newer form (found by the first CI run of the differential).
- **A failed dial to a name with several addresses** (`localhost`) names the address the system's resolver gives first
  (`[::1]:9` here), where Go names its own resolver's first (`127.0.0.1:9`, from /etc/hosts' order); only the words of
  "does not answer" differ. An IPv4-mapped address (`[::ffff:127.0.0.1]`) is dialled as the IPv4 address it holds and
  named so, as Go does (fixed 2026-11-13; it was dialled over IPv6 and named as written).
- **A name with several addresses is dialled as Go dials it (2026-12-09).** gohttp tried each address in turn with the
  whole of the request's time, so a first address that drops packets (an IPv6 address with no route) used all of it and
  the second was never tried: a tier or a council member behind such a name was unreachable. Now each address gets its
  share of the time left (never under 2 s), the other family is started 300 ms after the first or when the first fails,
  whichever connects first is used, and a dial ends after 30 s whatever the request allows, as Go's `net.Dialer` in
  `http.DefaultTransport`. The error's words for a name nothing answers on are unchanged.
- **sysinfo's summaries quote a command's text as UTF-8**: a byte that is not UTF-8 inside what the boot, gaming or crash
  summary quotes, or in a source line `crash_detail` shows, is one U+FFFD (three bytes) at once, where Go keeps the byte
  until the text is sent (where it becomes the same U+FFFD). The report itself and the prefetches keep Go's bytes, so the
  only place this could show is the 3,500-byte cut of a "status" prefetch or the 8 KiB budget of a skill's prefetched
  context, falling a byte or two elsewhere when such a byte is in a summary. Heimdall's audit and quarantine are read
  with gohttp, so a redirect is not followed and a compressed answer is not read (as everywhere, above).
- **The vault: what differs from Go's since 2026-12-09.**
  - *A note's folder is checked when it does not exist yet.* Go's `SafePath` resolved the links of the note's folder
    only when the whole folder existed, so `Shared/new/Note` below a link `Shared` that led out of the vault passed,
    and `MkdirAll` and the write followed the link. Now the part that exists is resolved and must be inside the vault
    (`gopath::eval_existing`), a part that exists and does not resolve (a link to nothing, a loop) is refused, and the
    missing folders are made one at a time, a link found there meanwhile refused. Every case of the fixture answers
    as before.
  - *Links are looked up once.* Go's `Resolve` walked every note for every link and lower-cased each path again:
    measured 0.9 s for one search of 1,500 notes and 9.6 s for 5,000. `vault::Resolver` builds the two lookups once
    for a search, a read, a lint or a write; a test compares it with the walk on some 4,000 links of a made-up vault.
    A write hands back the notes it read after writing, so `vault_write` reads the vault twice, not three times.
  - *`vault_read` takes `offset`.* It showed the first 6,000 characters of a note and had no way to the rest, while
    one `vault_write` may write 12,000. The optional `offset` (characters) starts further in, and the cut line says
    which to ask for ("[cut: the note is longer; read on with offset 6000]"; Go: "[cut: the note is longer]"). The
    tool's definition is 28 bytes longer than Go's (`"offset":{"type":"integer"},`), changed by hand in
    `tools/defs.json` and in the fixture `tooldefs.json`.
  - *A write holds the folder's lock* from reading the note to renaming its new copy (`dirlock`), as every writer of
    the day's note and the talk log does. The lock is waited for 30 seconds at most: a writer that was stopped while
    it held it does not stop every other, the write then goes on without the lock, as it did in Go.
  - *My notes have no second name.* Go judged whether a note is mine (`Persona.md`, `Home.md`, `Playbooks/`) and
    whether it is hidden by the name the write asked for, so a folder link inside the vault (to `Playbooks`, to the
    vault itself, to `.git`) gave those files a name the rule did not know. The file's name with the links of its
    folder followed is now judged too.
  - *`vault-init` makes nothing through a link.* Go asked whether `Home.md`, `.gitignore`, a starting folder and
    `.git` were missing with `Stat` and wrote with `WriteFile`, so a name that was a link to nothing had its target
    made. The name itself is asked about now, and the two files are opened as new files only.
  - *A keyword hit shows the line the query is about (2026-12-11).* Go's `snippet` showed the first line holding a
    query word anywhere in it, so "my" found the line about the "academy" and a talk log showed its first line that
    held such a word, not the one about the question; the spoken-question program keeps an earlier moment only when
    the line shown shares a word with what was said (`ask.rs` `recall`), so the note was dropped. Now the line shown
    is the one holding the most of the query's words as whole words (the same words the search counts, stop words
    left out), the earliest of equals; when no line holds one, Go's choice as before. The heading rule and the
    200-character cut are Go's. A hit found by meaning shows the paragraph that was close (unchanged). Five rows of
    the fixture `vault.json` (`search`) changed by hand, 13 snippets and nothing else; `tests/vault_snippet.rs`.
    Since 2026-12-28 the rarest words decide between lines that hold equally many, and only then the earliest: a word
    that stands in few notes says more about the question. Two more snippets of the fixture changed by hand.
- **The day's note is saved under a lock, through a name of its own (2026-12-09).** Go's `daily-report` read the note,
  probed the computer for some seconds and wrote the note it had read, through the one name `<note>.tmp`: a check-up
  line added meanwhile was lost, and two reports at once could rename each other's half-written copy into place. Now
  the note is read again after the probe, under an exclusive `flock` on the vault's `Daily` folder, and written
  through `.daily-N.tmp` (mode 0644, as before); the check-up (`packaging/voice`) takes the same lock and writes its
  line the same way. A file somebody left under `<note>.tmp` is no longer removed. A `Daily` that is a link leading
  out of the vault, or nowhere, is refused ("Daily is a link that leads out of the vault: the day's note is not
  written"); Go made and wrote the folder wherever the link led.
- **vault-tidy looks at the talk log again after its question (2026-12-09).** Go wrote the lines it had decided to
  keep over the file, in place, whatever had been said while the question stood. Now each file is read again under a
  lock on `Talks` (which the spoken-question program takes to add its line): unchanged, or with more after it, the
  kept lines are written with what was added, through a new file renamed over the name and with the file's own mode;
  changed in any other way, or no longer a regular file, it is left alone ("... changed in the meantime, so it
  was left alone. To tidy it, run vault-tidy again") and its lines are not counted as removed; so is a file whose `Talks` folder is by
  then a link. The kept lines are the file's own bytes
  (the port had turned bytes that are not UTF-8 into U+FFFD, which Go did not).
- **reflect keeps the About note within the vault's bound (2026-12-09).** Go only ever added observations, so after
  some weeks of talk the note passed the 12,000 characters a note may hold, the write failed, the place in the talk
  log was not moved on, and every day's run sent the whole growing log to the model again and learned nothing. Now
  the weakest observations go until the note fits (seen least often, then last seen longest ago; a line I wrote by
  hand last of all, the Forgotten list never), each named on standard output ("pruned ..."), in a dry run too. When
  the Forgotten list alone is over the bound the write fails as before and the place is not moved. A quote is kept
  at 240 characters at most, the length the talk log's writer cuts to. A line written by hand (it has no count and
  date) is written back as it was: Go wrote it as "- X — seen 1×, last .", which does not read back as a count and a
  date, so it grew by " — seen 1×, last ." with every write; such endings are taken off when the note is read.
- **The variables that name another Heimdall lock and signed list are not in the installed build (2026-12-09).** Go
  read `SARINA_CONTAINED_PATH` and `SARINA_TRUST_DIR` in every build ("tests"), so whoever started Sarina, a script or
  Sarina's own shell tool starting a second Sarina, could switch off the containment lock and the check of the
  behaviour files with one variable. They exist now only in a build with the cargo feature `testhook`
  (`rust/sarina/Cargo.toml`, `trust.rs`), which nothing turns on by itself. The builds that have it: the tests'
  (`cargo test --features testhook`) and the one the three differentials run (`cargo build -p sarina --features
  testhook --bin sarina-rs`), on my PC and in CI. The builds that do not: every other one, so `cargo build --release`,
  the package's build and its check (`cargo test --release --test sarina_rs`, into the same target folder as the
  build) and `evals/install-dev.sh`, which also refuses to install a program that holds either name, however it came
  to be in the target folder (`tests/install_dev.rs`). `rust/parity/shipped-build.py` shows it on a build (the names
  are not in the program; a lock and an enforcing folder named by the variables change no answer) and, with
  `--hooked`, the opposite on a build with the feature; CI runs both. On either build it also writes a lock and an
  enforcing trust folder into the empty `/etc/heimdall` of its own view of the machine and shows that these,
  Heimdall's own, do stop the program (the package's check no longer has a case with a lock, so this is where the
  installed build's lock is tried). A differential started with a build without the feature stops at once and says how
  to build it; a test that needs the hooks does the same. `tests/sarina_rs.rs` also runs without the feature, for the
  package's check: its cases with a made-up lock are left out there.
- **Guidance files keep to the folder they were found in (2026-12-09).** Go's `readGuidance` followed any link, so a
  cloned repository with `CLAUDE.md -> /proc/self/environ` or `.claude/rules/a.md -> ../../../.ssh/id_ed25519` put
  that file into the prompt and the session file with no tool call and no question, which `read_file` would have
  refused. Now a file found in a folder (the workspace, a folder above it, an extra folder) is read only when, with
  every link followed, it is still inside that folder and a regular file; where a link was followed, what it leads to
  must not be a credentials file or in a folder I keep private. A link that stays inside (`CLAUDE.md -> AGENTS.md`, a
  rules folder linked to another folder of the workspace) is read as before, under the name it was found by, and the
  global `~/.claude/CLAUDE.md` may still be a link anywhere (it is mine; a dotfile manager keeps it so). A file in a
  folder above the workspace is read only when its owner is the user or root and not everyone can write it: `/tmp` and
  shared mounts are anyone's. A link on the way to it must be the user's or root's too: a link is its maker's, and in
  `/tmp` another account could otherwise name a file of mine that lies there `CLAUDE.md`. A file that is a second name
  of a credentials file beside it (a hard link) is not read, link or no link. A pipe in a guidance file's place is not
  waited on. A name that was refused does not count as its file read: the folder the file belongs to still reads it.
  The bounds stay (the first MiB, 40,000 characters). `tests/guidance_links.rs`.
- **A tool server's input schema is bounded and scanned (2026-12-09).** Go cleaned and scanned a tool's description
  and handed the server's input schema to the model as it came, with every request: an instruction in a property's
  description never met the scan gate, and a schema of megabytes or thousands of tools filled the context so that
  every turn ended as too long. Now a listing is bounded once, when the server is connected (`mcp/manager.rs`,
  `bound_tools`): at most 64 tools a server; in a schema, each `description` and `title` cleaned like a tool's
  description (scanned, 600 characters); every other text and every key (property names, `enum`, `const`, `default`,
  `examples`, `pattern`, unknown keywords) scanned and checked for control characters, and a schema that fails, nests
  deeper than 32 levels or is larger than 16 KiB is replaced by the empty object schema (a value is never rewritten:
  that would change what the tool accepts); the tool stays callable and its description says the schema was withheld.
  A tool whose own name fails the scan or is longer than 256 bytes is left out; a name, a tool's or a property's, is
  scanned as it is and as its words (`ignore_previous_instructions` is four). The scan reads one text at a time and
  knows a list of phrases: what it does not know, the bounds hold to 16 KiB a tool. One server's tools take at most 64
  KiB, all servers' together 128 KiB; the tools past a bound are left out. Each of these is a line under `[mcp]` when
  a chat starts. The fixture's listings are small and plain and come out as before
  (`testdata/parity/mcpmanager.json`); `tests/mcp_schema.rs`.
- **What I am asked to approve is shown with nothing hidden (2026-12-09).** Go wrote the model's question into the
  confirmation for sending it to online council members as it came, and forge-approve wrote an agent's purpose,
  command and files as they were: an escape sequence could clear the screen and draw another question, take lines of
  code off the screen or reorder them. Both now go through `gotext::visible`: every control character but a newline
  and a tab (ESC, a carriage return, DEL, the C1 block), every format character (direction overrides and isolates,
  zero-width characters, the byte-order mark) and the line and paragraph separators are written out (`\x1b`,
  `\u{202e}`), and the confirmation says so when it happened. So are the characters a terminal draws nothing for that
  are no format characters: the variation selectors (a run of them carries any bytes unseen), the grapheme joiner and
  the fillers. In a text where something was written out, a backslash of the text's own is shown twice, and the
  confirmation names what was written out (forge-approve: which of the purpose, the command and the files), so a text
  that only spells `\x1b` out and the text that holds the character never look the same. The question is sent as it
  was shown (a `\r\n` is one line ending; nothing else is taken out), and an agent's hash is of its files as they are.
  An agent's purpose and command have a line each: a line break in a purpose is written out (`\n`), in forge-approve
  and in `forge-list`, so it cannot write a second "Starts with" line. The same holds for the two other places that
  show a model's text before a decision: the plan a chat asks me to approve, and the talk-log lines `vault-tidy` would
  remove. Text without such characters is shown byte for byte as before. `tests/confirm_text.rs`. What a command prints
  besides goes by the next point.
- **A terminal gets no control characters (SAR-150, 2026-12-22).** Go printed the model's text, a tool's name, an error a
  server sent, a line of a file or a saved conversation as it came, and a terminal obeys the control characters in it:
  a page Sarina read could make the model hide the text in front of a real question for approval (`ESC[8m`), write over
  that question, fill the clipboard (OSC 52) or rename the window. When standard output or standard error is a terminal,
  everything a command writes there goes through `cli/screen.rs` (in `Env::flush`, the one way out, which a source test
  holds): each control character but a line break and a tab (DEL, the C1 range and a carriage return that ends no line
  included), the direction overrides and isolates, and a byte that is no UTF-8 are written out (`\x1b`, `\u{202e}`). A
  backslash of the text's own is not doubled as it is in a question for approval, so code reads as it was written. The
  withdrawn draft's marker is `[draft withdrawn]` there, and a line break in a tool's name is `\n` on its `[tool]` line.
  Into a pipe or a file everything goes byte for byte as before: no recorded case changed. `cli::screen::tests`,
  `tests/terminal_text.rs` (at a pseudo-terminal: a forged question before the real one, a tool's name, the listings, a
  server's error, `sarina council`; and the same conversation into a pipe).
- **A run in a Limbo guest can be interrupted (2026-12-09).** Go's `Validate` took no context and slept between its
  status checks: Ctrl-C during `limbo_validate` or `forge_run` did nothing until Limbo answered, up to the run's time
  limit and five minutes more. The wait now runs under the turn's context (`limbo.rs`, `gohttp::request_ctx`): a
  cancel ends it at once, between two checks and in the middle of a request, and since 2026-12-22 Limbo is asked to stop
  the run, also when a status check fails; the tool's answer says what became of the guest. `sarina limbo-validate` is as
  before (its Ctrl-C ends the process). `tests/limbo_interrupt.rs`.
- **No agent of the forge runs unrecorded (2026-12-09).** Go wrote a run's line into the audit log after the run and
  dropped every failure to write it, so with a log that could be read but not added to (one `chmod 400`, a full disk)
  agents kept running with no record, and the limit of 20 an hour, which counts the log's lines, never came. Now a
  line with the outcome `started` is written before the guest is asked for, under the same lock as the count, and a
  run whose line cannot be written is refused before anything starts ("the forge's audit log cannot be written (...):
  no agent runs until the owner looks at it"). When the line after a run cannot be written, the run's result says so
  and that no further agent runs until Sarina is started again, and so does every refusal after it (mending the log
  does not lift it). A run counts once towards the limit: by its `started` line, or, for a run an older build
  recorded, by the line after it. A log whose last line was cut short (a crash, a full disk) gets that line's end
  before the next line, so the next run's `started` line reads and counts. So a successful run is two lines
  (`started`, then `ok`, `error` or `infrastructure`), which is what the regenerated forge cases show.
  `tests/forge_audit.rs`.
- **The bash guards see wrapped shells and changed folders (2026-12-09).** Go's guards (and the port, which answered
  as Go) let these through; each now gets the answer its plain form gets, from `check_privileged` and
  `check_destructive` alike:
  - *`time` with options.* The parser dropped the reserved word `time` and took `-p` for the program, so
    `time -p sudo x` named no program the guards know. It now reads `time [-p] [--]` as bash does. Any other option
    after `time` (`time -f %e sudo x`) makes `time` the program: bash fails on it, but dash and bash in POSIX mode run
    the time program, and the guards' wrapper table finds the command behind it. An option made at run time
    (`time -$o out sudo x`, a glob, a brace) stays the command's first word, so the line is refused as any command
    name made at run time is.
  - *`coproc NAME`.* Before a compound command (`{`, `if`, `while`, `until`, `for`, `select`, `case`, `[[`, `(`) the
    word after `coproc` names the coprocess; the parser took it for the program and the compound command's first
    words for its arguments (`coproc N if sudo x; then :; fi`).
  - *Quotes inside `${...}`.* A `}` in quotes ended the expansion early and the rest of the line was read as one
    quoted word (`echo ${x:-"}"}`, a new line, `sudo x`, a new line, `#"`); a bare `{` opened a level bash does not
    know, which swallowed commands up to the next `}`. Outside double quotes `'...'`, `$'...'` and `"..."` are now
    skipped as bash skips them and only `${` nests. Inside double quotes (and in a here-document's body) bash and a
    POSIX shell disagree about a single quote, and one of them runs what the other takes for text: such a line is
    refused ("could not be parsed safely") unless the quoted text holds nothing either would act on. A process
    substitution in the word of an unquoted expansion runs (`echo ${x:-<(sudo x)}`) and is parsed as one. Quoted
    strings and expansions inside one another count against their own depth limit (40, the limit of command nesting),
    so a line of ten thousand of them is an error, not a crash.
  - *`${ command; }`.* Bash 5.3 runs a command list where a blank, a new line or a `|` follows `${`
    (`echo ${ sudo x; }`, `"${| sudo x; }"`, also in a here-document's body). Go's parser skipped it as an expansion.
    Such a line is now a parse error, given once the line is read to its end, so a line Go refused keeps its reason.
  - *A `case` inside a substitution.* The parser ends `$(...)`, `<(...)` and `>(...)` at the first `)`, which for
    `$(case x in y) sudo x;; esac)` is the pattern's: the rest was read as arguments (`echo $(case ...)`) or as quoted
    text (`"$(case ...)"`), and bash runs it. A `case` inside one of these is now a parse error, given as the one
    above is; a `case` outside a substitution, in a subshell or between backticks is read as before.
  - *A program on standard input.* A shell or an interpreter that reads its program from standard input was checked
    only on a here-document. It is now checked on every text the command line shows: a here-string
    (`bash <<< 'sudo x'`), standard input named as the script (`bash -`, `bash /dev/stdin`,
    `source /dev/stdin`), and a pipe from `echo`, `printf` or a `cat` or `tee` that only passes text on
    (`echo 'rm -rf ~' | sh`), also when the reader is a subshell or a compound command (`echo ... | { :; sh; }`) or a
    `-c` string that starts a shell. `echo` and `printf` text is checked as written and with its backslash escapes
    decoded. A text made at run time is refused as a command name made at run time is (`echo "$c" | sh`), and so is a
    shell fed from a process substitution (`bash < <(...)`, as `bash <(...)` already was). `xargs` is checked with
    the words it would append where the text is shown (`echo sudo x | xargs env`); with `-I` (also in a row of
    options, `-0I%`) the command is checked as it is written, with each shown line in the mark's place, and with the
    mark as a run-time part. What a subshell or a compound command prints is what its commands print, each alone and
    all in a row (`(echo sudo x) | sh`, `{ printf su; printf 'do x'; } | sh`), also behind a wrapper
    (`env echo sudo x | sh`); a `printf` conversion that cuts or pads (`%.2s`) counts as text made at run time. A
    text that is data stays data: `echo 'sudo x' | grep sudo`, `python3 fmt.py <<< 'sudo x'`.
  - *More wrappers.* `strace`, `ltrace`, `taskset`, `chrt`, `setpriv`, `unshare`, `script -c`, `flock -c`, `watch` and
    `parallel` (the words before `:::`) are looked behind as `nice` and `timeout` are; where one hands a string to a
    shell, the string is checked as a script. A wrapper's option whose name is made at run time (`nice -$o 5 sudo x`)
    may or may not take the next word, so the command behind it is not found: refused. A value made at run time
    (`nice -n "$n" make`) hides nothing and passes.
  - *How much is checked.* A text can be given to many readers (`echo TEXT | { sh; sh; ... }`), so one check reads at
    most 2 MiB as programs, the command line included; past that the command is refused ("the command is too long, or
    names too much, to be checked as one: split it into smaller ones", the same words in all three guards since
    2026-12-24). The texts are shared, not copied, and a folder is asked of the file system once.
  - *Folders.* A relative redirection or `tee` target was judged from the workspace root whatever the command did
    before, so `cd /tmp && echo x > f` passed. A `cd` or `pushd` (after `command` or `builtin`, in `eval`, in a `-c`
    string) now adds the folder it leads to. Where the list says for certain that each `cd` before a command ran,
    the command is judged from the one folder they lead to: in a chain of plain commands joined by `&&` (a pipe
    between them is fine), `cd sub && make && cd .. && echo x > f` writes in the workspace and passes, and
    `cd .. && echo x > f` does not. Anywhere else (after a `cd` and then `;`, `||`, `&` or a new line, in or after a
    compound command or a function, on a line with `eval`, `source`, `trap`, `pushd`, `set`, `shopt`, `alias`, `PWD`
    or a command name made at run time) the list does not say whether a `cd` ran, so a relative target must stay in
    the workspace from every folder the shell may be in, and the refusal says so and names the two ways out (the full
    path, or `&&` on one line). A `cd` inside a subshell or a substitution ends with it, and a `bash -c` takes none
    back. A folder the command changes to is taken where its links lead when it exists; `cd -P ..` and a path that
    goes through a link and back up are not followed as text. A folder only known at run time (`cd "$dir"`, `cd ~`,
    `cd -`, a glob, `env -C`, a relative `cd` on a line that names `CDPATH`) makes a relative target one that cannot
    be checked, which is the stricter reading; an absolute target is judged as before.

  The parser's `Command` has four fields Go's has not, which the fixtures do not hold (`subshell_end`; `reads` and
  `reads_from`: whose pipe a command reads, the commands inside a compound reader and a compound writer included;
  `after`: whether the list says that the command before it ran and ended well). The fixtures' answers changed in 75
  lines of `destructive.json` and 69 of `shellparse.json`, edited by hand as "The recorded referee" describes. In
  `shellparse.json` all 69 are generated lines with a `${`: 60 that Go read to a parse error or past a `}` (`${{}}`)
  and that now read as bash reads them, 5 that Go read as an expansion and that hold a `${ command; }` (lines 2925,
  3411, 3674, 4368, 4906), and 6 whose parse error is now the one of the process substitution inside the `${`
  (lines 2848, 3214, 3512, 4434, 4503, 4720; two of the eleven are among the 60). In `destructive.json` 65 are those
  lines (57 are still or newly refused, with the parse error or the reason the line now gives; 8 are no longer
  refused by one guard or by both, because `${{}` is one expansion, not an unterminated one, and nothing else in
  them is refused), 8 are `time -p` and `time -f` wrappers that hid `rm`, `dd`, `sudo`, `su`, `chmod -R`,
  `crontab -r` and a power-off, one is a `fish -` fed a here-document that holds `sudo`, and one is a `watch` that
  hid `su` (line 7744). Tests: `shellparse::tests`, `tools::destructive::tests` (each form refused, and
  the ordinary commands beside it not). The guards stay a guard-rail: a script file (`sh x.sh`), a text that went
  through a program (`... | sed ... | sh`, `base64 -d`), a function called after the `cd` it was defined before, and
  a wrapper the table does not know are not seen.
- **The parser follows bash 5.3 where a difference hid a command** (2026-12-22): Go's took the `<<` of a shift for a
  here-document, so in `echo $((1 << 20))` and a next line `sudo id` the second line was a here-document's text and no guard saw
  it. What the parser reads as bash does now:
  - `<<` in arithmetic is a shift: in `$(( ))`, `(( ))`, `$[ ]`, `let`, the index of an array and the bounds of a slice, also
    in double quotes and in the text of a here-document. `((` that opens two subshells, and `$((` that opens a substitution
    with a subshell in it, are read as commands.
  - a here-document ends at the line that is its end word and nothing else (not the word and a carriage return), with `<<-`
    after its tabs; a quoted end word, two of them on one line, one in a substitution and one whose end never comes are
    read as bash reads them.
  - a carriage return is a character of a word and no blank; `#` starts a comment only at the start of a word; `$'...'` is
    decoded as bash does; `>&-` closes a descriptor; a `\` at the end of a line joins it with the next one also inside an
    operator, and between single quotes too in a backquoted text, whose lines bash joins before it reads it. The text of an
    extended pattern or a regular expression, and a number's with a single quote in it, is read twice, the second time with
    its lines joined, also those of a comment: with such a line and something in it that runs it is refused. A redirection
    without a target does not parse.
  - quotes hide nothing where bash expects a number: a `$(...)` in a quoted text runs in arithmetic, in an index and in the
    bounds of a slice, in a value that names an element (`x='a[$(b)]'`), and in the text of a list for `declare -a`. When the
    end of such a text cannot be found the line is refused. `${ command; }` is found in arithmetic too.
  - a word that is known only at run time stays one, whatever is written behind it (`$x\\`).
  - `do`, `then`, `else` and the words that end a compound command end a `coproc NAME` too, and what stands before them after a
    `]]` (`if [[ a ]] then b; fi`). A `|` goes on behind a line break also when a subshell or a compound command writes to it.
  - a line is refused where bash runs other text than the line shows: it writes a `$(...)` down before it runs it, and
    loses a `;` after a here-document there and the `\` in a list of values. So is one where bash finds the end of a text in
    more than one way: a `\$` in arithmetic beside a here-document, a `}` in the `$[...]` or in the index of a `${...}`
    (with `declare -A v`, `"${v[}]:-"'$(b)'"}"` runs `b`), and a `$$(` or `$${` in double quotes or in a `${...}`
    (`"$$("'$(b)'")"` runs it too). And so is arithmetic with quotes, a `${...}` and a `<(...)`, the index of a list's element
    with a `${...}` and a `<(...)`, a list of values with a `(` in it (without `extglob` bash gives up there and runs the next
    line), a list of values behind an argument (`a b=(...)` is no command, but `let x=$(a b=([1<<2]=3))` reads on over it), and a
    reserved word after `| time`, which is a program there.
  - `extglob`'s patterns (`@(sudo)`, `+(...)`, `!(...)`) are words where it is on, and what they find counts as made at run time: a
    program (`cd /usr/bin; a=1 sudo@() id`), a file (`rm -rf ~/!()` takes all of it, `sarin@(a).env`), or nothing, and then the
    word stays as it is written. A `<(...)` in such a pattern runs. Without `extglob` a `!(` at the start of a command is a subshell
    and `x+()` a function. So a line that may switch it on (`shopt`, `bash -O`, `BASHOPTS`, wherever they stand) is read a second
    time with it on, and refused when either reading is; `! (` with a space is always a subshell. `BASHOPTS` and `SHELLOPTS` are not
    handed on to a command's shell.
  - the text a shell reads from a here-string ends with the line break bash puts behind it, which a `\` at its end takes away.
    `printf` decodes its format and what `%b` takes, and nothing else. A text for a shell without bash's arithmetic (`dash`, `ash`,
    `fish` and others) is refused when it holds a `((` or a `$[`: what is a number to bash is a command there.
  - what a command sets is known by name (`Command::sets`: an assignment, `+=`, a list, `declare`, `local`, `export`,
    `readonly`, `read`, `mapfile`, `printf -v`, `for`, `select`, `getopts`, `let`), and a value that the line does not show is
    unknown, not empty.

  *What it is measured against:* `tests/shell_beside_bash.rs` writes random commands out of these pieces, runs each in the real
  bash in bubblewrap with programs that only write their name and words down, and checks that every command bash ran is one the
  parser lists. The suite runs a small number of them, `SARINA_BASH_TRIES` and `SARINA_BASH_SEED` choose more. It is skipped
  without bubblewrap or bash, unless `SARINA_CHECKS_NEED_SANDBOX=1` (CI). It finds only what its pieces can make, and a clean run
  says nothing of a form it does not write. The comparison is with bash alone: `dash`, `zsh` and `fish` read some forms
  differently.

  *What it lists too much of*, which only refuses more: both readings of a backquoted text with a doubled `\`, the alternatives
  of an extended pattern (`!(a|b)`), what stands in quotes in an index, and a `$(...)` in a quoted value that has a `[` before
  it, also when nothing reads that value as a number. `"$$(date)"`, `t='[`'` and a here-document in a function inside `$(...)` are
  refused although they are harmless.

  *What runs without standing in the line as a command* (`trap 'sudo id' EXIT`, `x='sudo '; $x/bin/id`) is in no list of the
  parser's. The guards follow it themselves, as the entry after this one says.

  The recorded answers changed in 515 lines of `shellparse.json` and 116 of `destructive.json`, edited as "The recorded
  referee" describes, nearly all of them generated lines. In `shellparse.json` 164 differ in the text of a here-document alone; of the
  others 185 hold a carriage return, 88 a `$'...'`, 13 a `>&-`, 12 a `((` or `$[`, 19 another `<<`, 5 a joined line, and 29 one of
  the other forms above. In `destructive.json` a guard no longer refuses 75 lines (most of them for a `$'...'` that counted as
  made at run time, the others for a here-document, a carriage return or arithmetic that was misread), refuses 25 it let
  pass (18 of them for a name made at run time with a `\` behind it), and gives another reason for 16.
- **The guards follow what a line runs later, out of a text or with a value** (2026-12-24; `tools/destructive/values.rs`,
  `arguments.rs`, `pattern.rs`). Bash runs much that does not stand in a line as a command, and all three guards let it through. A
  command is still judged as it is written, and now once more in each form that the text itself gives it. What passes that was refused
  is a shell's `-c` that no text follows, and what the next entry names. What is seen:
  - *what a builtin runs out of its words*, now or later: `trap`, `eval --`, `. --`, `mapfile -C`, `compgen -C` and `-W`, `jobs -x`;
    a text that bash expands as a prompt (`PS4` with `set -x`, `PROMPT_COMMAND`), `BASH_ENV` and `ENV`; and the `$(...)` in an index
    that bash finds in a value or a name later (`read x <<< 'a[$(b)]'; ((x))`), also in one that the line only puts together
    (`y='$'; let "a[${y}(b)]"`). In `((a[$x]))` and `${a[$x]}` bash expands the index once and runs nothing of the value. The patterns of
    other programs look much like it (`grep 'x[^`]*`'`), so what is quoted for one of those is not read.
  - *the arguments of a shell*, read as bash reads its own: long options with one dash or two, each `o` and `O` with the word it
    takes, `-` and `--`, `+c`, and the text behind all of them. An unquoted word made at run time may be none, an option or the file; one in
    quotes is the file. Standard input under any of its names (`//dev/stdin`, `/dev/fd/3`, `/dev/std*`).
  - *what a group, a loop, a function or `exec` reads*, for a shell and a `read` inside it and for nothing outside it, and what the
    commands of a `$(...)`, of a pipe or of a `<(...)` print, where the text shows it, also through an `eval` or a `bash -c`
    (`eval echo sudo id | sh`) and behind a redirected group (`{ echo sudo id; } 2>&1 | sh`). A call that only asks for a version or
    for help reads nothing, so `python3 --version` passes in a loop that is fed by a `<(...)`.
  - *values*: assignments, `+=`, lists, `declare -n`, `read`, `mapfile`, `printf -v`, `for`, `${x-...}`, `${!x}`, slices, and the arguments
    of a function and of a text (`$1`, `$@`, `${@:2}`, `${!#}`), which a `shift` and a `set --` change for the commands behind them and in the
    same loop. Where the order is not certain (a loop, a function, a trap) each value a variable is given anywhere counts, and where it is not
    certain that a variable is given one at all (`false && x=/tmp`), what it had before counts too. What stands before a program (`HOME=/x cat
    ~/y`) holds for that program, not for its own words.
  - *programs that run the words they are given*: `env -a`, `env -S` (its words and those behind it together, and those behind it
    alone), `script FILE -- x`, `flock -c`, and `xargs` with the words it reads, in quotes too (`echo "-c 'sudo id'" | xargs bash`) and
    as the command itself (`xargs env`).
  - *refused, since it cannot be followed*: `alias` with a value where aliases may be on (another shell, `bash -i`, `expand_aliases`, POSIX
    mode; bash alone follows none in a script, and there only `check_destructive` reads the text it holds, as in Go), `hash -p`, `fc`, a
    shell with history expansion, `${x@P}` and a prompt with a text made at run time, an interactive shell that is fed a text, and a
    long option cut short (`nice --adj 5 x`).

  *How much work a line may make:* every command, word, value and form counts against the 2 MiB of one check, for each reading of the
  text, and a line that needs more is refused. A script that adds to a variable again and again (`opts="$opts -v"`) must not run into
  that: from 32 values on, one that goes on with another counts as unknown but for what it adds. A variable keeps 256 values; once one
  was left out, a text to be run that has an unknown part is refused. Where the values of a command make more than sixteen forms
  together, they are put in one after the other, with the rest unknown.

  What a `trap` holds is judged like any command, so `trap 'rm -rf "$tmp"' EXIT` is refused where `rm` is; the refusal says that the trap
  can be left out, or the folder removed by its name at the end. A `cd` in a trap for `EXIT` alone moves no other command.

  *What stays unseen:* a value that the text does not show, a text that another program has changed (`echo "$x" | cut -c3- | bash`) or
  that a script file prints (`source FILE | sh`), what a `bash -c` prints of its own arguments, and what a shell prints that reads its program
  (`echo 'echo x' | bash | sh`). A `<(...)` that a variable or a function hands on to `source`. What bash itself keeps from an earlier
  command (`$_`, `$OPTARG`, `${BASH_REMATCH[1]}`), a script file or a named pipe that the command writes and then runs, `xargs -a <(...)`,
  `xargs -n1 env` with the command among the words it reads, `enable -f FILE`, `declare -n` to `PS4`. What stands behind sixteen other
  words of a brace expansion, what two parts with many values each make only together (`let "$x$y"`), what two rows of variables
  hand on to one in a loop, and a function that calls itself for each of its words, from the sixth on. And what only `zsh` and `fish` do:
  their own ways to write a command (`noglob x`, `repeat 1 x`, `true; and x`), `aliases[x]=...`, a glob that runs code.

  *What it is measured against:* each line of `values_tests.rs` that must be refused ran its command beside bash 5.3 with real programs in a
  sandbox (the few that need something else are marked). `tests/shell_beside_bash.rs` has a second comparison: with `doas` in the place of a
  command that bash ran, out of whatever text, the guard must refuse the line.
- **What a test compares is no command** (2026-12-24): `[ -f x ]`, `[[ a = b ]]` and the patterns of a `case` were read as commands
  whose name is a pattern, so "the command name is built at run time" refused some of the most ordinary lines there are. `[` is the name of a
  program now, and the parser marks what stands in `[[ ]]` (`Kind::Test`) and in the patterns of a `case` (`data`). A `$(...)` in them is a
  command as anywhere, and a redirection behind them makes a file. In a line that switches aliases or bash's POSIX mode on, and for a shell
  that is not bash, those words may be a program or an alias, and they are judged as before. A `case` inside a `$(...)` stays refused.

  *Both together, on 39,189 commands of ordinary work:* `check_privileged` refuses 1,256 where it refused 2,156, `check_destructive` 7,830
  where it refused 8,484, and the access guard 48 where it refused 42. The new refusals are 15 answers to eight lines. Seven of the lines are
  about this very subject; the eighth is an ordinary one that needs more than the 2 MiB: a function that gathers its words in a list
  (`for t in "$@"; do args+=(-x "$t"); done`) and is called with more than a hundred of them.

  The recorded answers changed in 22 lines of `shellparse.json` (the mark on the patterns of a `case`) and in 89 of `destructive.json`: 56
  with arguments of a shell (a `-c` that no text follows is let through, a text behind `+o x` or `--rcfile x` is refused), 31 with a `[` or
  a `case`, and 2 with a wrapper's `--` or an `env -S`, which are refused now.
- **No command changes what Sarina may do** (2026-12-22; docs/ACCESS_LADDER.md says what is protected and what is not): in Go
  one allowed shell command (`echo SARINA_ACCESS_TIER=3 >> ~/.config/labyrinth/sarina.env`) raised the access tier: the file
  tools refuse that file, the bash tool did not.
  - *The comparison* (`tools/tierwatch.rs`, `TierWatch`) undoes and tells; it is no hold against a program of the same account.
    `Registry::run` makes one before the handler of every tool and ends it behind it (after a panic too, on drop), and
    `ProcManager::start` gives one to the thread behind a background process, which ends it when the process group has ended.
    The picture of "before" belongs to the process, one for each set of places: it is made by the first watch and dropped with
    the last, and each start and each end looks. A new line is a raise by what it names, not by what it gives, so no value is
    parsed. In `sarina.env` the lines of the variables that rose go back by a new file beside it that is renamed over it, and only
    while the file is still the one that was read; another file goes back as a whole. A file is opened without waiting, up to
    1 MiB, and 1,000 for each folder; there is no budget for all of them that one file could use up.
  - *What is said:* the call is a `tool_execution_error` whose text says what rose and that it is undone, followed by the
    tool's own answer; what a background command did is said once, by the next call that looks, by `TaskOutput` or by `TaskStop`.
    The person reads the same through `Context::tell`, which the agent loop sends as the `tier_notice` event that the chat, the
    app host and the GUI already show, and writes to standard error when no one listens; a helper agent speaks through its
    parent's.
  - *The check of the text* (`tools/destructive/access.rs`, `check_access`) refuses the plain forms before they run, at every
    tier and with `--unsafe`. It uses the parser and the checker of the other two guards (folders, nested shells,
    here-documents, `xargs`, wrappers). A word is judged as a path of its own, from every folder the shell may be in, with
    braces, patterns (`tools/destructive/pattern.rs`), links and the variables the line sets put in; a word with a part only
    known at run time is refused when what follows that part is the end of the settings file's path (`$x/sarina.env`). The words of
    `echo` and `printf`, the pattern of a search, the program of `sed`, `awk` and `jq`, and the messages and titles of `git` and
    `gh` are no paths. It does not read inline code or script files. The work is bounded by the 2 MiB budget the guards share:
    every path tried, variable copied and form of a command counts, and a command that uses it up is refused with a reason that
    says to split it.
  - *No question for a call that is refused anyway:* the registry asked the approver before the handler ran, so a card
    was shown even for `sudo`. A tool can now say what it refuses whatever is approved (`Tool::refuses`), and the
    registry asks that first, once for each call; the bash tool gives its three fixed checks there (secrets sent out, root's
    rights, this one). The destructive check stays in the handler, after the approver.

  Tests: `tools::destructive::access::tests` (what is refused, what is not, the time), `tools::tierwatch::tests`,
  `tests/tier_stays.rs` (more than 100 calls that raise the tier, or leave it alone, really run, in bubblewrap with a made-up
  home), `tests/agent_loop.rs` (the person's line), `tests/properties.rs`.
- **The file tools: a failed read, the edit loop, what grep left out (2026-12-09).** Four answers differ from Go's:
  - `read_file` marked the file as read before it read it, so a read that failed (a line range holding more than
    the bound) let a later `write_file` replace the whole file unseen. The mark is set when the text is given.
  - `write_file` and `edit_file` noted a file as written by the session before they wrote it, so a write that
    failed (a file that cannot be replaced) let a later `write_file` replace it unread. The note is made once the
    text is on disk.
  - The edit-loop guard counted every `write_file` and `edit_file` on a path and never forgot one, so the sixth
    change to a file in a session was refused for good, however well the first five went. It now counts the attempts
    since the last change that worked (a change whose check failed does not count as one that worked): six failed
    attempts in a row are refused as before, twelve edits that work are not. The fixture's two loop scenarios
    (`files.json`, scenarios 4 and 5) hold the new answers: the sixth write and the sixth edit succeed.
  - `grep_search` left out files over 20 MiB and stopped a file at a line over 1 MiB without a word, so a real match
    could be answered with "(no matches)". The answer now names the files it did not search or did not finish.

  Tests: `tests/tool_checks.rs`.
- **Tool sets loaded on demand** (2026-12-10; docs/CONTRACTS.md "Tool sets"): Go offered every tool a session had on
  every request. `SARINA_TOOLSETS=auto` gives each tool a set (`Tool::set`, `tools::sets`), offers the core, the sets the
  conversation used lately, the sets whose rule matches the message and what `load_tools` loads, refuses a call of a
  tool whose set is not loaded without running it, and starts an MCP server only when its set is loaded. The default,
  `all`, sends what Go sent: the registry is built as before (`Builder::sets` is None), no differential case changed
  and none was recorded again. With `auto`, `SARINA_CRYPTO=auto` and `SARINA_MATH=auto` are not decided in `main`
  (`auto_decisions` is for `all`); the two patterns are the sets' rules. A plain question's tool definitions go from
  10,784 to 2,916 bytes (16 tools to the 8 of the core and `load_tools`) in a default `sarina chat`, and from 17,776 to
  3,242 with every switch on, and the size test
  (`tools::sets::tests::the_sizes_stay_under_their_caps`) caps the core, the `load_tools` listing and the spoken system
  prompt's own part. Tests: `tools::sets::tests`, `session::usedsets::tests`, `runkit::tests`, `tests/toolsets.rs` (the
  loop, with its clock set by the test), `tests/lazy_start.rs` (the binary: the usage error, `all` against no setting,
  the voice program's tool list, MCP). Since 2026-12-11 `auto` also asks Norn, once per message, about the sets that
  are not loaded (`tools::norn`; docs/CONTRACTS.md "Tool sets"), within 300 ms and silently without an answer; `all`
  never asks, so the differentials are unchanged. Tests: `tools::norn::tests` and the Norn tests in
  `tests/toolsets.rs` and `tests/lazy_start.rs`, all against a stand-in Norn on a socket in the test's own runtime
  folder.
- **Add-on files** (2026-12-11; docs/CONTRACTS.md "Add-on files"): Go had no add-ons. The core reads the folder
  `SARINA_ADDONS_DIR` names (the binary sets it to `/usr/share/sarina/addons` when it is unset), checks the folder and
  each file (root's, no one else may write, no link, at most 64 KiB, 32 files) and every field, and skips a whole file
  for one field out of shape with a fixed reason in `sarina doctor`. An add-on's servers join the operator's MCP
  definitions, its `enables` can switch the reverse-engineering set on while `SARINA_REVERSE` is unset, and on `auto`
  its words, its live marker and Norn's yes to its `ask` load its sets. With no add-on file nothing changes: the
  differentials run with `/usr/share/sarina` empty, and no case changed or was recorded again. Tests: `addons::tests`
  (every field and file check, the marker with the clock given), `tests/addons.rs` (the binary as root of a user
  namespace of its own, so the made-up files are root's there).
- **An add-on's spoken part, and `SARINA_SAID` taken out of the environment** (2026-12-11; docs/CONTRACTS.md "Add-on
  files", "The spoken part"): the core reads `voice` (its tools, prefetch and rule), and on a spoken turn that an
  add-on is chosen for it adds the rule, runs the prefetch once (its own process group, the filtered tool
  environment, together with the other chosen add-ons' until one shared deadline, nothing it starts left after it) and puts its checked answer before the message in a fixed frame. `sarina-rs` removes `SARINA_SAID` from
  its environment when it starts and keeps the value for itself, so no program it starts gets it. Without `SARINA_SAID`,
  or with no add-on that has `voice.tools`, nothing changes: no recorded case and no differential case changed or was
  recorded again. Tests: `addons::tests` (every `voice` field), `spoken::tests` (the choice, the prefetch's run and
  answer, the frame), `tests/spoken.rs` (the binary as root of a user namespace), and in `packaging/voice`
  `tests/addon_turn.rs` (the voice program with the real core).
- **A spoken message's system prompt leads with the persona** (2026-12-11; docs/CONTRACTS.md "The spoken-question
  programs"): Go's prompt opened with "a security-minded coding assistant" and put what the voice program appends (the
  persona, the spoken rules) after the code rules and the lessons, so a question about dinner was answered by a coding
  assistant. The voice program now says what it decided a spoken question is about (`SARINA_SPOKEN_ROUTE`: `chat` or
  `computer`), and the core, only while `SARINA_SAID` is set and not blank, orders the parts by it
  (`agent::prompt::SpokenRoute`): talk is the appended part, "How you operate", the care with actions, the restriction
  (and the no-tools line) and the lessons; the computer is the appended part, then Go's parts without the identity line.
  The safety parts are Go's text word for word. It changes the prompt's text alone: the tools, the sets, the
  permissions and the approvals are what they were. For the voice program's tool list the core's own part of a talk
  prompt is 1,256 bytes against 2,425 (`tools::sets::tests::the_sizes_stay_under_their_caps` caps it at 1,400). A switch
  between talk and the computer inside one conversation changes the system message, so the model reads the whole prompt
  again once for that message (no prompt-cache reuse for that turn). Without the variable, with any other value, or
  without `SARINA_SAID` the prompt is Go's byte for byte: no differential case changed or was recorded again, and
  `tests/parity_agentpure.rs` is as it was. Tests: `agent::prompt::tests`, `spoken::tests`, `tests/spoken_route.rs` (the
  binary: both orders, today's bytes without the route, the same tools and permissions for every route, no child gets
  the variable, a resumed session's system message written again per message), and in `packaging/voice`
  `tests/test_ask_said.py`.
- **A spoken message that saves a note still says what it saved** (2026-12-11; docs/CONTRACTS.md "The spoken-question
  programs"): asked aloud for a shopping list, a model called `vault_write` with the list and, when the write failed,
  answered only "I can't write to that file right now." Go hands out the last reply alone (the reply that made the call
  is not part of the answer), so the list was never said. Now, for a spoken message (the route's gate: `SARINA_SAID`
  set and not blank, `SARINA_SPOKEN_ROUTE` `chat` or `computer`), the loop keeps the last `vault_write` call (what was
  meant, the note, whether it was saved) and `Agent::deliver` adds after the answer what it does not say
  (`spoken::note_addition`): without the note's text, a short form of it (the first five list items and a count of
  the rest, or the first 25 words, Markdown taken out) with "Saved to NAME" or "Saving failed" ("What I saved" when the
  answer names the note); with it, only where it was saved or that saving failed, when the answer does not say so. The
  note is named by its last part alone (no folder, no path), and what the scan gate refuses or what holds a secret value
  is not read out. The answer, the session's last reply and, when the reply streamed, an event `answer_added` (`turn`,
  `text`), which `sarina chat --stream` prints after the draft, all get the same text, so the voice program speaks it
  as more sentences. A typed message is answered as before, byte for byte: no differential case changed. Tests:
  `spoken::tests`, `tests/spoken_note.rs` (the binary, streamed and whole: failed, saved, already said, typed), and in
  `packaging/voice` `tests/spoken_note.rs` (the voice program with the real core).
- **Talk gets the date and the remembered facts alone in its context message** (2026-12-11): a new session's first
  user message carries the date, the guidance files, the memory block, the git snapshot and the scratch folder, and a
  spoken question that is talk got all of it (in a git workspace about 500 characters of git status and scratch path
  alone). With the route's gate (`SARINA_SAID` set and not blank, `SARINA_SPOKEN_ROUTE` exactly `chat`) that message is
  the date and the remembered facts (the memory block, when there is one and guidance discovery is on, as on every
  turn); the guidance files and the git snapshot are not read, and the scratch folder is still made. A spoken question
  about the computer and every typed message get today's message byte for byte: no differential case changed. A
  resumed session keeps the message it started with. Tests: `tests/spoken_context.rs` (the binary in a made-up git
  workspace with a guidance file and a memory entry: talk with discovery on and off, the computer, typed with no
  `SARINA_SAID`, a blank one, the route alone or another route value).
- **"Open Steam"** (2027-01-02, SAR-81; docs/CONTRACTS.md "The spoken-question programs"): Go had nothing that opens an
  app. New are the command `open-app` and the tool `open_app` (`src/openapp/`), which a session has only while what was
  said asks for an app. Every other request is what it was: no case of the three differentials was recorded again, and
  the command's line is taken out of the usage before it is compared (`OPEN_APP_NORM`). Tests: `tests/open_app.rs` (the
  binary with stand-ins for every program it would run, and the list of every tool a spoken turn can reach).
- **Paths**: `realRoot` follows links with a port of Go's `EvalSymlinks` (not `std::fs::canonicalize`, which differs for
  relative paths and missing parts).
- **Plainer texts (2027-01-01, SAR-271).** The sentences for a person in the commands, their help, the console's page and
  the service's refusals are worded anew ("There's no skill named ..." for "unknown skill ..."). Of what the three
  differentials compare, only stdout, stderr and the texts in the console's and the service's answers changed: no exit
  status, no key of a JSON answer, no request (so nothing a model is sent) and no file. 490 CLI cases, 30 service
  scenarios and 57 console scenarios were recorded again from sarina-rs (`--list-changed`: "SAR-271: plainer texts",
  after the earlier reason where a recording had one), and the refusals written in the script (`intended`) say the new
  sentences. The flags of `sarina-tone -h` are described anew too, so a run of `tone-differential.py` by hand shows
  its usage cases as different.

## The recorded referee (`rust/parity/recorded.py`, `testdata/parity-recorded/`, 2026-12-09)

The Go core cannot change any more, so its answers need not be asked again on every run. I recorded what the Go build of
`go-final` answers to every case of the three differentials, once, and sarina-rs is compared with the recordings: 1,754
CLI cases, 35 service scenarios and 59 console scenarios, with no Go toolchain and no Go build in CI. Until then every
run built the referee and ran it beside sarina-rs (about four fifths of the core's CI time), and a deliberate change to
an answer could only be written down when it was a refusal (`intended`): a change to what Sarina sends a model had no
place to go.

**A recording** is one JSON file for a case (`testdata/parity-recorded/cli/GROUP/NAME.json`, `service/NAME.json`,
`gui/NAME.json`): the case's name, where the answer came from (`"from": "go"`, or `"sarina-rs"` with a `changed`
reason) and the result the script compares, after the script's own normalising: stdout, stderr and the exit status (the
service and console: every response), every request the scripted servers got, and what the run did to the made-up
files (the entries it made or changed and those it removed; the files a case starts from are the case's own, made
afresh for every run, and are not copied into every recording). Texts that repeat are kept once in `shared/` and named
where they are used (`{"@shared": "text:..."}`): long texts (`text.json`: a system prompt, a page), each tool's
definition (`tool.json`), each list of tools a request carried (`tools.json`) and a session file's configuration blocks
(`json.json`). A long JSON text (a request's body, a session file) is kept as JSON (`@json`) when writing it again the
way its writer does gives the same bytes, else as the text it is; a text of several lines is a list of lines. Reading a
recording back gives exactly the strings that were compared: `save` reads back what it is about to write and stops if it
differs, so the layout loses nothing. A case's name is its key: the second case of a name is that name with ` (2)`.

**What makes a recording hold on another machine.** Side by side, anything of the machine cancelled out, because both
builds saw it. A recording must not hold any of it, so every run now lives in a view of the machine of its own
(`enter_view`: a user, mount, network, host-name and process namespace):

| What | In the view |
| --- | --- |
| the scratch folder, the builds | always `/tmp/parity`, `/tmp/parity-bin/sarina-go` and `sarina-rs`, whatever their real paths |
| the user, the group, the host | 1000, 1000, `parity`; `/etc/passwd`, `group`, `hosts`, `hostname`, `resolv.conf`, `nsswitch.conf` and `machine-id` are made up |
| `/home`, `/tmp`, `/run`, `/var`, `/opt`, `/srv`, `/mnt`, `/media`, `/root`, `/usr/local` | empty folders of the run's own (for the CLI differential: of each case's own) |
| what an installed Sarina or Heimdall has (`/usr/share/sarina`, `/usr/lib/sarina`, `/etc/sarina`, `/etc/heimdall`) | empty: on my PC they hold my skills and lessons, which a chat case would otherwise put into its prompt |
| the network | loopback only; the scripted servers on fixed ports (39001 the model and Heimdall, 39002 the console stand-in, 39003 a port held), the kernel's own choices kept to five digits |
| the processes | `/proc` lists only the run's own (for the CLI differential: each case's own, so cases run at the same time do not see each other's stand-ins); when the run's first process ends, the kernel ends everything the run started |
| the zone | `TZ=UTC` for the harness and every case that sets none |

So no path, account, host name, address or running program of the machine can reach a recording, and nothing a case
runs can reach a real service, socket or home. What stays the machine's is `/usr`, the rest of `/etc`, `/sys`, `/dev`
and the numbers in `/proc` (load, memory): a case must not depend on a program's version or on the hardware (the cases
bring stand-ins on a `PATH` of their own).

**What the cases are made of is the same on any machine too.** The first run on CI's runner (Ubuntu) differed in 26 CLI
cases, none of them sarina-rs's doing; each was something of my PC in a case's input or in the Go build's answer:

| What differed | Why | Now |
| --- | --- | --- |
| `"running": true` in `fleet-status --json` (7 cases) | the builds look in `/proc` for a running service, and on my PC found the real one | the process namespace above; only the case that starts a stand-in service reads `true` |
| the size of a made-up PNG (13 cases) | the harness compressed the pixels with the machine's zlib, and zlib-ng writes other bytes than zlib | `stored`: the pixels in stored blocks, the same bytes anywhere |
| a stand-in program's error text (5 cases) | `sh()` called `basename`, which is not on a case's `PATH`: the shell's own complaint went into the answer, in bash's words on my PC and in dash's on the runner; the log of calls never held a name | `${0##*/}`: no complaint, and `calls.log` now names the stand-in that was called (153 recordings gained the names) |
| bytes that are not UTF-8 from a stand-in (1 case) | `printf "\xff"` is bash's; dash prints it as written | octal escapes, which every `printf` reads |

`rust/parity/test_recorded.py` holds a test for each (the view entered by a child process, a pinned picture, a stand-in
run with nothing on its `PATH`).

**What makes it hold on another day.** A date or time that comes from the clock is written by name in what is compared
(`Clock`): today's date as `{DAY}` (`{DAY-1}`, `{DAY+1}`; for a case in another zone, today there; a weekday before it
as `{DAY:weekday}`, and only the right one), a time a case is built from as its distance from the run's start
(`{T-600}`: ten minutes before), the version as `{VERSION}`. The cases build their times through `CLOCK.at(...)`, never
from literals near today, and a case that shows other days for a reason of its own names them (`days`: `fleet-usage`
lists the last seven days and the day of a session file 40 days old). Two cases had an answer that depended on the hour
and were made independent of it: `fleet-status time layouts` (a date alone is its midnight: yesterday's, stale at any
hour) and the forge audit log's time with an hour of one digit (always one digit). A certificate's validity told by the
clock ("valid now, expires in 9 years") is one fixed word in the `crypto` cases; the words themselves are pinned with a
fixed clock by the fixture `modernx509.json`. The console's rule for a file's modification time (`MTIME`) matched only
the seconds before 2027-01-15 (`17` and eight digits) and now matches any ten digits. A run that could cross midnight
UTC waits for it first. Every zone a case sets has its hours from UTC in `ZONE_HOURS` (the harness stops at a case
whose zone is not there, and a test checks the hours against the zone files): `Asia/Kolkata` was read as UTC, so its
case named tomorrow's date `{DAY+1}` from 18:30 UTC to midnight.

**The modes**, the same for the three scripts (the build they run has the `testhook` feature, so that a case can name
its own Heimdall lock and signed list; a build without it is refused at the start):

```bash
RS=rust/target/debug/sarina-rs   # cargo build -p sarina --features testhook --bin sarina-rs
python3 -I rust/parity/cli-differential.py --rs $RS [--jobs N] [--only NAME] [--group GROUP] [--show]   # with the recordings
python3 -I rust/parity/service-differential.py --rs $RS [--only NAME] [--show]
python3 -I rust/parity/gui-differential.py --rs $RS [--only NAME] [--skip-slow] [--show]
python3 -I rust/parity/cli-differential.py --rs $RS --regen "CASE NAME" --why "SAR-1: what changed and why"
python3 -I rust/parity/cli-differential.py --list-changed
```

A difference prints the case, the key that differs and both texts around the first difference (`recorded:` and `rs:`;
for the files: the paths only one side has and the first file that differs), and the recording's file. A case without a recording and a recording without a case both fail the run.

**Changing an answer on purpose.** Change the code, run the differential, read the differences, and for each case whose
new answer is the one I want: `--regen "CASE NAME" --why "ROW-1: what changed and why"` (repeatable; the name whole, as
the report prints it; the reason starts with the backlog row). The case's recording is written again from sarina-rs
with `"from": "sarina-rs"` and the reason under `changed`; the command prints which keys changed. A case that answers
as its recording says is not regenerated ("NOT REGENERATED", exit status 1): marked `changed`, it would be listed as a
departure from the Go build that is none. Nothing is written before the run ends, so a run that stops half way
leaves the recordings as they were. The diff of
`testdata/parity-recorded/` is reviewed with the code and shows exactly what the change does to every answer: a tool
added to the list is one new entry in `shared/tool.json`, one new list in `shared/tools.json` and one changed line in
each case that sends it. `--list-changed` lists every recording regenerated this way with its reason, and the cases
whose answer is written in the script (`intended`: a refusal, checked against the written answer with no request made
and no file changed; the Go build's recorded answer must differ from it). Together they are the deliberate departures
from the Go build. `--record` leaves a regenerated recording alone; to go back to Go's answer, delete the file and
record the case again. A recording is never edited by hand.

**Re-deriving from Go by hand.** The Go build stays reproducible (`sh rust/parity/go-sarina.sh OUT`: "The Go side"):

```bash
sh rust/parity/go-sarina.sh /tmp/sarina-go
python3 -I rust/parity/cli-differential.py --go /tmp/sarina-go --rs $RS      # both builds side by side, as before
python3 -I rust/parity/cli-differential.py --go /tmp/sarina-go --record      # the recordings written again
git status --short testdata/parity-recorded                                    # nothing: the recordings are Go's answers
```

Side by side, a case whose recording was regenerated is compared with its recording, and the Go build's answer must
differ from it (else "NOT A DIFFERENCE"). Recording again changes nothing in the tree unless a case changed: after a
change to a case's arguments, files or environment (not to sarina-rs's answer), record that case again with `--record
--only NAME` and commit the recording with the case. `--recordings DIR` records into another folder, to compare two
recordings (`diff -r`). The workflow's `referee` job does the same on CI's runner when started by hand (Actions, "Run
workflow"): it builds the Go referee, records all three sets and fails if the tree differs.

**The fixtures** (`testdata/parity/*.json`, read by `tests/parity_*.rs`) are the Go tests' own recordings and stay as
they are. Their writer left with the Go code, so a deliberate change to an answer a fixture holds is a hand edit of
that case's `out` in the fixture (a line a case; the failing test prints sarina-rs's value as `rust:` and the fixture's
as `go:`), in the same commit as the code, with the row and the reason in the commit message; `git log go-final..
-- testdata/parity` lists them. A Rust-side writer for 78 fixtures of different shapes would be a second copy of every
test; the hand edit is reviewed line by line instead.

**Proof** (2026-12-10, my PC; the Go build of `go-final` by `go-sarina.sh`):

| | CLI | service | console |
| --- | --- | --- | --- |
| recorded from the Go build | 1,762 cases | 36 scenarios | 59 scenarios |
| sarina-rs with the recordings | 8,810 comparisons, no difference | 301 steps, 252 comparisons, no difference | 531 steps, 413 comparisons, no difference |
| both builds side by side (`--go`) | 8,810 comparisons; no difference but on purpose, and two cases (`council status remote all`, `council ask remote all`) marked regenerated whose answer the Go build gives too | 301 steps, 252 comparisons, no difference | 531 steps, 413 comparisons, no difference |

- Recorded twice into two folders, the two sets are the same byte for byte (`diff -r`), also with the CLI cases run one
  at a time for one set and four or eight at a time for the other.
- With the clock moved ahead (a preloaded shim over the clock's calls, for the harness and sarina-rs alike): the CLI
  recordings hold 1, 40 and 400 days ahead, the service's and the console's 400 days ahead. The first tries found what
  the paragraph above names: the weekday before a date, the day of `fleet-usage`'s 40-day-old session and the
  console's `MTIME` rule. With the clock moved to other hours of the day (00:08, 19:00 and 22:30 UTC) the CLI
  recordings hold too; the first try at 22:30 found the `Asia/Kolkata` case.
- On CI's runner (Ubuntu: dash as `/bin/sh`, another zlib, no Sarina running): the same counts, no difference in the
  three. Its first run found the four things of my PC named above.
- One case regenerated as described (`chat backend 404`, with `read_file`'s description changed by a word in a build
  made for it): before, the case fails with the request's text around the difference; after `--regen`, the
  recording's diff is its `from` and `changed` lines and the name of its tool list, one new definition in
  `shared/tool.json` and one new list in `shared/tools.json`, nothing else; `--list-changed` lists it; side by side
  with the Go build it passes (the Go build's answer differs from it, as it must); regenerating it again, or with a
  build that changed nothing, is refused. The recording was put back after.
- A sarina-rs built as version 1.10.0 (a version of another length): no difference in the three.
- The recordings hold no user name, host name, kernel or toolchain version of the machine they were made on (searched
  for each); every `/home/` in them is under `/tmp/parity/w/` or a made-up path of a case, every address is loopback
  or a documentation range.
- A recording changed by hand (`"Printed.\n"` to `"Printed!\n"` in `math auto '12 times 3'`) fails the run with the
  case, the key, both texts and the file; a recording taken away fails it with "NO RECORDING".
- 1,849 recordings and shared files, 10.2 MB of text (about 0.7 MB compressed, as git keeps them): 5.7 MB the CLI
  cases (mostly the chat cases' requests and session files), 3.7 MB the shared texts (867 of them: the system prompts
  and a few made-up inputs of 200 to 400 KB that test the size limits).
- CI's test job: 27 minutes before (the three differentials 21.6 of them, with the Go build), and it ran twice for a
  pull request's push (`push` and `pull_request`); now 11.5 minutes (the three differentials 6.7 of them: 183, 99 and
  118 seconds; `cargo test` 3.9), once.

### Known limitations

- The cases run in UTC: the zone a machine sets through `/etc/localtime` is no longer part of what is compared (the
  cases that set `TZ` themselves still are).
- `/usr`, `/sys` and the numbers in `/proc` are the machine's: a case that printed a system program's own words or a
  hardware number would not hold on another machine. CI's runner is the check: a pull request's recordings are made
  on one machine and compared on another.
- A shared text is kept under a part of its hash: a prompt changed by one line shows in the diff as the whole text
  taken out of `shared/text.json` and put in again at another place (`git diff --color-moved` shows the line). Tool
  definitions are kept under their names and show line by line.
- `fleet-status time layouts` holds the literal day 2028-02-29: on that day and the days beside it, it reads as today.

## The CLI differential (`rust/parity/cli-differential.py`)

sarina-rs on every case's command line, compared with the Go build's recorded answer ("The recorded referee"; until
2026-12-09 both builds ran side by side on every case, which `--go` still does by hand): each case runs in a throwaway
folder made afresh with the same made-up home (`~/.sarina`: user memory, tiers.json) and workspace (`.port_sessions`:
agent memory, the review queue, session files), the same environment (only what the case sets, `PATH` a folder of its
own with stand-ins where a case needs them, Heimdall's lock path a file of the case's), stdin and working folder. Two
scripted servers record every request and answer from the case's list: Limbo's agent socket (a unix socket named
`agent.sock`) and one loopback HTTP server that stands in for model endpoints (the tiers' `/models` probes; every
`base_url` and `OPENAI_BASE_URL` points at it) and Heimdall's review API. Compared: stdout, stderr, exit status, the
requests (method, target, Host, Content-Type, the key headers, the body; not User-Agent, Accept-Encoding and
Connection, see "Differences" for the HTTP client) and every file left (type, mode, contents). Normalised: only the
machine's memory percentage in `tiers status` (it changes between the two runs).

**Each case runs in a network namespace of its own** (since 2026-11-12, night; since 2026-12-09 inside the run's view,
with the emptied folders and the scratch folder its own too): a child process of the harness makes it (only loopback,
brought up), starts the scripted servers in it and runs the build there. `--jobs N` runs N cases at a time. Nothing a case runs can reach a port of the machine's
own: `doctor` dials 127.0.0.1:8899 and :8765 (on my PC the real service and console) and the default model address
(:8000), and inside the namespace they are free unless the case holds them itself (`listen`). Without user namespaces the
harness stops (CI turns AppArmor's restriction of them off for the run). Files may also be named pipes (`|`) and stale
unix sockets (`~`), and the Limbo stand-in's socket can take a mode of the case's (`sockmode`).

On 2026-11-12: 195 cases, 975 comparisons, no difference; with the chat cases (below) 289 cases, 1,445 comparisons, no
difference; with the wider chat cases (night) 344 cases, 1,720 comparisons, no difference; with the to-do pipe case and the
doctor cases (night, later) 417 cases, 2,085 comparisons, no difference; with the system and math cases (2026-11-13) 566
cases, 2,830 comparisons, no difference. The cases: the memory commands on usual, missing, damaged,
over-full, linked, non-UTF-8 and invisible-character memory, every review entry approved and rejected (also with Heimdall
denying, allowing and failing, and through the old `SENTRY_REVIEW_URL`); session-search with flags among the words,
bad and huge `--max`, links, damaged files, 30 sessions, a long message; session-migrate on retired calls, dry runs, a bad
bool, damaged and linked files, a read-only file and folder, an id that cannot name a file; limbo-profiles and
limbo-validate on every answer shape (names only, details, skipped profiles over the cap, control characters, errors with
and without text, empty, not JSON, hang-ups, an answer over the bound, a run still running, failed, timed out, untrusted
output, a bad run id, wrong socket names, a huge and a negative `--timeout`); tiers status with no, damaged and invalid
configs, one to three tiers healthy, refusing and hanging up, claude tiers with and without a key or a model, disabled,
wake, resource limits, a stand-in nvidia-smi, the escalation flags, `SARINA_TIERS_FILE`; Heimdall's lock for ported
commands; standard output a closed pipe (SIGPIPE, also when the caller ignores it). CI runs it after the tests.

**Differences on purpose** (since 2026-11-18): a case may carry `intended`, sarina-rs's answer written out (stdout,
stderr, exit status). The harness then checks sarina-rs against it, with no request made and every file as it was before
the command (a snapshot taken before the run), and the Go build's answer (recorded, or run now with `--go`) must not be
the written one (else the case shows no difference and fails: "NOT A DIFFERENCE"); the report prints the written answer
as `intended:`. Any other deliberate change is a recording regenerated from sarina-rs ("The recorded referee"). Group `not_utf8_cases` (15): a command with an argument that is not UTF-8 refused (the first argument,
a flag's value, after text, several, a cut UTF-8 sequence, a surrogate's UTF-8, quotes and a newline in the quoted
argument; `version`, `note` with a vault Go writes into, `vault-init`, `chat` with a model Go asks, a review approval,
`session-migrate`, `trachtenberg` under SARINA_MATH=auto; standard output closed). The harness refuses `--go` and
`--rs` naming the same file; sarina-rs has no way to reach a Go build, so the Go build is only ever the reference.

```bash
(cd rust && cargo build -j4 --offline -p sarina --features testhook --bin sarina-rs)
python3 -I rust/parity/cli-differential.py --rs rust/target/debug/sarina-rs [--jobs N] [--only NAME] [--show]
```

`--out DIR` uses a real folder as the scratch folder (it is still `/tmp/parity` to the case), to look at what the last
case left.

### The doctor cases (2026-11-12, night)

`sarina doctor` and `--json` (73 cases, run with `SARINA_RS_TRY=doctor`; the trust folder the case's own): the flags
(`-h`, a bad flag, an extra argument, `--cwd`, `--session-dir` absolute and relative); the backend unreachable, at the
default address, with a token in its URL (user information and a query), unparseable, 401, 403, 500, hanging up, listing
nothing, not JSON, data of the wrong shape, the model listed, not listed, with a tag either way; the context window from
Ollama's `/api/ps`, from `/props`, unknown, small, from `SARINA_CONTEXT_WINDOW`; the session folder missing, empty, a
file, not writable, not readable, and holding every kind of file (damaged, the wrong shape, a stored key at the top and
deep down, a blank key, retired tool names in a call and in a result, `null`, an array, a folder named .json, a named pipe,
a link and a dangling link), more than five unreadable; tiers (healthy, down, a Claude tier with and without its key, the
claude CLI found and not, disabled, a name that needs cleaning, warnings, damaged, invalid, `SARINA_TIERS_FILE`, a URL
with user information and with a bad escape); skills, MCP and policy files (good, damaged, the workspace's); Limbo (unset,
the wrong name, a Windows separator, missing, not a socket, a stale socket, world-writable, open to others, no permission,
no profiles, skipped profiles, more than five, an error code with and without a remedy, an error without a code, a
hang-up); Heimdall (unset, the old variable name, not http, no host, unreachable, unhealthy, the wrong path); the ports
free, one and both held by the case; everything failing at once in the table form. Not a case: a redirect from `/models`
("Differences"). Run Go against Go first: every case agreed with itself.

**Found by these cases, fixed in Rust (Go was right):** a URL with user information (`http://user:pass@host/v1`) was
refused by gohttp ("user information in the URL is not supported"), where Go's client leaves it out of the Host and sends
it as `Authorization: Basic ...` when the request has no Authorization header of its own. That was so for every gohttp
request (chat's model transport, the tier probes, the console's backend probe), not only doctor's. Now as Go
(`gohttp::target`), with Go's checks of the characters and escapes.

### The system cases (2026-11-13)

The system set (`SARINA_SYSTEM=on`, 102 cases): `system_status` for each of the twelve topics with stand-ins for every
program it runs (shell scripts on the case's own PATH that log how they were called and print what the case needs: lines
over the cut, columns over the cut, 3,500 characters with characters of several bytes, bytes that are not UTF-8, nothing,
a failure, a 3 MB output and a child left holding the output open) and with none at all; the boot summary with the login
screen's chain, the slow units outside it, nothing to read; the gaming summary with game mode active, a game Steam launched
(its own pgrep line skipped), gamescope, Ollama holding the card, a line that does not parse; the crashes summary with a
game, a program that is not one, none; an unknown topic, capitals, no topic, the set off, a time zone; the security topic
against a stand-in Heimdall (never the real one on 8930): packages, kernels running and not, the worst holes, settings, what
is missing, held files with every part of their report (entropy, the ELF facts, strings quoted, a head with text aimed at
AI assistants cut inside a character, Limbo's analysis done, failed, not yet), an id shorter than twelve characters,
nothing open, a quarantine that is not JSON, trailing data after the value, the wrong shape, a time that is not one, 500,
not answering, the default address, a hang-up, an answer over 2 MiB, and every kind of address (not loopback, no port,
localhost, ::1, IPv4-mapped, `127.1`, leading zeros, a zone, not a URL, no host, a name); `crash_detail` with a crash record
whose frames are named by a stand-in addr2line (a return address one back, a source line cut at 120 characters, frames in
files that do not exist), by absolute path, missing, not on PATH, seven refused names, nothing recorded, named frames
only, no symbols, no addr2line; `system_fix` refused without `--allow-shell`, each repair, Bluetooth off, an unknown one,
in plan mode; the skills' prefetches (which run with the set off): "status" by keywords for five tasks, an empty task, long
reports, by meaning (the embedding model a stand-in whose vectors come from the words, so no two scores tie; the route's
cache made, read, stale, a named pipe at its name, `XDG_STATE_HOME` and another model), the embedding model failing, and
"security" with Heimdall answering, not answering, both prefetches at once, an id shorter than twelve characters. Two
harness additions: a path the stand-in answers the same way every time beside the scripted model (`routes`), and requests
compared as a set where Go's order is its map's (`unordered`: the route embeds its topics in map order).

**Found by these cases, fixed in Go and Rust both, each with a Go test that failed before**: system_status, crash_detail
and the "status" prefetch kept a command's whole output (64 MiB of output took 576 MiB to read) and waited for a child
left holding the output open, past the 8 s timeout (20 s for a background sleep): now the first MiB, standard error to
the null device, `WaitDelay` 2 s (`30464a4`); a held file's id shorter than twelve characters panicked the security
report (the tool answered "failed internally" and the security-advisor skill's prefetch, which has no recover, ended the
whole command; `30464a4`); the route's cache was read with `os.ReadFile` and written with `os.WriteFile`, so a named pipe
planted at its name held `sarina skill run` for ever (`a334499`: a bounded regular file, replaced by a rename). Fixed in
Rust (Go was right): an IPv4-mapped address was dialled over IPv6 and named as written in the error.

### The math cases (2026-11-13)

The math set (47 cases): the `trachtenberg` tool on every rule (3 to 9, 11, 12), the rule number given first, the
general method, zero, leading zeros, commas, underscores and spaces, 40 digits by 40, a learner's answer right, wrong in
a middle digit, short, not a number, with commas, the nines check catching and missing a slip; refused numbers (empty, a
letter, 41 digits, a full-width digit, a minus sign) and arguments of the wrong type; the set off; with the system set.
SARINA_MATH=auto (and SARINA_CRYPTO=auto) decided from the command line's words, as Go's `cli.Main` decides it for every
command: a multiplication, the method's name, "multiplying", "speed math", nothing to do with it, flags and paths left
out, in a skill run and in resume, and what the variables then are in a shell command's environment.

**Found by these cases, fixed in Go and Rust both, with a Go test that failed before** (`45da0f6`): a multiplier of up to
40 digits whose value wrapped around Go's int to a rule number was worked by that rule: `12 ×
1844674407370955161600000000000000000009` came out as "12 × 9 ... 108", and the exactness check passed because it
multiplied the same 12 × 9.

### The quantum cases (2026-11-16)

The quantum set (58 cases): `quantum_sim` (SARINA_QUANTUM=on) on a Bell pair, every gate (x y z h s sdg t tdg rx ry rz p
cx cy cz ch cp swap ccx cswap), shots (0, negative, past the 100,000 cap, 1e300 and 2^63, which Go's float-to-int
conversion makes the smallest int64 and so no shots at all), qubit counts out of range, as a float, as a string, missing
circuits, unknown gates, bad angles (a zero divisor, `inf`, 1e300), 12 qubits (4,096 states, the list cut at 64) and
501 gates; the set off; with the system and math sets (the tools' order in the request). `sarina quantum`: the circuit as
one argument, as several (joined), on standard input (bytes that are not UTF-8 too, and more than the 64 KiB read), the
qubit count as Go's `fmt.Sscan` reads it (`0x2`, `+2`, `2abc`, `1_0`, 20 digits), `--shots` in both spellings and after
the qubit count (then part of the circuit), `-h`, unknown flags. The shots come from a generator seeded by the clock in
both builds, so the differential leaves the counts out (SHOTS_NORM); testdata/parity/quantum.json checks them with fixed
seeds, with Go's `math.Sin`, `Cos`, `Sincos` and `cmplx.Exp` bit for bit on 453 numbers (huge ones through Go's
Payne-Hanek reduction), the report's number format, `fmt.Sscan` on 40 strings and the final states bit for bit.

**Found by these cases, fixed in Go and Rust both, with a Go test that failed before**: a line of only brackets or commas
(`]`, `,`, `q[]`) panicked Go's parser (index out of range on an empty field list): `sarina quantum 2 "]"` ended with a Go
trace, and the model's call failed as "tool quantum_sim failed internally". Such a line is skipped now, as an empty one is
(`TestLineOfOnlyPunctuationIsSkipped`).

### The reverse cases (2026-11-16)

The reverse-engineering set (54 cases), against a stand-in labyrinth-rea and heimdalld on the case's PATH and the stand-in
Heimdall: `reverse_engineer` with every kind of command (analyze condensed and followed by the program's own functions
from nm, functions, decompile with the functions it calls, network-map with web addresses, host names, IPv4 and IPv6
addresses with and without ports, loopback and unspecified ones left out, Tor addresses and Heimdall's origins, search,
a failing analysis with and without output, a long output cut at 14,000 characters), unknown commands, refused targets
(a leading `-`, `;`, 201 characters), paths inside and outside the analysis folder and the quarantine, through links,
relative, `..`, missing; LABYRINTH_REA_SAMPLES and LABYRINTH_REA; labyrinth-rea missing; the set off; the tools' place
among the other sets in the request. `stage_binary` on the made-up home's program folders (a copy named by its SHA-256,
read-only), links in and out, folders, missing files, outside the roots, twice, without write permission.
`draft_yara_rule` accepted, refused, an answer that is not JSON or has no id, a server error, the base taken from
HEIMDALL_REVIEW_URL, Heimdall unreachable (the rule's `<`, `&` and U+2028 escaped as Go's json.Marshal escapes them);
Heimdall's warnings on the draft passed on one per line (a blank one dropped, U+2028 trimmed as Go's TrimSpace trims it),
warnings that are not text (the answer cannot be read) and `null` (2026-11-24, SAR-5).
testdata/parity/reverse.json: `net.ParseIP` and `SplitHostPort` on 59 inputs, the network map of 15 texts (bytes that are
not UTF-8, exactly 61 and 70 entries), the condensed overview, nm's functions (40, 41, 45), the calls, the cut: 101
comparisons. Mutation run: 11 of 12 caught after the boundaries were added, the other equivalent.

**Found, fixed in Go and Rust both, with Go tests that failed before**: the analysis's output and error output were held
whole (128 MiB of output took 1,664 MiB to read, the cut to 14,000 characters made a []rune of all of it) and a child
left holding them kept the answer for the six minutes the call may run. Now the first 16 MiB of output (a large
program's strings, for network-map), the first 64 KiB of errors, nm's and heimdalld's output bounded too, a child
waited for 2 s (`runBounded`), and the cut counts characters without the []rune (`TestAnalysisOutputIsBounded`,
`TestAnalysisDoesNotWaitForAChildHoldingTheOutput`).

### The council cases (2026-11-16)

The council (83 cases): `sarina council` with two and three local members on the stand-in's own paths (each answers from
its path, the comparison from the same path when the request holds `<answer member=`), `--json` (the time each took left
out), `--no-synthesis`, `--local-only`, `--members` (spaces, capitals), answers with control characters and line
separators cleaned, a local member with `no_secrets` (one secret removed and said so), a failing member whose error echoes
a key (scrubbed), an empty answer, one answer only, nobody answering, a Claude member (with and without its key), remote
members at 192.0.2.1 (declined, no answer on standard input, approved and unreachable, a missing key, the
`max_remote_members` cap), a named and a disabled synthesizer, `--context-file` (missing, past 64 KiB), no question, `-h`,
an unknown flag, no council, SARINA_COUNCIL_FILE with spaces. 22 config files (invalid JSON, type errors, nine members,
negatives, duplicate names in other case, missing fields, unknown kinds, ftp and hostless URLs, a pasted key, remote or
unknown synthesizers, bad and unknown allow_data (refused), a remote member with `all`, defaults and warnings, localhost and loopback spellings, all disabled,
`null`, no members) each through `council status` and a question; a folder at the config's place; `status --probe`
(reachable, 401, 503, unreachable, a Claude member, keys missing, a disabled member skipped). `council_ask` in a chat:
local only, remote approved and declined on standard input, an empty question, 6,000 and 6,001 characters, all members
disabled (no tool), a broken file, its place among every other set. The members are asked at once, so the requests are
compared as a set (`unordered`). No Go fault found; one port difference ("Differences": localhost's address order).
Mutation run: 8 of 8 caught (after the boundary cases were added).

### The insight cases (2026-11-17)

`sarina reflect` and `sarina vault-ingest` (68 cases, beside vault-tidy's 14), against the scripted model in made-up vaults
and homes (the state files under the case's own home). reflect: a first run with and without a stand-in git; an About note
with observations under every heading, a hand-written line, a seen count past int64 (Go's Atoi keeps the largest; seen
again it wraps), evidence seen again, a heading of no kind refined into one, "Forgotten" entries; proposals wrapped in prose
and `<think>`, nested braces, a type error, an empty observation, kinds in every spelling, a quote of two words, one not in
the log, one the vault's gate refuses (a token), an observation of 300 bytes and one cut beside a two-byte letter; `--dry-run`;
`--batch` 2, 0, negative and not a number; `-h`; no vault, a missing one, nothing to read, only her own voice heard back;
the state later, after everything, at a line's minute (TZ=UTC), `null`, broken, a named pipe, a link, elsewhere; the model
refusing (400) and saying nothing usable; a named pipe and a link at the About note; links and a pipe in Talks/, Talks/
itself a link, a vault path with brackets; the owner's name and pronouns (he, she, "émile", "ßam", "x{he}y", a path); time
zones east and UTC; the game gate with a stand-in pgrep (forced and not) and without one. vault-ingest: an inbox of every
kind (front matter, .txt, .pdf, hidden, a folder, too large, empty, a link, a named pipe, a name that is not UTF-8, a link
named .pdf); `--dry-run`; the state holding one, both, a changed hash, `null`, odd values, broken, a pipe, a link,
elsewhere; the model refusing, answering no JSON, an empty title, no points, braces backwards, `<think>`, keys in other
case, a null point; names already taken (by a note and by a link that leads nowhere); the gate refusing; a long file, one of
many bytes and few letters, bytes that are not UTF-8, names with `<`, `&` and `>` (the state's HTML escaping), a title cut
beside a two-byte letter; nothing in the inbox, Inbox/ a link, no vault, a missing one, `-h`, a bad flag, a game running.
Mutation run: 15 of 16 caught after the log and the inbox were widened; the other (the state's nanoseconds) cannot be seen,
since the talk log's times are whole minutes.

### The forge cases (2026-11-17)

The forge (85 cases), its agents and state in the case's own folders (SARINA_FORGE_DIR, SARINA_FORGE_STATE; one case the
defaults under the made-up home), Limbo the scripted agent socket. forge-list plain and `--json`: no folder, an empty one,
agents broken every way Load refuses (no manifest, a broken one, one naming another agent, a link inside, a file past the
bundle, a bad file name, a command no guest runs, a timeout of the wrong type), a capitalised folder and a stray file
skipped, approvals matching and not, `null`, a named pipe, the folder a file, extra words. forge-approve: no name, two, not
a terminal, and at a pty: yes (with spaces), no, nothing typed, a missing, badly named or unusable agent, approvals `null`
or holding others (HTML escaping in the file), the state folder inside the agents folder, the audit log a pipe or a link.
forge-remove: no name, approved and not, missing, `../outside`, the last approval. In a chat: the tools offered (on and
off), forge_list, forge_write (a flat file with literal `\n`, a replacement voiding an approval, every refusal Validate
and Create give, private folders in the files and the command, a file and a folder of one name, purposes too long and
with direction marks, 30 agents already, no write permission, the state inside the agents), forge_run (the bundle each run
sends compared byte for byte: names past 100 bytes split into USTAR's prefix and, without a slash to split at or with a
last part past 100, a PAX record; the manifest's timeout, input.txt, input too large or with NUL, an agent's own
input.txt, the same run twice in one chat, a missing or unusable agent, no shell permission, another profile, Limbo
refusing, failing, the agent failing, no Limbo; the hourly limit from an audit log of 20 recent runs, and one of 19 with
lines Go skips: old, refused, other actions, not JSON, a bad time, a one-digit hour, a number value, a CR; a line of 2 KiB
counted and one past Go's 1 MiB scanner ending the count; the audit log a pipe, a link, a folder). Mutation run: 18 of 23
caught after replacing an agent at the 30-agent limit, a single literal `\\n`, the long lines and an honest near-limit log
were added; the other 5 cannot be reached (names are 120 bytes at most, so neither a cut name ending in a slash nor a
PAX record crossing a power of ten) or are equivalent (a CR is JSON whitespace; `create(false)` is the default). Found by them, fixed in Rust (Go was right): Go's tar writer, asked for PAX, still writes USTAR
where it can (a long name split into the prefix field, no PAX record); Go's os.ReadDir fails a file at open. Create's
temporary folder (`.new-` and a random number) is normalised.

### The last Go commands (2026-11-18)

After the switch the Go build answered only the commands nothing had ported yet; each group below was written as cases
first (`wrapper_cases` ...; `--group NAME` runs one group), run Go against Go, then ported, then run Go against Rust
with no difference, and only then moved into `cli::ported`.

**1. The wrappers** (103 cases, `wrapper_cases`): `system-status` for each of the twelve topics with the system cases'
stand-in programs and with none, capitals and spaces, an unknown topic, none, two, `-h`, a time zone, Heimdall's audit
from the stand-in, long and odd output, standard output closed; `crash-detail` with the stand-in coredumpctl, addr2line
and pacman, an absolute path there and missing, a name not on PATH, spaces around, the seven refused names, nothing
recorded, nothing installed, no and two programs; `system-fix --list`, each repair against stand-in systemctl and
bluetoothctl (never the real ones: the case's PATH is its own folder), capitals, Bluetooth off, nothing installed, a
failing check, an unknown name, a name that is no name, no action, `--list` with more, two actions; `route` and
`route --scores` on four questions against the stand-in embedder (the topics embedded in Go's map order: compared as a
set), no question, only spaces, `--scores` alone, twice, after the question, OLLAMA_HOST, another model, the cache
fresh, stale and a planted pipe, XDG_STATE_HOME, the embedder failing and not answering; `trachtenberg` on every rule,
a learner's answer right and wrong, bad numbers, the 40-digit wrap, an extra argument, too few. Mutation run 7 of 7.

**2. The helper's commands** (32 cases, `helper_cases`): `memory-search` and `voice-chat` against a stand-in
sarina-helpers (SARINA_HELPERS_BIN; it prints the helper's usage when run bare, else logs its arguments and answers): no
helper, the usual call with standard input passed on, no arguments, the helper failing (exit 3) and killed (Go's -1, exit
255), a long answer, a program that is not the helper with and without a reason, SARINA_HELPERS_BIN elsewhere, missing and
a bare name, `-h`, standard output closed, and **standard input a terminal**: Go's commands give the helper the process's own files (`env.Stdin` is
`os.Stdin`), so push-to-talk reads the terminal; the Rust commands do the same (`helpers::passthrough_inherit`), not the
pipes of `passthrough`. voice-chat's `--sarina-bin` given as two words, as `--sarina-bin=`, empty, and a longer flag that
is not it. On purpose: the binary voice-chat names for each turn is the build's own file, so it is now sarina-rs (the
turns' chats run in Rust) where it was the Go build; the cases normalise it. Mutation run 5 of 5.

**3. The fleet** (110 cases, `fleet_cases`; `rust/sarina/src/fleet/`): every case runs with an empty tmpfs of its own
over /var/lib (a new harness option, `tmpfs`: the service's sessions at /var/lib/sarina/sessions are one of fleet-usage's
default folders, and this machine's are readable; the made-up ones go there instead), stand-in agents on the case's PATH.
`fleet-usage`: sessions of every shape (no usage, broken, an array, a folder named .json, links, a dangling link, odd
models: a number, a map, a list, false, empty, null; odd ids, turns and counts: strings, bools, 9.3e18, -1e300, sums
that wrap as Go's int does), days written 3 and 40 days ago (file times, a new harness option `mtimes`), the same session
in two folders newer and at the same time, SARINA_SESSION_DIRS with `~`, the defaults (workspace, home, the service's
folder in the tmpfs), a time zone, a planted pipe, a link to /dev/zero, an unreadable file; `--write` to the default,
XDG_STATE_HOME and `--usage-dir`, over an old record, with a link, a pipe and a folder at sarina.json, the folder a file
or read-only; flags. `fleet-status` text and `--json` (Yggdrasil's keys): records current and stale, every time layout
Go reads and twenty it refuses (made at the case's start, minutes old), hostile records (ids, control and direction
characters, names past 80 characters, 26 limits with every kind of percent, counts past int64, duplicates, a record over
1 MiB, trailing data), `--suggest` with ties and over 100 %, planted pipe and device link, `--json`'s "self" with the
default folders, none, a file, and a stand-in `sarina-service` process running (a new harness option, `spawn`).
`fleet-launch` with each of the eleven agents, at a terminal (y, YES with spaces, n, nothing, the end of input, yep; the
agent then gets the terminal), not at one, exit 5, killed (255), not on PATH (also when asked), not executable,
unsupported, unknown, every argument shape (flags among the words, `--`, a prompt starting with a dash), `--cwd` missing,
a file, a link, empty, prompts of 8,000 and 8,001 characters, with lines, the audit log by default, XDG_STATE_HOME,
existing, and a link, dangling link, pipe or folder at its name. Found and fixed in Go and Rust (Go tests that failed
before, `go/chymaera/fleet/planted_test.go`): a named pipe planted in a session folder held `fleet-usage` for ever, and one
in Omarchy's usage folder held `fleet-status` (and Yggdrasil's Agents item) for ever (now bounded regular files only);
**the audit log was opened through a link planted at its name** (every launch attempt written wherever it led) and waited
for ever on a pipe (now a regular file of its own, else nothing is launched). Fixed in Rust: sarina-rs's standard output
was line-buffered, so `Start this agent? [y/N] ` came out after the launched agent's own output (now written through at once, as
Go's). A Rust test (`tests/fleet_invariant.rs`) keeps Go's rule: nothing but the command table names the fleet, and no
tool definition is a launcher. Mutation run 12 of 13 after one case was added; the other is equivalent (a duplicate
default folder read twice gives the same record).

**4. desktop-audit** (54 cases, `desktop_cases`; `rust/sarina/src/desktop.rs`): made-up application folders through
XDG_DATA_DIRS and the user's, and the system's own /usr/share/applications and /usr/local/share/applications each under an
empty tmpfs of the case's with made-up entries (never this machine's), a stand-in pacman (`-Qi` with wrapped lines,
"None", groups, dependencies; `-Ql` with folders and nested paths) and a stand-in helper for `--model-dir` (the classify
protocol, the prototypes' fingerprint computed in the harness). Entries of every kind (placed, stranded with a
BlackArch token, by description, by meaning, undetermined, NoDisplay, Hidden, Type=Link, no group, a group before it,
CRLF, bytes that are not UTF-8, duplicate keys, shadowed, escapes, a dot file, a subfolder, a .txt), folders with glob
characters and a bad pattern, a planted pipe, a link to /dev/zero, a link, a file over 1 MiB, a folder named .desktop,
an unreadable entry; pacman missing or failing; `--apply` to the default, XDG_DATA_HOME and `--target-dir`, with
`--only-category`, `--min-confidence` (at a score too), over existing files, with a link, a dangling link or a pipe at
an entry's name, the target a file or read-only; `--remove-generated` (markers empty, in a later group, through a link,
a pipe, a .txt; no folder, a file, read-only); `--model-dir` with thresholds below, at and above a score, the cache
(hits, a null label, a score that is not a number, another prototype set, damaged, a pipe at its name, its folder a
file), `--no-cache`, other prototypes, another protocol, the helper dying, no helper, SARINA_HELPERS_BIN; flags.
Found and fixed in Go and Rust (Go tests that failed before: `go/desktop/planted_test.go`,
`go/analysiscache/planted_test.go`): a named pipe named *.desktop held the scan and `--remove-generated` for ever;
**`--apply` wrote an entry through a link planted at its name** (into whatever file it named; now only a regular file
of its own, else the error); a named pipe at the classification cache's name held `--model-dir` for ever (analysiscache
reads a bounded regular file now). Not ported: Go's `EmbeddingScorer` (nothing but Go's tests uses it). Accepted
difference: a pacman description that is not UTF-8 reaches a created entry's Comment as U+FFFD (Go writes its bytes; a
.desktop file must be UTF-8). Mutation run 11 of 11 after the cases were widened (a package whose binaries tie, an
`env VAR=x` program that is also a package, blank lines of different kinds before a second group).

**5. The Argus commands** (112 cases, `chymaera_cases`; `rust/sarina/src/chymaera/`): a stand-in console (a new harness
server, `console`: newline-delimited JSON on a loopback port of the case's own network; the real console's 44700 is
never reached, and a case on the default port finds nothing there) answering each request from the case's list.
`chymaera-console`: status and captures, `--captures`, none, not a list, odd status values, nothing listening, the
default port, ports 70000, 65536 and -1, an empty host, localhost, refused (with an error, none, null, a number), hang-ups,
not JSON, a list, every scalar, extra data and junk after the reply, trailing white space, a cut reply and a whole one
without its newline before the close, an empty line, a reply line at the 16 MiB bound and one byte past it, no answer
(the 5 s deadline; the local port normalised), the token given (with HTML characters), empty, from
CHYMAERA_CONSOLE_TOKEN, from Argus App's file, the file a pipe or a folder, no runtime folder; flags (the token never in
the usage). `chymaera-analyze` on 22 captures (duplicate UIDs that are strings, nested objects and Unicode; frequencies
as integers, floats, exponents past float64 and strings; meta that is not JSON, followed by another value, by junk, by a
number, by an open bracket, by a cut literal, cut itself, a list), `--limit`, refused, nothing listening, `--model-dir`
with the stand-in helper (groups, none, null, refused, no Python, dying). `chymaera-device-info` from standard input and
`--file` (missing, a folder), CRLF, banners, every expectation and version format, `--expected-commit` matching, shorter,
other, without a commit, keys with spaces only. `chymaera-merge-report` against a stand-in git (never a real
repository): the tiers, the default folder, `--upstream-ref`, a link to the checkout, nothing local, no conflict, the
policy budget at 12, 13 and 14, merge-base failing with and without a message, ls-tree failing, no git, the folder
missing or a file. Found and fixed in Go and Rust (Go tests that failed before: `go/chymaera/console/planted_test.go`):
a named pipe planted at Argus App's token file ($XDG_RUNTIME_DIR/argus/token) held every chymaera command for ever (now
a bounded regular file); a reply line was read whole however long it was (now at most 16 MiB: "console sent a reply
longer than ..."). Not ported: the console client's `Ping`, `Help`, `LogTail` and `SessionStart` (nothing but Go's tests
uses them). `gojson` gains `UseNumber` reading (`to_any_use_number`) and where the first value ends (`parse_first_end`).
Mutation run 11 of 11 after boundary cases were added (the reply bound, port 65536, 13 files over the budget, keys with
spaces only).

**6. `mcp list` and `agents list`** (25 cases, `ext_cases`; `rust/sarina/src/cli/extcmd.rs`, over loaders ported
before): not in the list asked for, but they too reached the Go build. MCP definitions from ~/.sarina/mcp.json,
SARINA_MCP_FILE's list (damaged and missing files), the workspace's files ignored and with `--trust-workspace-mcp`,
`--cwd`, read-only servers, the policy's trust switch off, a damaged policy, a linked file, a damaged definition; agent
profiles built in, the operator's (one replacing a built-in, one without a tool list, a broken one, a .txt),
SARINA_AGENTS_DIR, the trust switch off in the operator's and the workspace's policy; the usage and flags. The owner's
signed list is the case's own (SARINA_TRUST_DIR). Mutation run 5 of 5 after a profile without a tool list was added.

**7. `version` and the usage** (62 cases, `usage_cases`; `rust/sarina/build.rs`, `src/cli/version.rs`, the table in
`src/cli/mod.rs`): the last two things the Go build answered. `sarina version` from the Rust build's own stamp (above,
"Differences": the toolchain is the one difference, normalised in these cases; both builds come from one tree, so commit,
time and the uncommitted flag are compared as they are): text and `--json`, `-h`, extra arguments before and after,
`--JSON`, `-json`, an empty one, SARINA_CRYPTO=auto. The command table (`cli::COMMANDS`) gets every command's summary,
Go's `cli.Register` text byte for byte, kept in Go's sort order (a unit test), and Go's `cli.Main` for what is not a
command (`cli::not_a_command`): no command (the usage on standard output, 2), `help`, `-h` and `--help` alone and with
more after them, bytes that are not UTF-8 too (standard output, 0), unknown commands (Go's `%q` of the name, then the
usage, on standard error, 2): capitals, `-help`, `--`, `-`, empty, spaces around, control and direction characters, a
no-break space, an emoji, quotes and backslashes, bytes that are not UTF-8 and a cut UTF-8 sequence, 300 characters,
`--json`, `memory_show`; standard output closed (SIGPIPE, also when ignored by the caller); Heimdall's lock (version and
help answer, the rest refused). Go against Go, then Go against Rust: no difference (the whole differential: 1,741 cases,
none). The harness's report no longer stops on a differing case whose arguments are not UTF-8 (it printed them strictly). The recipes are unchanged: build.rs
runs git itself, as `go build` does (sarina-git's clone has git; the release tarball of packaging/arch has no checkout,
so both builds say "commit unknown"). `.gitignore` now names `go/sarina` and `go/sarina-tone`: sarina-git builds them
in the tree before the Rust build, whose stamp would otherwise count them as uncommitted changes.

After this nothing reached the Go build by command; the one command line still handed over then, a command with an
argument that is not UTF-8, is refused since 2026-11-18 (8) ("The switch"), and `evals/install-dev.sh` (and the nightly
run through it) builds sarina-rs into `~/.local/bin/sarina` since then. Before, it built `go/cmd/sarina` there, so the evals measured the Go build.

### The chat cases (2026-11-12)

chat, resume, skill and memory-review are ported but not moved: sarina-rs runs them only when `SARINA_RS_TRY` names them
(the differential sets `chat,resume,skill,memory-review`) and `cli::chat::needs_go` finds none of the optional tool sets
the port lacks switched on (`SARINA_FORGE` on; the system and math sets are ported since
2026-11-13, the quantum, reverse-engineering, council, crypto, stego and vault sets since 2026-11-16): with one of them the Go build would offer the model tools the
port does not have, so the Go build answers. For these cases the loopback server is the model: the chat completions take
the scripted answers (plain JSON, or a stream of `data:` lines), the context-window discovery's probes (`/api/ps`,
`/api/show`, `/props`, `/v1/models`) get 404. Compared as everywhere: output, exit status, every request (whole bodies:
the system prompt, the tool definitions, the history), every file (the session file, notes, scratchpad, memory, the
review queue); normalised: the session id and a memory proposal's id (random) and times. Covered: one turn, words and
flags, empty and streamed answers, a streamed draft sent back by a claim check, backend errors (500, 404, hang-ups),
tools (read, a refused and an allowed write, a secret file, an unknown tool, bad arguments, two calls, memory_add,
session_search, sarina_doctor, the max-turns stop, the budget stop), the allowlist and no tools, the prompt flags, a
schema, guidance files, plan mode (entered, a plan pending: exit 3), every slash command, skills (/skill, skill list and
run, hidden and unknown ones), interactive conversations (two turns, end of input, /exit, --interactive, the plan
question answered and revised, the memory review at the end proposing an entry), resume (own and broken files, the plan
flags on a session waiting on a plan, flags over a stored session, retired tool names; a file naming an old server and
ids inside a file that cannot name one, refused by sarina-rs on purpose since 2026-12-08), memory-review,
compute tiers (a fall-over to a second tier, /tier, a damaged file), the operator policy (and a damaged one), and Ctrl-C
at the prompt, after a turn (the review still runs), during a one-shot turn and during an interactive turn.

Wider, added before proposing the move (2026-11-12, night; 55 cases): the local time zone (`TZ` east and west of UTC at
once, so one of them is another day than UTC at any hour; a name Go cannot find, an absolute path, an empty `TZ`, a POSIX
string, a zone file of the case's own); bash refused, allowed (output, stderr, exit status), destructive refused, 200 KB
of output with bytes that are not UTF-8, allowed by access tier 3; edit_file after a read; glob and grep; the to-do and
plan tools (a to-do's random id normalised); memory_replace and memory_remove; sub-agents (a built-in profile, an unknown
one, an operator's file); an MCP server (a stand-in in bash's builtins, from `~/.sarina/mcp.json`; a workspace file
ignored and trusted; a missing program; a damaged file; MCP off under `trusted:false`); the policy's safe environment;
workspace skills ignored and trusted; compaction, snipping and a small context window on a resumed 24-message session;
notes every turn and all context management off; every budget flag (tool calls, model calls, session turns, input and
output tokens, cost with prices); the schema's name, strictness and a schema that is not an object; `--system-prompt`,
`--add-dir`, the key by flag and by environment, model and URL flags, `SARINA_TEMPERATURE`, a per-request timeout; a
streamed tool call; a Claude tier behind a local one that fails (with and without its key: both builds stop on the local
tier's error the same way, without reaching the Claude tier; the Anthropic client itself is proved by `anthropic.json`)
and a Limbo tool. The Claude tier cases set `HEIMDALL_REVIEW_URL` to the loopback stand-in, so a grant request (Heimdall's
gate is on wherever `/etc/heimdall/grants.json` exists) can never reach a real Heimdall. Two harness fixes came with them: a sub-agent's
session file and its parent's take the same normalised name, so files sharing a name are now listed in the order of
their contents (the order of their random names made the case flaky); the model stand-in also answers `/v1/messages`.

**Found by these cases, fixed in Rust (Go was right):** the prompt's "Today's date is ..." was the date in UTC in the
port and the local date in Go (`time.Now()` is in `time.Local`). Every chat and service session started between 17:00 and
midnight here (UTC-7) told the model tomorrow's date. `Time::now_local` (the clock with `tz::local_offset`) is what chat
and runkit give the agent now; the time zone cases failed on the old build (3 of 8 at that hour, and every chat case run
across UTC midnight) and pass on the new one.

## The service differential (`rust/parity/service-differential.py`)

Both builds' `sarina service` on the same scripted steps: each scenario starts the Go build's service and then
sarina-rs's (then with `SARINA_RS_TRY=service` and `SARINA_RS_NO_GO=1`; since 2026-11-18 sarina-rs hands nothing to Go), each in a throwaway folder made afresh (the made-up home and
workspace of the CLI differential, whose helpers it imports), with the same flags and environment, on a port the kernel
picks (`--port 0` before the scenario's own flags: never 8899, where the real service listens). Behind it: one loopback
server for the model's chat completions (the context-window probes answered 404) and Heimdall's review and grant-request
API (`HEIMDALL_REVIEW_URL` always points there: a grant request would otherwise go to 127.0.0.1:8930), and Limbo's agent
socket. The steps: requests sent raw on fresh or kept-alive connections, sessions created, chats, resumes and deletes
(the pool's ids and the agent's session ids carried from answer to request), a client hanging up mid-turn, two turns at
once (on one session and on two), bodies of every form (Content-Length, chunked with extensions and trailers,
100-continue, HTTP/1.0, Connection: close, past 8 MiB, one that never arrives), SIGINT and SIGTERM. Compared byte for
byte: every answer (the Date header, the port, times and random ids normalised: the ids numbered in the order they
first appear), the service's stderr and exit status, every request the model, Heimdall and Limbo got, and every file
left (sessions, notes, scratchpads, memory).

The scenarios: the healthz and the pool (HEAD, a query, unknown paths and methods, delete twice); every create check
(missing, empty, blank, missing and file cwd; wrong types of each kind, numbers past int and float64, a top-level array,
null, duplicate keys, keys in any case, trailing data, `~`; the ceiling for shell, write, base_url and api_key; session
and scratchpad folders inside and outside; allowlists empty, named, unknown, duplicated; budgets); chat's checks and
the local /help (in any case, with a resume id), resume ids that are hostile, unknown, too long, of another folder; the
token (missing, wrong, other schemes, case, extra spaces, bytes that are not UTF-8) and the permits from flags and
environment; cwd roots (repeated flags, the environment's list, a link out); the browser guard (rebound names, loopback
forms, IPv4-mapped and IPv6 hosts, no Host in 1.1 and 1.0, Sec-Fetch-Site, Origin of every kind, absolute-form targets,
two Hosts, a malformed Host); 75 odd requests (malformed request lines, methods, versions, header lines, continuation
lines, NUL and non-ASCII values, a 2 MiB header, cut-off heads, cleaned paths and their 307s, escapes, `*` and
`OPTIONS *`, CONNECT, the HTTP/2 preface, bad, duplicate and signed lengths, transfer encodings, Expect, keep-alive and
pipelining, CR/LF after a POST, bodies past 8 MiB and past the 256 KiB drain); tools with Heimdall and Limbo (reads,
writes and bash refused then allowed, memory_add allowed and denied, limbo_profiles); backend failures (500, hang-ups),
the turn limit, a tool budget, no tools; the pool's eviction with resume from disk; session folders of their own; a
session folder that cannot be made (the 500 and its error type); the escalation flags with the grant gate; the command
line (help with secrets in the environment, bad flags, extra words, a host beyond loopback without a token and
with one, ports out of range or
in use, localhost and ::1, the banner with every flag, the `sarina-service` name, Heimdall's lock, SIGINT, SIGTERM
during a turn; the local time zone east and west of UTC). On 2026-11-12: 33 scenarios, 279 steps, no difference (35 and
283 with the time zones, night); a mutation run of the port (10 changes: the
hang-up's cancel, the chunking threshold, the guard's site rule, Connection: close, the drain limit, the LRU, the
Bearer prefix, the permits' default, the resume id, an empty chunk size) caught 9 of 10 (the tenth, dropping the empty chunk-size check, is equivalent: the hex parse refuses an empty size too). CI runs it after the
CLI differential (about five minutes: one case waits out the 30 s body deadline in each build).

Since 2026-12-09 sarina-rs's service alone runs and is compared with the Go service's recorded answers ("The recorded
referee"), in the run's own view and network (the model's stand-in on a fixed port there); `--go` runs both as before.

```bash
python3 -I rust/parity/service-differential.py --rs rust/target/debug/sarina-rs [--only NAME] [--show]
```

## The GUI differential (`rust/parity/gui-differential.py`)

Both builds' `sarina gui` on the same scripted steps, as the service differential (whose scripted servers and helpers it
imports): each scenario starts the Go build's console and then sarina-rs's (then with `SARINA_RS_TRY=gui` and `SARINA_RS_NO_GO=1`; since 2026-11-18 sarina-rs hands nothing to Go),
each in a throwaway folder made afresh, with the same flags and environment, on a port the kernel picks (`--port 0`:
never 8765) and with `--no-browser`. The two scenarios that leave it out find only their own stand-in `xdg-open` on
PATH (or none), so no window is ever opened on my desktop, and no display is needed. The console prints its launch link
with a random token; the steps read it from there and send it as the page does (`X-Sarina-Token`, `?t=`, the cookie).
Behind it: the scripted model (context-window probes answered 404), Heimdall's review API (`HEIMDALL_REVIEW_URL` always
points there), a scripted backend for the console's `/models` probe, and Limbo's agent socket.

The steps: raw requests (the page with its token and cookie, every static file with redirects, conditions and byte
ranges, single and multipart; the guard: Host, Origin, Sec-Fetch-Site, the token, the JSON rule with every media-type
form; odd requests, chunked and 100-continue bodies, bodies past 8 MiB and past the 256 KiB drain, one that never
arrives); every settings patch and its checks; runs answered as JSON and as an event stream (de-chunked for the
comparison: the chunk boundaries depend on timing), the stream re-attached with `?after=`, its keep-alive comment;
approvals of writes (once, for the session, refused, answered twice, unknown, wrong decisions), of a shell command (with
the destructive-command risk), of a plan (approved, revised, rejected); cancel while a run waits for the model or for an
approval; a client that hangs up; one run at a time; backend errors; secrets in prompts, tool arguments and answers;
sessions, file history, the plan, the to-do list, memory and its review (with Heimdall allowing and denying), the
instruction files (read, written, made, refused, through a link, out of their folder, deleted), named pipes planted at
the to-do file and at CLAUDE.md, tiers and the backend probe; the command line (help with a key in the environment, bad
flags, non-loopback hosts, a missing workspace or extra folder, a port in use, localhost and ::1, the banner with every
flag, the `sarina-gui` name, the browser stand-in, Heimdall's lock, SIGINT, SIGTERM with a stream open, the local time
zone east and west of UTC). Compared byte for byte: every answer, stderr and exit status, every request the scripted
servers got, every file left. Normalised: the port, the token, Date headers, times, run, approval and session ids (by
first appearance), a multipart boundary, file times written during a run. Go against Go first: two scenarios read an
event stream's end chunk before it came (the reader now waits half a second after the last event).

Since 2026-12-09 sarina-rs's console alone runs and is compared with the Go console's recorded answers ("The recorded
referee"); `--go` runs both as before.

```bash
python3 -I rust/parity/gui-differential.py --rs rust/target/debug/sarina-rs [--only NAME] [--skip-slow] [--show]
```

**The file history listed in a run's own order** (since 2026-11-13): the console sorts the history newest first by a time
of whole seconds and keeps the session's order among the entries of one second, so a run whose writes straddle a second
lists them in another order than a run whose writes fall in one, in either build (the flake of 2026-11-12, one run in
seven). The step of "a write approved once, then for the session" now checks each run against its own times (newest
first; each second's entries in the order the session file holds them) and then compares the entries as a set
(`history_by_set`); the answer's status, headers and counts stay byte for byte. The other history steps read made-up
sessions with fixed times and stay as they were.

On 2026-11-12 (night): 59 scenarios, 531 steps, 413 comparisons, no difference (about 20 minutes; two scenarios wait out
the 30 s body deadline and the 15 s keep-alive, `--skip-slow` leaves them out). Two harness faults found on the way and
fixed before counting: the console streams the model's answers by default, so the scripted plain-JSON answers ended
every run after one call in both builds (equal, and proving little): the consoles now start with `--stream=false` but
for the streamed scenario, which gets streamed answers and streamed tool calls; and calls scripted with the same id in
one run were refused by the agent as already run (the ids now differ). A mutation run of the port (12 changes: the
guard's site rule, the token check, a media-type parameter named twice, the cookie, If-None-Match, the session-long
grant, a run's own stream, the max_turns bound, cancel, the probe's key, writing through a link, the pipe bound) caught
12 of 12 (the grant only after the call-id fix).

## The ML and voice helper (`packaging/helpers`, 2026-11-18)

The last Python of Sarina's runtime: `python/sarina_helpers` (about 1,200 lines: embeddings, memory search, desktop-audit's
classifier and Argus capture grouping, speech to text, text to speech, audio I/O, the JSON-lines `serve` protocol) is now
`sarina-helpers`, a Rust binary in its own crate beside packaging/voice and packaging/voiced, installed as
`/usr/lib/sarina/sarina-helpers`. The design, the module map and the measurements are in `packaging/helpers/README.md`;
the protocol is unchanged (`packaging/helpers/PROTOCOL.md`).

**Who calls what** (grepped in Go and Rust): `serve` from desktop-audit's `--model-dir` (ping, classify) and
chymaera-analyze's `--model-dir` (ping, group); nothing calls `embed` (kept, as the protocol has it); `memory-search` and
`voice-chat` are the commands of the same names, passed through with the terminal as it is. Nothing else in Sarina,
Labyrinth or Yggdrasil starts the helper.

**What is Rust now, all of it:** ONNX Runtime loaded at run time (`ort` load-dynamic, as sarina-voiced: nothing linked or
downloaded), Hugging Face's `tokenizers` crate (what Python's tokenizers binds), the pooling and cosine arithmetic step for
step as NumPy and Python 3.12's `sum()` do it, CPython's JSON error messages, Python 3.14's argparse (with its colours on a
terminal), Piper through ONNX Runtime with espeak-ng's library loaded at run time, and speech to text through whisper.cpp's
`whisper-cli` instead of faster-whisper (faster-whisper and a CTranslate2 model do not exist on this computer; whisper-cpp
and the ggml model Super+S uses do: no download). Light: 4.5 MB, a server answers its first request in 0.03 s with 38 MB
(the Python: 0.13 s, 71 MB) on the stand-in model; aarch64 builds and tests in CI.

**Proof** (`packaging/helpers/tests/differential.py`, the Python package read from the last commit that had it and run
under the venvs that have its extras): 340 cases, no
difference. serve 264 (byte for byte with the same ONNX Runtime build, then within 6.8e-8 with the system's 1.29:
tolerance 1e-6, the reasoning is in the script), memory-search 34 (stdout, stderr, status), text to speech 9 (WAVs byte for
byte; phonemes identical for 1,221 of 1,228 texts, the rest where piper's own espeak-ng build pronounces differently),
voice-chat 32 (whole sessions with stand-in audio tools, recogniser and agent, the real voice: output, every agent command
line and every WAV played), speech to text 1 (whisper.cpp heard a Rust-spoken sentence word for word). No real
sentence-embedding model is on the computer, so the models are stand-ins (a BERT-shaped one the test makes, the Chatterbox
token-embedding graph); a real one would be the owner's call (all-MiniLM-L6-v2 as ONNX is about 90 MB).

**Differences on purpose** (the README lists them): a request line that is not UTF-8 or longer than 64 MiB is answered
(the Python died or read without end); nesting past 50,000 levels has a fixed message; a lone surrogate reads as U+FFFD;
memory-search skips pipes, dangling links and files over 256 MiB, and prints an exception's text where the Python printed
a traceback; voice-chat's speech to text is whisper.cpp (its `--stt-model-dir` names a ggml model) and its "missing" line
names whisper-cpp and espeak-ng.

**The switch** (2026-11-18): the core's `helpers` runs `/usr/lib/sarina/sarina-helpers` (`SARINA_HELPERS_BIN` names
another). After a week with the Python package as the rollback copy, it left the tree and the packages (2026-11-26), with
the core's way back to it; Go and Rust both start only `sarina-helpers` since then (the Go fixtures in
`testdata/parity/helpers.json` and the CLI differential's stand-ins are a stand-in `sarina-helpers`). Speech to text is
whisper.cpp; faster-whisper is not used.

## sarina-tone (`rust/sarina/src/tone.rs`, `src/bin/sarina-tone.rs`, 2026-11-18)

The last Go program installed: `go/cmd/sarina-tone` with `go/tone` (about 620 lines), how a spoken question sounded
(pace, pitch, loudness, pauses, brightness) against the voice's own usual, for the spoken-question path. It is now the
Rust build's second binary, `sarina-tone`, installed as `/usr/bin/sarina-tone` by all three recipes; the Go one is no
longer built or installed. Its source (`go/tone`, `go/cmd/sarina-tone`, `tone_test.go`) went with the rest of the Go code
on 2026-11-26; `testdata/parity/tone.json` stays (its writer is in the tag `go-final`), and the differential runs by hand
against the Go sarina-tone of that commit (`sh rust/parity/go-sarina.sh OUT sarina-tone`); CI no longer runs it.

**Where, and why there:** a `[[bin]]` in `rust/sarina` beside `sarina-rs`, not a crate of its own like packaging/voice:
everything it needs is already proved there (Go's JSON reading into a struct with its tolerance, `gojson`'s float and
string writing, Go's amd64 `math.Log` for Log10 and Log2, Go's local time zone, `filepath`, `testguard`, Go's error
texts), and the recipes only add `--bin sarina-tone` to the cargo line that builds sarina-rs (one build, one lock file,
nothing copied). The binary is 0.6 MB; only what it uses is linked.

**Callers** (grepped in Sarina, Labyrinth_OS and Yggdrasil): Labyrinth's `labyrinth-sarina-ask` (`packages/tools`
`sarina_voice.rs`: `sarina-tone FILE.wav`, the hint read from stdout, unless Settings turned tone off), Sarina's
`labyrinth-ask-sarina` (`packaging/voice` `ask.rs`: `sarina-tone --pattern` while the vault is searched), and the
desktop integration's "Forget how I sound" (`sarina.integration.conf`: `/usr/bin/sarina-tone --forget`). The stand-ins
in `packaging/voice/tests` and Labyrinth's `parity/cases_voice.py` only fake it. The two files keep their format byte
for byte: `~/.local/state/labyrinth/tone-baseline.json` (`{"n":..,"mean":{..},"var":{..},"count":{..}}`, keys sorted,
Go's floats) and `mood-history.jsonl` (`{"t":UNIX,"mood":"..."}` per line, the newest 600), both 0600 in 0700 folders,
written through `.tmp` and a rename; old files read as Go read them.

**Proof**, written first and run Go against Go before any Rust existed:
- `testdata/parity/tone.json` (`go/tone/tone_parity_test.go`, `tests/parity_tone.rs`): 931 comparisons, every float as
  its bits. ReadWAV on 33 good and broken files (chunk order, odd and oversized chunks, data sizes 0 and past the end,
  other bit depths and channel counts); Analyze on 81 made-up voices read through ReadWAV (integer-only synthesis, so Go
  and the test make the same samples: 300 Hz to 48 kHz, 1 to 3 channels, pitch from 47 to 533 Hz, noise, silence,
  clipping, fragments); the baseline over 34 saved files (measurements exactly on the moods' thresholds, old ones
  without counts, nulls, wrong types, capital and duplicate keys, N and counts at the int64 edge, negative variances,
  values that overflow to infinity and make the save empty, odd keys) and up to 248 measurements each, Mood, every Z,
  Update and the bytes Save writes; the history on 15 files (CRLF, bad lines, keys in other cases, odd moods, the 64 KiB
  line limit of Go's bufio.Scanner on both sides, 605 entries, a byte order mark): what is read and the file after one
  append; Pattern for 768 histories in 8 made-up zones (summer time starting at midnight, half-hour and 45-minute
  offsets) at 16 times each, the 7- and 14-day edges, midnight and the evening hours exactly.
- `rust/parity/tone-differential.py` (CI ran it until the Go code was deleted; by hand since): the Go and Rust programs side by side, 207 cases (349 runs), no
  difference: Go's flag syntax and messages (unknown flags, bad booleans, `-h`, `--`, bytes that are not UTF-8, the
  usage with odd $HOME values and program names), `--forget` (folders, links, errors, no $HOME), `--pattern` (40 made-up
  histories in five real zones and odd files), every recording kind with and without learning, a voice learned over 14
  questions and then heard rushed, tired, animated and usual, saved baselines of every odd kind, save errors (a folder
  in the way, a file in the way, no write permission, stale `.tmp` files, test runs outside their folders), standard
  output or error closed (SIGPIPE as Go dies of it). Compared: stdout, stderr, exit status and every file left (type,
  mode, bytes; the new entry's time written as NOW).
- Mutation run: 24 deliberate changes (limits off by one, a dropped CR, HTML escaping off, the rename check, the
  midnight lookup, chunk padding, a flag's exit status, SIGPIPE, a threshold's `<` for `<=`, ...): 19 caught (three
  after the cases were widened: thresholds hit exactly, syllables 7 to 9 frames apart, a folder two levels under a
  file). The 5 left change no answer (Max's `>` for `>=` on equal values; `e0 <= 1e-9`; the CR before a newline, which
  JSON reads as space anyway) or need root or a race to reach (Remove's choice between unlink's and rmdir's error; a
  folder made between MkdirAll's look and its mkdir).
- Properties (`tests/properties.rs`, the bodies of the fuzz targets `tone_wav` and `tone_files`): any bytes as a
  recording, a baseline file or a history file: no panic; measurements finite; the history read back as written.

**A Go bug, fixed in Go and Rust both:** a baseline file with means but no variances (`{"n":3,"mean":{...}}`, written by
hand or another tool) made Update write into a nil map: sarina-tone panicked (exit 2, a goroutine trace) on every spoken
question from then on and never repaired the file. Now the variances start at zero
(`TestABaselineWithMeansButNoVariancesIsStillUpdated`, which panicked before the fix).

**Not identical:** nothing found. Two limits are known and left: with no program name at all (argc 0) Go panics at start
(its flag package reads `os.Args[0]`), Rust runs with an empty name; and the proof ran on x86_64, where Go's results are
the reference. On aarch64 Go would fuse multiply-adds into FMA instructions and use its pure-Go `Log`, so the Go build
could differ there in a last bit; the Rust build computes the same bits on both (no fusing, amd64's Log written out).

## Why Rust: measured

The Go build (`go build -ldflags "-s -w"`, as the package builds it) against sarina-rs (`cargo build --release`), on my
desktop on 2026-11-12, the same made-up home and workspace for each run (made afresh), a loopback stand-in for the model
that answers at once (so the numbers are Sarina's own work, not a model's), 30 runs of each, interleaved, medians (a minus
is a gain). Peak memory is `wait4`'s maximum resident size of the process, started from a small C launcher (a child
forked from Python carries Python's pages into its own peak).

| What | Go | Rust | Change |
| --- | ---: | ---: | --- |
| `memory-status` (moved earlier), wall time | 7.4 ms | 1.4 ms | −81 % |
| `memory-status`, peak memory | 21.5 MB | 5.2 MB | −76 % |
| `chat "..."`, one turn, wall time | 68.0 ms | 23.7 ms | −65 % (44 ms sooner) |
| `chat "..."`, one turn, peak memory | 23.3 MB | 10.8 MB | −54 % |
| `chat`, a read_file call then the answer, wall time | 70.3 ms | 25.9 ms | −63 % |
| `chat`, a read_file call then the answer, peak memory | 23.5 MB | 11.6 MB | −51 % |
| `service`, start to the first healthz answer | 9.3 ms | 2.9 ms | −69 % |
| `service`, resident memory idle | 23.2 MB | 5.2 MB | −78 % |
| `service`, a new session and a turn with a tool call | 6.3 ms | 6.4 ms | the same (±5 % between runs) |
| `service`, resident memory after 30 / 100 / 400 sessions (the pool keeps 20) | 28.0 / 27.6 / 30.4 MB | 35.5 / 38.4 / 37.5 MB | **+24 to +39 %, worse in Rust** |
| `gui`, start to the first API answer | 7.8 ms | 1.3 ms | −83 % |
| `gui`, resident memory idle | 23.1 MB | 5.7 MB | −75 % |
| `gui`, a run with a read_file call (blocking `POST /api/chat`) | 2.9 ms | 2.7 ms | about the same |
| `gui`, resident memory after 30 / 100 runs | 26.1 / 27.7 MB | 11.1 / 12.0 MB | −57 % (one agent per run, on one thread) |
| `doctor --json` (a stand-in model, two sessions), wall time | 65.5 ms | 10.0 ms | −85 % (55 ms sooner) |
| `doctor --json`, peak memory | 22.8 MB | 8.1 MB | −64 % |
| `chat` with SARINA_SYSTEM=on, a `system_status performance` call (stand-in programs) then the answer, wall time | 72.7 ms | 29.0 ms | −60 % (44 ms sooner) |
| the same, peak memory | 23.8 MB | 11.9 MB | −50 % |
| `chat`, a `crash_detail` call (coredumpctl, addr2line, pacman, journalctl stand-ins), wall time | 70.1 ms | 26.6 ms | −62 % |
| the same, peak memory | 23.6 MB | 12.3 MB | −48 % |
| `skill run` with the "status" prefetch (two topics by keywords), wall time | 77.0 ms | 34.7 ms | −55 % |
| the same, peak memory | 23.5 MB | 11.4 MB | −51 % |
| `chat` with SARINA_MATH=auto ("what is 3459 x 8"), a `trachtenberg` call, wall time | 67.0 ms | 23.6 ms | −65 % |
| the same, peak memory | 23.3 MB | 12.0 MB | −48 % |
| size on disk | 12.0 MB | 6.9 MB (with the system and math sets, 2026-11-13) | −43 % (both are installed while commands still go to Go) |
| `sarina quantum --shots 1000 6 '...'` (2026-11-16), wall time | 6.4 ms | 0.7 ms | −89 % |
| the same, peak memory | 19.4 MB | 13.7 MB | −29 % |

The system and math rows (2026-11-13, night) the same way, inside a user and network namespace of the measurement's own,
the stand-in programs of the CLI differential's system cases on the run's own PATH (so the programs' own time is a shell
script's, the same for both builds), 30 runs of each interleaved; the release builds of the same commits. Before
these, a chat with one of these sets on ran the Go build whole.

The quantum rows: the release builds of sarina-git 1.0.0-125 (the Go build at /usr/lib/sarina/sarina, sarina-rs with
SARINA_RS_NO_GO=1), a 6-qubit circuit of seven gates with 1,000 shots, 30 runs of each after one warm-up, medians.

The GUI rows were measured the same way (night of 2026-11-12, 30 starts of each, interleaved; the runs 100 in a row on
one console, after `/api/clear`). The doctor rows too, later that night, inside a user and network namespace of the
measurement's own (so the ports check and the default addresses reach nothing real), the stand-in answering `/v1/models`
and `/api/ps`; two series of 30, the same medians (64-67 ms against 10.0 ms).

**Worse in Rust:** the busy service's resident memory, by 7-10 MB (the busy console is the other way round: 12 MB against
Go's 28). It levels off (no growth from 100 to 400 sessions, so
not a leak); my guess is glibc's per-thread malloc arenas (a thread per connection), not measured further. Every
interactive or one-shot `sarina` command starts in about a third of the time and half the memory; the model's own time
(seconds) is untouched by either build.

## The Go side

The Go core left the tree on 2026-11-26, after one more week in which the package still installed it and nothing ran
it. Its last commit is the tag `go-final` (GO_REV in `rust/parity/go-sarina.sh`), where it stays browsable;
there is no separate Go repository. That commit's Go also starts only `sarina-helpers` (the Python helper went in the same
commit), so the referee and sarina-rs agree there too.

- **The referee:** `sh rust/parity/go-sarina.sh OUT` builds that commit's `go/cmd/sarina` with the current `VERSION` put over
  the old one (`OUT sarina-tone` builds `go/cmd/sarina-tone`); nothing is installed. It needs Go 1.27 and the full history.
  Its answers to the CLI, service and GUI differentials are recorded in `testdata/parity-recorded/` ("The recorded
  referee"), so CI no longer builds it for the tests: the build is for re-deriving a recording by hand, for the
  workflow's `referee` job (started by hand) and for the sarina-tone differential, which runs by hand with both builds.
- **The fixtures** in `testdata/parity/` and `rust/sarina/src/tools/defs.json` were written by that commit's Go tests and are
  read as they are by the Rust tests. To write one again from Go (new inputs for the Go code), check `go-final` out
  elsewhere and run `SARINA_PARITY_UPDATE=1 go test ./... -run Parity` in its `go/`, then copy the file over. A deliberate
  change of sarina-rs's answer, which Go cannot write, is a reviewed hand edit of the case in the fixture ("The recorded
  referee", the fixtures).
- **On purpose:** the referee is built from an archive of that commit, so its `sarina version` names no commit (`unknown`,
  no time); the CLI differential's version cases compare everything else (the build stamp is the Rust unit tests').

## Running the tests

Every build, test and fixture run goes under a memory cap (a fixture writer once took 26 GB and the kernel's OOM killer
took the editor with it):

```bash
CAP="systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0 nice -n 19"
cd rust
$CAP cargo test -j4 --offline --features testhook     # every fixture, the properties, the fuzz bodies
$CAP cargo clippy -j4 --offline --all-targets --features testhook -- -D warnings   # and once without the feature
$CAP cargo build -j4 --offline -p sarina --features testhook --bin sarina-rs       # the differentials' build
cd .. && RS="${CARGO_TARGET_DIR:-rust/target}/debug/sarina-rs"
$CAP python3 -I rust/parity/cli-differential.py --rs "$RS" --jobs 4      # against the recordings ("The recorded referee")
$CAP python3 -I rust/parity/service-differential.py --rs "$RS"
$CAP python3 -I rust/parity/gui-differential.py --rs "$RS"
sh rust/parity/go-sarina.sh /tmp/sarina-go                # by hand: the Go referee, from the pinned commit ("The Go side")
$CAP python3 -I rust/parity/cli-differential.py --go /tmp/sarina-go --rs "$RS"       # both builds side by side
sh rust/parity/go-sarina.sh /tmp/sarina-tone-go sarina-tone && (cd rust && cargo build --bin sarina-tone)
$CAP python3 -I rust/parity/tone-differential.py --go /tmp/sarina-tone-go --rs "${CARGO_TARGET_DIR:-rust/target}/debug/sarina-tone"
```

No test sees the account's own Sarina. Every test binary, the tarot program's too, gets a made-up home and XDG folders
before `main` (`tests/common/home.rs`, brought in by `mod common;`), and a build for tests refuses the account's real
folders wherever they are named (`src/testguard.rs`). The environment is one for all threads, so in a file with several
tests a variable is set before `main` (`before_main!`) or by a test that runs in a process of its own (`alone!`,
`tests/common/alone.rs`). `tests/home_guard.rs` reads the tests' source and fails where one of these is missing.

Never set `RUST_MIN_STACK` around cargo: rustc reads it too (a small value made it crash on 2026-11-11).
