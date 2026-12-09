# The Go build's recorded answers

What the Go build of `go-final` answered to every case of the three differentials (`rust/parity/cli-differential.py`,
`service-differential.py`, `gui-differential.py`), recorded once; sarina-rs is compared with these files on every run.

- `cli/GROUP/NAME.json`, `service/NAME.json`, `gui/NAME.json`: one case each. `"from": "go"` is the Go build's answer;
  `"from": "sarina-rs"` with a `changed` reason is an answer I changed on purpose.
- `shared/`: the texts, tool definitions, tool lists and configuration blocks many cases repeat, kept once.

No file here is edited by hand. To change an answer on purpose: `--regen "CASE NAME" --why "ROW-1: why"`; to ask the
Go build again: `--record --go PATH`. Both are described in `docs/RUST_PORT.md`, "The recorded referee".
