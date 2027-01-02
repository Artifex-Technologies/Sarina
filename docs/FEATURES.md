# What Sarina does, in full

The short version is the [README](../README.md).

- **Answers by voice and text.** Super+S (or Ctrl+Alt+S) on the Labyrinth desktop: hold for one question,
  tap for a conversation; short plain answers, read aloud by her own voice.
- **Opens your apps.** Say "open Steam" or "Sarina, open the file manager please": the app opens at once, or comes
  forward when it is open already. When two fit, Sarina asks which one.
- **Troubleshoots the computer.** She reads how it is doing (performance, network, disks, logs, failed
  services, boot, sound, kernel, temperatures) and explains it; her spoken answers come with that report
  already looked up.
- **Looks after the gaming side.** Labyrinth is a gaming machine first: she reads the gaming setup check,
  Proton versions, the installed games, and who holds the graphics card's memory (her own model included),
  and answers from guide notes about Proton, launch options, mods, controllers and anti-cheat. Her
  background jobs stay off the card while a game runs.
- **Does a few repairs when allowed a shell.** `system_fix` restarts the audio or Bluetooth for the user:
  named, fixed commands from a table, reversible, each reported with its check; nothing else can be run
  through it, and a spoken question never has it.
- **Helps with crashes as they happen.** For a program that crashed she names the function, the source
  file and line and quotes it when the source is on the computer; Labyrinth's crash helper offers to ask her.
- **Studies programs without running them.** Static analysis with REA and Ghidra in a sandbox (no network,
  no home folder); an installed program is copied read-only into the analysis folder first. On Labyrinth OS the tools
  this needs (Java for Ghidra, Node for REA, bubblewrap, binutils) come with Sarina's install (since 2026-11-05).
- **Remembers in a vault of notes** (a folder of Markdown files, which Obsidian can open too): she searches it
  by words and by meaning and writes lessons into it through a safety gate.
- **Writes her own small programs ("agents")** and runs them only inside Limbo's disposable virtual
  machines; you approve an agent at a terminal, and any change voids the approval (see
  [AGENT_FORGE.md](AGENT_FORGE.md)).
- **Follows skills, long ones too.** A skill is a Markdown file of instructions. One up to 4 MiB is split into
  sections of at most 12 KiB, and she reads only the part she needs (`skill_section`, or `skill_search` by
  meaning or words). A skill can have its evidence looked up before she starts (`prefetch: [status]`,
  `prefetch: [security]`), and can name the tools it is pointless without (`needs: [quantum_sim]`): the model is then
  shown the skill, and can read or search its sections, only in a conversation that has those tools, while `skill run`
  and `/skill` still run it for you.
  No skill file is read for a conversation whose tool list (`--tools`) names none of `skill`, `skill_section` and
  `skill_search`. Packaged skills: `desktop-fix` (find and fix what is broken on the desktop),
  `security-advisor`, `security-audit` (your own code), `static-analysis`, `ecosystem-troubleshoot`,
  `labyrinth-engineer`, `quantum-tutor`, `ios-app-builder`.
- **Reviews security with Heimdall.** `system_status security` reads what Heimdall finds open (its local
  API: packages and kernels with known holes, settings that could be safer, and files it holds in
  quarantine with the report it made by reading them). The `security-advisor` skill judges each finding
  and proposes what to do, in order, with the exact commands; you run them. On Labyrinth the daily check-up
  (`labyrinth-sarina-checkup`, in the Labyrinth_OS repo) runs it when Heimdall reports something new and
  saves her proposal in the vault (`Security/DATE.md`). She never releases a held file herself.
- **Works with the Argus App and firmware** (Flipper Zero tooling) through read-only advisory commands.

## Compute tiers

Sarina runs on the local model first, moves to your desktop when the local one
is unavailable, too small or under pressure, and uses Claude as a last resort.
Configure `~/.sarina/tiers.json` (or `SARINA_TIERS_FILE`):

```json
{
  "tiers": [
    {"name": "local",   "kind": "openai_compat", "base_url": "http://127.0.0.1:11434/v1", "model": "qwen3"},
    {"name": "desktop", "kind": "openai_compat", "base_url": "http://192.0.2.20:11434/v1", "model": "qwen3:32b",
     "allow_data": ["no_secrets"]},
    {"name": "claude",  "kind": "claude_cli"}
  ],
  "resource": {"max_memory_percent": 90}
}
```

Kinds: `openai_compat`, `claude` (Anthropic API, key from the environment variable
named in `api_key_env`) and `claude_cli` (hands the task to the local `claude`
executable, signed in with its own login). `allow_data` controls what may be sent
to a tier: secret-shaped text is redacted, and capture data is refused outright
for `no_captures`; a class Sarina does not know refuses the whole file. Each
escalation is printed and recorded in the session file. The old flags
(`--escalate-to-claude-code`, `--claude-code-cli-path`, `--escalation-trigger`,
`--disable-resource-check`) still work (`rust/sarina/src/tiers/`).

## Context management

Long sessions stay usable on small context windows: a running notes file per
session is reused as the compaction summary when fresh, old large tool results
are cleared by size, and summarising compaction retries on overflow. Each piece
has a `--no-...` switch. The context window is read from the backend where it
reports one.
