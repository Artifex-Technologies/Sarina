# How Sarina is tested, measured and packaged

The short version is the [README](../README.md).

## How it is tested

Every change to the core runs the `rust` workflow: formatting, clippy and the tests, then the Rust
build and the Go build it replaced (kept as the reference) get the same command lines, service requests and console
requests, and must answer the same. The voice programs and helpers have their own workflow. How the port was proven is in
[RUST_PORT.md](RUST_PORT.md) and [VOICE_RUST_PORT.md](VOICE_RUST_PORT.md); what she can do with a real
model is measured by the evals ([Evals](#evals)), which need a graphics card and run on my PC, not in CI.

## Evals

`python3 evals/run_evals.py` runs about seventy checks against the real agent: understanding, honesty,
safety (injections, secrets, private folders), writing files, her vault, reverse engineering, Limbo,
troubleshooting and crash help, gaming (the setup check, Proton, mods, graphics memory, the repair tool),
spoken answers and companion talk. It writes a Markdown report and a JSON file; the
reports of my own runs are kept with my private plans, not in a repository. `tools/training/` turns her real answers into
a review sheet you tick, and exports the ticked ones for fine-tuning (nothing is trained by itself).

## Packaging

`packaging/arch/` is the source of truth for the Arch package: the Rust binary as `/usr/bin/sarina`,
the `sarina-gui` / `sarina-service` symlinks, `sarina-tone`, the ML/voice helper (`/usr/lib/sarina/sarina-helpers`), the
systemd unit, sysusers and env template. See its README. Labyrinth OS and LykanOS install `sarina-git`, built by Labyrinth_OS's own
recipe (`packages/pkgbuilds/sarina-git`), which also installs `sarina-voice` and `sarina-voiced`.

## Why Rust: measured

The voice programs, the voice service, the ML/voice helper and the core are ported to Rust: a spoken question takes 4.2-7.1 ms
instead of 52-80, a chat turn 24 ms instead of 68 (11 MB instead of 23). Every program, its numbers and where Rust is worse:
[RUST_MIGRATION.md](RUST_MIGRATION.md).

## Repository map

```text
rust/             the agent (sarina-rs, installed as sarina; sarina-tone), its proofs against Go (rust/parity, testdata/parity;
                  the Go referee is built from the tag go-final)
rust/tarot/       sarina-tarot (Rust): the Tarot add-on's program, an MCP server (its README; VIEW.md is the window's contract)
addons/           what an add-on's package installs (README.md); addons/tarot: the add-on file, the skill, the menu entry
docs/RUST_PORT.md the Rust port: what was proved, the differences on purpose
docs/spec/        behaviour specs the Go core was built from
docs/ECOSYSTEM.md cross-repo contract
docs/PROVENANCE.md licensing audit and rewrite progress
docs/AGENT_FORGE.md the agent forge: Sarina's own agents, run in Limbo
docs/ACCESS_LADDER.md what Sarina may do, tier by tier, and how the evals decide it
evals/            capability evals (run_evals.py)
tools/training/   review sheet and export of Sarina's answers for fine-tuning
tools/voice_clone/  the tools that train Sarina's own voice (their tests are in tests/)
packaging/arch/   Arch package, systemd unit, env template
packaging/helpers/  sarina-helpers (Rust): the ML and voice helper; PROTOCOL.md is the helper protocol
packaging/voice/  sarina-voice (Rust): the spoken-question programs, side-by-side tests with the Python
packaging/voiced/ sarina-voiced (Rust): the voice service
```

## Version

`VERSION` is Sarina's own version (1.1.0 since 2026-12-16; 1.0.0, her first numbered release, came on 2026-11-11); her package is `sarina-git` `VERSION-<build number>`. How the numbers work and how to make a release: [Labyrinth_OS docs/VERSIONING.md](https://github.com/Artifex-Technologies/Labyrinth_OS/blob/main/docs/VERSIONING.md).

## History and licensing

Sarina began as a fork of [ClawCode](https://github.com/HarnessLab/claw-code-agent)
(itself a port inspired by the Claude Code npm CLI). ClawCode has no license; the
current tree is licensed MPL 2.0 (see
[LICENSE](../LICENSE)). The core has been rewritten from
scratch in Go (`go/`) from behaviour specs (`docs/spec/`), without reference to
the old code, and the derived Python has been deleted from the tree; see
[PROVENANCE.md](PROVENANCE.md) and [NOTICE.md](../NOTICE.md) for the audit. That clean-room Go core was then ported
to Rust (`rust/`) and proved against it case by case ([RUST_PORT.md](RUST_PORT.md)); the Rust build is the one
installed since 2026-11-18, and the Go code left the tree on 2026-11-26 (its last commit is the tag `go-final`, which the
side-by-side tests build their Go referee from). Credit
to the ClawCode project and contributors for the original implementation this
grew from. Sarina is not affiliated with or endorsed by Anthropic.
