<p align="center"><img src="docs/icon.png" width="112" alt="Sarina icon"></p>

<h1 align="center">Sarina</h1>

<p align="center">An assistant that lives on your own computer. It answers by voice and text, looks after the machine,<br>
and asks before it changes anything.</p>

<p align="center"><sub><b>S</b>ystemic <b>A</b>rtificial <b>R</b>easoning &amp; <b>I</b>ntelligent <b>N</b>etworked <b>A</b>ssistant</sub></p>

<p align="center">
  <a href="#try-it">Try it</a> ·
  <a href="docs/FEATURES.md">Everything Sarina does</a> ·
  <a href="docs/COMMANDS.md">Commands and settings</a> ·
  <a href="docs/SAFETY.md">Safety</a> ·
  <a href="docs/BUILDING.md">Tests and packages</a>
</p>

<p align="center">
  <a href="https://github.com/Artifex-Technologies/Sarina/actions/workflows/rust.yml"><img src="https://github.com/Artifex-Technologies/Sarina/actions/workflows/rust.yml/badge.svg" alt="rust"></a>
  <a href="https://github.com/Artifex-Technologies/Sarina/actions/workflows/packaging.yml"><img src="https://github.com/Artifex-Technologies/Sarina/actions/workflows/packaging.yml/badge.svg" alt="packaging"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MPL--2.0-blue.svg" alt="License"></a>
</p>

<p align="center"><img src="docs/pictures/conversation.png" width="860" alt="A conversation: Sarina wants to run a command and waits for Allow once or Deny"></p>

Sarina is made for [Labyrinth OS](https://github.com/Artifex-Technologies/Labyrinth_OS) and
[LykanOS](https://github.com/Artifex-Technologies/LykanOS). **The model runs at home:** by default that is Ollama on this computer. A
bigger machine of yours, or Claude, takes over only when you have set it up. On Labyrinth OS, Sarina is optional and comes from Agora,
the app store.

## What Sarina does

- **Talks with you.** Super+S: hold it for one question, tap it for a conversation.
- **Finds out what is wrong with the computer**, from the network to a crashed program, and explains it in plain words.
- **Knows games on Linux:** Proton, launch options, mods, controllers. While a game runs, background jobs stay off the graphics card.
- **Reads what [Heimdall](https://github.com/Artifex-Technologies/Heimdall) found** and says what to do first, with the exact commands.
- **Remembers** in a folder of ordinary Markdown notes that you can read and change.
- **Learns skills** from Markdown files, and connects to MCP servers you choose.
- **Writes small programs**, which run only in a throwaway machine, and only after you approved them.

## What Sarina may not do

- **Nothing is changed by default.** Writing files and running commands are off until you allow them.
- **A spoken question changes nothing** on the computer, apart from Sarina's own notes. You get the command instead.
- **Your private folders stay closed**, once you have named them. Secrets are blanked from answers.
- **An answer is checked against what really happened** before it counts as finished. If it claims a
  change that no tool made, Sarina has to correct it.

What stands behind each of these is in the [safety model](docs/SAFETY.md).

## What it looks like

<p align="center"><img src="docs/pictures/memory.png" width="860" alt="Sarina's notes drawn as a tree, with the ones in use lit up"></p>
<p align="center"><sub>The notes as a tree. What Sarina is looking at right now is lit.</sub></p>

The window is part of the [Yggdrasil](https://github.com/Artifex-Technologies/Yggdrasil) desktop. Without it, there are the terminal
and a page in the browser (`sarina gui`).

## Try it

You need Rust and a model server with tool calling, such as [Ollama](https://ollama.com) with `qwen3`; vLLM, LiteLLM,
and llama.cpp speak the same language. Give the model at least 8k tokens
of context, better 16k: Ollama's own default is too small.

```bash
(cd rust && cargo build --release --locked --bin sarina-rs) && cp rust/target/release/sarina-rs ./sarina

export OPENAI_BASE_URL=http://127.0.0.1:11434/v1 OPENAI_API_KEY=local-token OPENAI_MODEL=qwen3
./sarina doctor                                   # what is set up, and what is missing
./sarina chat --interactive --cwd .               # a conversation; reads only
```

`--allow-write` and `--allow-shell` give more. Look at what Sarina proposes before you say yes, and keep it away from
systems that are not yours. The service and the browser page answer on this computer only.

## More

| | |
| --- | --- |
| Other machines and Claude as helpers | [Compute tiers](docs/FEATURES.md#compute-tiers) |
| What Sarina may do, step by step | [The access ladder](docs/ACCESS_LADDER.md) |
| The programs Sarina writes | [The agent forge](docs/AGENT_FORGE.md) |
| The notes | [The vault](docs/VAULT.md) |
| For other programs | [Contracts](docs/CONTRACTS.md) and the [ecosystem](docs/ECOSYSTEM.md) |
| Why Rust | [What it brought, measured](docs/RUST_MIGRATION.md) |

<details>
<summary><b>The Artifex Ecosystem</b></summary>

| Repository | What it is | Sarina's part |
| --- | --- | --- |
| [Labyrinth_OS](https://github.com/Artifex-Technologies/Labyrinth_OS) | the gaming-focused OS (CachyOS base) | packages her (optional), voice, crash helper, daily check-up |
| [Yggdrasil](https://github.com/Artifex-Technologies/Yggdrasil) | the desktop (panel, Fylgja, Settings, Agora, Minos, compositor) | Super+S, Settings > Sarina's agents |
| [LykanOS](https://github.com/Artifex-Technologies/LykanOS) | the security edition (formerly Chymaera OS) | hosts her for security work |
| [Heimdall](https://github.com/Artifex-Technologies/Heimdall) | the security watcher | watches her sessions, reviews what she keeps, signs her behaviour files, can contain her; she reads its findings |
| [Limbo](https://github.com/Artifex-Technologies/Limbo) | disposable virtual machines | where her validation runs and agents execute |
| [Argus_App](https://github.com/Artifex-Technologies/Argus_App), [Argus_Firmware](https://github.com/Artifex-Technologies/Argus_Firmware) | Flipper Zero desktop console and firmware (formerly Chymaera Zero) | read-only advisories, local control API |
| [Kairos](https://github.com/Artifex-Technologies/Kairos) | frame generation for games | none (works without Sarina) |
| [Daedalus_CAD](https://github.com/Artifex-Technologies/Daedalus_CAD), [Icarus](https://github.com/Artifex-Technologies/Icarus) | CAD and vehicle tuning apps | none today |

The integration contract, ports and rules are in [docs/ECOSYSTEM.md](docs/ECOSYSTEM.md) and
[docs/spec/00-must-preserve.md](docs/spec/00-must-preserve.md). Hardware writes always need a human;
`fleet-launch` is CLI-only and never a model tool.

</details>

## Where Sarina comes from

Sarina began as a fork of [ClawCode](https://github.com/HarnessLab/claw-code-agent), and I thank that project and its contributors.
ClawCode has no license, so the core was written again from scratch without its code, and none of the old code is left in the tree:
[NOTICE.md](NOTICE.md) and [docs/PROVENANCE.md](docs/PROVENANCE.md) show how that was checked. Sarina is not affiliated with or
endorsed by Anthropic.
