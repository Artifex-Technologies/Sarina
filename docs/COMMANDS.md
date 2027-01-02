# Running Sarina: build, settings, commands

The short version is the [README](../README.md).

## Requirements

- Rust (stable, 1.87 or newer) and cargo to build. The crates are pinned in `rust/Cargo.lock`.
- A model server that speaks the OpenAI chat-completions API with tool calling.
  Tested with Ollama and `qwen3`. Ollama defaults to a 4096-token context, which is too small:
  Sarina needs at least 8k tokens (16k recommended). Raise it with a Modelfile line
  `PARAMETER num_ctx 16384` or `OLLAMA_CONTEXT_LENGTH=16384`, or tell Sarina the real size with `--context-window`.
- For finding notes by meaning: the small `nomic-embed-text` model in Ollama (about 270 MB, loaded only while searching).
- Optional, for the ML/voice helper (`sarina-helpers`, Rust): `onnxruntime-cpu` (loaded at run time), and for
  `voice-chat` `whisper-cpp`, `espeak-ng` and `alsa-utils`.
- Linux is the reference platform.

## Build and run

```bash
rust/scripts/nicecargo.sh build --release --locked --bin sarina-rs   # nice 15: never competes with a game
rust/scripts/nicecargo.sh test --locked
cp rust/target/release/sarina-rs ./sarina

export OPENAI_BASE_URL=http://127.0.0.1:11434/v1   # Ollama
export OPENAI_API_KEY=local-token
export OPENAI_MODEL=qwen3

./sarina chat "Summarise the layout of this directory." --cwd .
./sarina chat --interactive --cwd .
./sarina chat "Create NOTES.md with one line" --cwd . --allow-write
```

The same binary answers to `sarina-gui` and `sarina-service` when started under
those names (the Arch package installs them as symlinks), or run
`sarina gui` / `sarina service`.

## Settings

Read from the environment (Labyrinth keeps them in `~/.config/labyrinth/sarina.env`):

| Variable | What it does |
| --- | --- |
| `OPENAI_BASE_URL`, `OPENAI_MODEL`, `OPENAI_API_KEY` | the model server and model |
| `SARINA_TEMPERATURE` | sampling temperature; 0.6 for Qwen3 (at 0 thinking models repeat themselves until they time out) |
| `SARINA_REQUEST_MAX_TOKENS` | the most one reply may produce, so a runaway reply ends instead of timing out (6000) |
| `SARINA_VAULT` | her notes folder |
| `SARINA_SEMANTIC=on` | find notes by meaning as well as by words (needs `nomic-embed-text`) |
| `SARINA_SYSTEM=on` | the `system_status` and `crash_detail` tools (read-only), and `system_fix` (named, reversible user-level repairs; needs `--allow-shell`) |
| `SARINA_REVERSE=on` | the sandboxed `reverse_engineer` and `stage_binary` tools (needs `labyrinth-rea`) |
| `SARINA_CRYPTO=on` or `auto` | the `crypto_*` and `stego_*` tools; with `auto` only for a question that asks for them (the question's own words: never a flag's value or a session id; for a spoken question what was said, which the voice program passes in `SARINA_SAID`), and for a resumed conversation that already used them |
| `SARINA_MATH=on` or `auto` | the `trachtenberg` tool; `auto` as above |
| `SARINA_FORGE=on` | the agent forge tools (needs Limbo and its `agent-run` profile) |
| `SARINA_LIMBO_SOCKET` | Limbo's agent socket (`/run/limbo/agent.sock`) |
| `SARINA_PRIVATE_DIRS` | folders no file tool may read, list, search or write (`:`-separated, `~` allowed) |
| `SARINA_HELPERS_BIN` | another ML/voice helper program instead of `/usr/lib/sarina/sarina-helpers` |

## Commands

`sarina --help` lists everything; `sarina <command> -h` shows flags.

| Command | What it does |
| --- | --- |
| `chat`, `resume` | run a prompt once, hold a conversation, or continue a saved session |
| `gui` | web console on 127.0.0.1:8765 |
| `service` | HTTP integration service on 127.0.0.1:8899 |
| `doctor [--json]` | read-only checkup of the whole setup (model backend, sessions, tiers, config files, Limbo, Heimdall); exit 1 on any FAIL; the model can call it as the `sarina_doctor` tool |
| `council QUESTION`, `council status [--probe]` | ask several models the same question and compare the answers; local members answer directly, online ones (Claude, Gemini, ChatGPT, ...) only after you confirm the exact text; also the `council_ask` tool when a council is configured; see `docs/ECOSYSTEM.md` section 9 |
| `tiers status` | show compute tiers and whether each is reachable |
| `skill list`, `skill run NAME [ARGS]` | skills: list them (with their source and whether the model may start them), or run one |
| `mcp list`, `agents list` | show configured MCP servers and subagent profiles |
| `memory-status`, `memory-show`, `memory-review*` | curated memory and its review queue |
| `session-search`, `memory-search` | lexical and semantic search over saved sessions |
| `limbo-profiles`, `limbo-validate` | run commands in a disposable Limbo guest |
| `system-status TOPIC`, `crash-detail PROGRAM` | how the computer is doing (performance, network, disk, logs, services, hardware, crashes, boot, audio, kernel, gaming, security), and the latest crash of one program (read-only) |
| `system-fix --list`, `system-fix ACTION` | the named repairs the `system_fix` tool can do (restart the audio, restart Bluetooth): fixed commands at user level, each with a check afterwards |
| `open-app WHAT WAS SAID` | open the installed apps a sentence asks for, when it asks for nothing else ("open Steam"); the voice program runs it first |
| `route QUESTION` | what to look up before answering a spoken question, decided by meaning |
| `vault-init`, `vault-search`, `vault-lint` | her notes: starting folders, search (words and meaning), broken links |
| `forge-list`, `forge-approve NAME`, `forge-remove NAME` | the agents she wrote; approving needs you at a terminal |
| `chymaera-console`, `chymaera-device-info`, `chymaera-merge-report`, `chymaera-analyze` | Argus App and Argus firmware (Flipper Zero) advisories, read-only (the command names predate the rename from Chymaera Zero) |
| `fleet-usage`, `fleet-status`, `fleet-launch` | agent-fleet usage and a confirm-first launcher |
| `desktop-audit` | audit and repair the application menu (report only unless `--apply`) |
| `voice-chat` | push-to-talk voice conversation (needs the helper) |

## Service and GUI

`sarina service` implements the integration contract other repos depend on
(bearer auth, `/healthz`, `POST /v1/sessions`, `/chat`, `DELETE`); see
`docs/spec/05-gui-service.md`. Callers cannot raise shell/write/backend
permissions above what the operator allowed, and the service is loopback-only:
a `--host` that is not a loopback address is refused, with a token or without
one. `sarina gui` is loopback-only with Host/Origin checks and a per-launch
token, streams events, supports cancel, and asks for approval before write or
shell tools.
