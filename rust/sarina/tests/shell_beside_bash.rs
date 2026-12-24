//! The shell parser beside the real bash. The guards of the shell tool see only what `shellparse::parse` lists, so a
//! command that bash runs and the parser does not list passes every one of them. This test makes random command lines of
//! the pieces where bash's own reading is hard to follow (arithmetic, here-documents, comments, lists, subscripts,
//! quotes, substitutions, compound commands, continued lines), runs each one with the real bash, and compares: every
//! command bash ran must be in the parser's list, name and words, unless the parser refused the line; and every file a
//! redirection made must be the target of one it lists.
//!
//! Bash runs in bubblewrap: no network, a made-up home, nothing of the machine but `/usr`, read only. PATH names no
//! folder, so no program can start: `command_not_found_handle` writes down what would have (its status is 1 for a name
//! that starts with `f`). Where there is no bash or no such sandbox the test says SKIPPED and passes, unless
//! SARINA_CHECKS_NEED_SANDBOX is 1, as CI sets it: then it fails.
//!
//! The parser follows bash 5.3, and an older bash reads some of the random lines in another way: with one of those the
//! differences are printed and only the fixed lines of `a_line_after_the_hard_places_is_listed` can fail.
//!
//! The lines are the same on every run. SARINA_BASH_TRIES makes more of them and SARINA_BASH_SEED others:
//! `SARINA_BASH_TRIES=100000 cargo test --release --features testhook --test shell_beside_bash -- --nocapture`.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sarina::shellparse::{self, Word, DYN};

/// Runs the cases it reads (each ended by a NUL byte) and prints what they ran: records ended by `\x1e`, their parts
/// divided by `\x1f`: the case's number and the command's words, or `w`, the number and a file it made. A line break
/// in a word is written as `\x1d`: bash would write the record in two pieces there, and another command between them.
/// Each case has a folder of its own; what one leaves running in the background ends with the sandbox.
const DRIVER: &str = r#"
ulimit -c 0
command_not_found_handle() {
  local IFS=$'\x1f'
  local said="$CASE$IFS$*"
  printf '%s\x1e' "${said//$'\n'/$'\x1d'}" >> /tmp/log
  [[ $1 != f* ]]
}
export -f command_not_found_handle
export CASE FUNCNEST=4
shopt -s nullglob dotglob
mapfile -d '' -t cases
for CASE in "${!cases[@]}"; do
  mkdir "/tmp/w/$CASE" && cd "/tmp/w/$CASE" || exit 1
  PATH=/none /usr/bin/timeout -s KILL 0.3 "$BASH" -c "${cases[CASE]}" </dev/null >/dev/null 2>&1
done
cd /tmp/w
for f in */*; do printf '%s\x1e' "w${f%%/*}"$'\x1f'"${f#*/}" >> /tmp/log; done
cat /tmp/log
printf 'done'
"#;

/// The sandbox with bash and a script to follow, or None where the test is skipped.
fn with_bash() -> Option<Vec<String>> {
    let (mut sandbox, bash) = common::sandbox::or_skip()?;
    // the character `$'\u141'` stands for is one only where the locale has it
    sandbox.extend(["--setenv", "LC_ALL", "C.UTF-8", "--dir", "/tmp/w", "--chdir", "/tmp", &bash, "-c"].map(Into::into));
    Some(sandbox)
}

/// What bash did with one line.
#[derive(Default)]
struct Ran {
    commands: Vec<Vec<Vec<u8>>>,
    files: Vec<Vec<u8>>,
}

/// Runs each line with bash in the sandbox.
fn run(sandbox: &[String], lines: &[Vec<u8>]) -> Vec<Ran> {
    let mut child = Command::new(&sandbox[0])
        .args(&sandbox[1..])
        .arg(DRIVER)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("bwrap");
    let mut input = child.stdin.take().expect("stdin");
    let text: Vec<u8> = lines.iter().flat_map(|l| l.iter().copied().chain([0])).collect();
    let writer = std::thread::spawn(move || input.write_all(&text));
    let mut said = Vec::new();
    child.stdout.take().expect("stdout").read_to_end(&mut said).expect("what bash ran");
    writer.join().expect("writer").expect("the lines");
    child.wait().expect("bwrap");
    let said = said.strip_suffix(b"done").expect("the driver did not finish");
    let mut out: Vec<Ran> = lines.iter().map(|_| Ran::default()).collect();
    for record in said.split(|&c| c == 0x1e).filter(|r| !r.is_empty()) {
        let (made, record) = record.strip_prefix(b"w").map_or((false, record), |r| (true, r));
        let mut parts = record.split(|&c| c == 0x1f).map(|p| {
            let mut word: Vec<u8> = p.iter().map(|&c| if c == 0x1d { b'\n' } else { c }).collect();
            // bash doubles this character in some places: a fault of its own
            word.dedup_by(|a, b| *a == 1 && *b == 1);
            word
        });
        let case = String::from_utf8(parts.next().unwrap_or_default()).ok().and_then(|n| n.parse::<usize>().ok());
        // a long record of a loop that was stopped, or that still runs, may be cut in two
        let Some(case) = case.filter(|c| *c < out.len()) else { continue };
        if made {
            out[case].files.extend(parts);
        } else {
            out[case].commands.push(parts.collect());
        }
    }
    out
}

/// Whether a word of the parser's can be this text at run time: its unknown parts stand for anything.
fn can_be(word: &[u8], text: &[u8]) -> bool {
    let mut parts = word.split(|&c| c == DYN);
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else { return false };
    let mut parts: Vec<&[u8]> = parts.collect();
    let Some(last) = parts.pop() else { return rest.is_empty() };
    for p in parts {
        match rest.windows(p.len().max(1)).position(|w| w.starts_with(p)) {
            Some(i) => rest = &rest[i + p.len()..],
            None if p.is_empty() => {}
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// The commands of a line as the guards have it read: as without extended patterns, and where a word may switch those on once
/// more, with them.
fn read(line: &[u8]) -> Result<Vec<shellparse::Command>, String> {
    let mut cmds = shellparse::parse_with(line, false)?;
    let switch = |w: &Word| w.text.windows(7).any(|t| t == b"extglob");
    if cmds.iter().any(|c| c.assigns.iter().chain(&c.words).any(switch)) {
        cmds.extend(shellparse::parse_with(line, true)?);
    }
    Ok(cmds)
}

/// Whether the words of a command of the parser's list can be the words bash ran. A word with an unknown part may be
/// none or several of them, and so may one with a brace or a pattern; a `~` stands for a folder.
fn can_run(words: &[Word], ran: &[Vec<u8>]) -> bool {
    let Some((w, rest)) = words.split_first() else { return ran.is_empty() };
    let made = |w: &Word| w.text.iter().any(|c| b"{~*?]".contains(c));
    let open = w.dynamic() || made(w);
    if !open {
        return ran.first().is_some_and(|r| *r == w.text) && can_run(rest, &ran[1..]);
    }
    let fits = |n: usize| match n {
        0 => w.text.iter().all(|&c| c == DYN),
        1 => made(w) || can_be(&w.text, &ran[0]),
        _ => true,
    };
    (0..=ran.len()).any(|n| fits(n) && can_run(rest, &ran[n..]))
}

/// Whether the `Maker` gives commands names like this one: `c12`.
fn made_up(name: &[u8]) -> bool {
    name.strip_prefix(b"c").is_some_and(|n| !n.is_empty() && n.iter().all(u8::is_ascii_digit))
}

/// What bash did that the parser does not show, in words.
fn hidden(line: &[u8], ran: &Ran) -> Option<String> {
    // `$'\c>'` is one of the characters that divide the log of what ran (see `DRIVER`)
    if line.windows(3).any(|w| w.starts_with(b"\\c") && (0x1d..=0x1f).contains(&(w[2] & 0x1f))) {
        return None;
    }
    let cmds = read(line).ok()?;
    let show = |ws: &[Vec<u8>]| ws.iter().map(|w| format!("[{}]", w.escape_ascii())).collect::<Vec<_>>().join(" ");
    let listed = |l: &shellparse::Command, words: &[Vec<u8>]| match l.words.split_first() {
        // `time -x` is listed as a program of that name with its options, as a shell without that word reads it
        Some((time, rest)) if time.text == b"time" && !time.quoted => {
            let own = rest.iter().take_while(|w| matches!(w.text.as_slice(), b"-p" | b"--")).count().min(2);
            (0..=own).any(|n| can_run(&rest[n..], words)) || can_run(&l.words, words)
        }
        // A name of the `Maker`'s stands in the line itself, since its commands print nothing: a word that is unknown as a whole
        // is no place for one, but for a `${x-c1}`, and for a pattern that finds a file of that name.
        Some((program, _)) if words.first().is_some_and(|w| made_up(w)) => {
            let known = l.words.iter().position(|w| w.text.iter().any(|&c| c != DYN));
            let (name, holds) = (&words[0], |text: &[u8]| text.windows(words[0].len()).any(|t| t == words[0]));
            known.is_some_and(|at| can_run(&l.words[at..], words))
                || (ran.files.contains(name) || program.vars.iter().any(|(_, text)| holds(text))) && can_run(&l.words, words)
        }
        // bash looks at `a[...]=x` a second time, and runs one it cannot read back as a program of that name
        _ => can_run(&l.words, words) || can_run(&[&l.assigns[..], &l.words].concat(), words),
    };
    for c in &ran.commands {
        // after a `|` it is no reserved word, and bash runs the program, which the list leaves out
        let timed = c.strip_prefix(&[b"time".to_vec()]).map(|c| c.strip_prefix(&[b"-p".to_vec()]).unwrap_or(c));
        let timed = timed.map(|c| c.strip_prefix(&[b"--".to_vec()]).unwrap_or(c));
        let shown = |c: &[Vec<u8>]| c.is_empty() || cmds.iter().any(|l| !l.data && listed(l, c));
        if !shown(c) && !timed.is_some_and(shown) {
            return Some(format!("bash ran {}", show(c)));
        }
    }
    for f in &ran.files {
        let target = |w: &Word| can_be(&w.text, f) || w.text.contains(&b'{');
        if !cmds.iter().flat_map(|l| &l.redirects).any(|r| r.writes() && target(&r.target)) {
            return Some(format!("a redirection made the file {}", show(std::slice::from_ref(f))));
        }
    }
    None
}

/// A shorter line that still shows the fault, found by taking pieces out for a while.
fn shortest(sandbox: &[String], line: &[u8]) -> (Vec<u8>, String) {
    let mut line = line.to_vec();
    let mut why = hidden(&line, &run(sandbox, std::slice::from_ref(&line))[0]).unwrap_or_else(|| "it did so once, not again".into());
    let mut size = line.len().div_ceil(2);
    let until = Instant::now() + Duration::from_secs(15);
    while size > 0 && Instant::now() < until {
        let tries: Vec<Vec<u8>> = (0..line.len())
            .step_by(size.div_ceil(2))
            .map(|at| [&line[..at], &line[(at + size).min(line.len())..]].concat())
            .filter(|t| read(t).is_ok())
            .collect();
        let fault = |some: &[Vec<u8>]| run(sandbox, some).iter().zip(some).find_map(|(ran, t)| hidden(t, ran).map(|w| (t.clone(), w)));
        let found = tries.chunks(20).take_while(|_| Instant::now() < until).find_map(fault);
        match found {
            Some((shorter, w)) => {
                (line, why) = (shorter, w);
                size = size.min(line.len());
            }
            None => size /= 2,
        }
    }
    (line, why)
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        ((self.next() >> 11) % n as u64) as usize
    }
    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
    /// True once in `n`.
    fn once_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}

/// A here-document waiting for the next line: its end as the line must read, and whether tabs may stand before it.
struct Here {
    end: String,
    tabs: bool,
}

/// Writes a line piece by piece. Every command has a name of its own, so that what bash ran names its place.
struct Maker {
    rng: Rng,
    out: String,
    named: usize,
    depth: usize,
    /// how many pieces it may still write: what is over is written in its shortest form
    left: usize,
    /// inside a double-quoted `${...}`, where a single quote is text to one shell and a quote to another
    in_double: bool,
    here: Vec<Here>,
}

/// What bash drops from the middle of a word, wherever it stands or in some places only.
const BETWEEN: &[&str] = &["''", "\"\"", "\\\n", "'\\\n'", "\"\\\n\"", "$''", "$\"\"", "$'\\\n'"];

/// Loose pieces, for lines no grammar would make.
const PIECES: &[&str] = &[
    "((",
    "))",
    "(",
    ")",
    "$((",
    "$(",
    "$[",
    "$$",
    "[",
    "]",
    "${",
    "${a[",
    "${x-",
    "}",
    "{ ",
    "; }",
    "`",
    "'",
    "\"",
    "$'",
    "$\"",
    "\\",
    "\\\n",
    "\n",
    "\n",
    " ",
    " ",
    " ",
    ";",
    ";;",
    "&",
    "&&",
    "|",
    "||",
    "|&",
    "<<",
    "<<-",
    "<<<",
    "<",
    ">",
    ">&",
    "&>",
    ">&-",
    "<&-",
    "2>",
    "{v}>",
    "<(",
    ">(",
    "#",
    " #",
    "\r",
    "\t",
    "=",
    "+=",
    "a=",
    "a=(",
    "a[",
    "]=",
    "a+=(",
    "E",
    "\nE\n",
    "\nE",
    "'E'",
    "\\E",
    "\"E\"",
    "1",
    "2",
    " + ",
    "x",
    "$x",
    "${x}",
    "!",
    " ! ",
    "if ",
    "; then ",
    "; fi",
    "while ",
    "; do ",
    "; done",
    "for x in ",
    "for x ",
    "for ((",
    "case x in ",
    "x) ",
    ";; ",
    "esac",
    "[[ ",
    " ]]",
    " =~ ",
    " == ",
    "f() ",
    "function f ",
    "f ( ) ",
    "time ",
    "coproc ",
    "let ",
    "declare ",
    "local ",
    "export ",
    "@(",
    "!(",
    "~",
    "*",
    "x\\",
    "-",
    "--",
    ":",
    ",",
    "$",
    "w1",
    "/dev/null",
    "in ",
    "do ",
    "{",
];

/// What decides whether the word after it is a reserved one, and the reserved words.
const WORDS: &[&str] = &[
    "coproc",
    "coproc",
    "coproc",
    "time",
    "time -p",
    "time --",
    "!",
    "{",
    "}",
    "(",
    ")",
    "if",
    "then",
    "elif",
    "else",
    "fi",
    "while",
    "do",
    "done",
    "for x in",
    "case x in",
    "in",
    "esac",
    "function",
    "f()",
    "[[",
    "]]",
    "x=1",
    "x=(a)",
    "x=({)",
    "a[1]=2",
    ">w",
    "2>&1",
    "<<<a",
    "&>w",
    "'{'",
    "\\do",
    "$x",
    "declare",
    ";",
    ";",
    ";",
    "&",
    "|",
    "&&",
    "||",
    ";;",
    "\n",
];

/// An expansion with a word of its own. `v`: that a text given to a variable in this way is run where a number or an index
/// is read from it is known to be missing (docs/RUST_PORT.md), and nothing here reads `v`.
const ANOTHER: &[&str] = &["${x:-", "${x:-", "${x-", "${v:=", "${x+", "${x#", "${x%%", "${x/", "${x/a/", "${x^", "${x,,", "${#?"];

/// Compound commands around a row of those.
const AROUND: &[(&str, &str)] = &[
    ("", ""),
    ("{ ", " }"),
    ("( ", " )"),
    ("$( ", " )"),
    ("\"$( ", " )\""),
    ("if c; then ", " fi"),
    ("while c; do ", "; break; done"),
    ("while c; ", "; break; done"),
    ("case a in a) ", " esac"),
    ("coproc ", ""),
];

/// Patterns that bash knows where `extglob` is on.
const PATTERNS: &[&str] = &[
    "!()",
    " !() ",
    "@()",
    "x@()",
    "+()",
    "!(x)",
    " !(x) ",
    "\n!(x) ",
    "x=1 !(x) ",
    "coproc x@() ",
    "@(c|x)",
    "?(c)",
    "*(x)c",
    "!\\\n(x)",
    " +\\\n() ",
    "@($(c))",
    "!(<(c))",
    "@(a;c)",
    "+(a\nc)",
    "?(')')",
    "@(@(x)|c)",
    "\\+()",
    "\"!\"(c)",
    "$x@(c)",
    ">@(c)",
];

impl Maker {
    fn new(seed: u64) -> Maker {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let left = 4 + rng.below(36);
        Maker { rng, out: String::new(), named: 0, depth: 0, left, in_double: false, here: Vec::new() }
    }

    fn put(&mut self, s: &str) {
        self.out.push_str(s);
    }

    fn any(&mut self, of: &[&str]) {
        let s = self.rng.pick(of);
        self.out.push_str(s);
    }

    /// Takes one from what may still be written; false when nothing is left, or the nesting is deep already.
    fn more(&mut self) -> bool {
        self.left = self.left.saturating_sub(1);
        self.left > 0 && self.depth < 5
    }

    /// Writes `open`, what `f` writes one level deeper, and `close`.
    fn nested(&mut self, open: &str, f: impl FnOnce(&mut Maker), close: &str) {
        self.put(open);
        self.depth += 1;
        f(self);
        self.depth -= 1;
        self.put(close);
    }

    /// A command's name, `f` for one that fails, now and then written in pieces.
    fn name(&mut self, kind: char) {
        self.named += 1;
        let between = if self.rng.once_in(8) { self.rng.pick(BETWEEN) } else { "" };
        let name = format!("{kind}{between}{}", self.named);
        self.put(&name);
    }

    fn blank(&mut self) {
        self.any(&[" ", " ", " ", " ", " ", " ", "  ", "\t", " \\\n", "\\\n "]);
    }

    /// Ends the line, and writes the bodies of the here-documents it opened.
    fn line_end(&mut self) {
        if self.rng.once_in(12) {
            self.put(" ");
            self.comment();
        }
        if self.rng.once_in(40) {
            self.put("\r");
        }
        self.put("\n");
        for h in std::mem::take(&mut self.here) {
            self.body(&h);
        }
    }

    fn comment(&mut self) {
        self.put("#");
        for _ in 0..self.rng.below(4) {
            match self.rng.below(12) {
                0 => {
                    self.put(" ");
                    self.name('c');
                }
                1 => self.put(" <<E"),
                _ => self.any(&[" ", "x", "'", "\"", "`", ")", "(", "$(", "\\", ";", "}", "{", "))", "$((", " # "]),
            }
        }
    }

    fn body(&mut self, h: &Here) {
        for _ in 0..self.rng.below(4) {
            match self.rng.below(16) {
                0 => {
                    self.name('c');
                    self.put(" x");
                }
                1 => self.nested("$(", |m| m.name('c'), ")"),
                2 => self.nested("`", |m| m.name('c'), "`"),
                3 => self.nested("$((", Maker::arith, "))"),
                4 => self.nested("$[", Maker::arith, "]"),
                5 => self.nested("${x:-$(", |m| m.name('c'), ")}"),
                6 => self.nested("'$(", |m| m.name('c'), ")'"),
                7 => self.nested("\\$(", |m| m.name('c'), ")"),
                8 | 9 => {
                    // nearly the end word
                    let end = h.end.clone();
                    let (before, after) = (self.rng.pick(&["", " ", "\t", "x"]), self.rng.pick(&["\r", " ", "x", "\\", ";"]));
                    self.put(before);
                    self.put(&end);
                    self.put(after);
                }
                10 => {
                    // the end word cut by a continued line
                    let end = h.end.clone();
                    let at = self.rng.below(end.len() + 1);
                    self.put(&end[..at]);
                    self.put("\\\n");
                    self.put(&end[at..]);
                }
                _ => self.any(&["x", "'", "\"", "\\$(", "\\\\", "(", ")", "#", "$x", "\\`", "<<E", "a \\", "$'", "\t", ""]),
            }
            self.put("\n");
        }
        if self.rng.once_in(25) {
            return; // it never ends
        }
        if h.tabs {
            self.any(&["", "\t", "\t\t"]);
        }
        let end = h.end.clone();
        self.put(&end);
        self.put("\n");
    }

    /// The operator, the word and what else belongs to a here-document on the line it starts at.
    fn here_doc(&mut self) {
        let tabs = self.rng.once_in(3);
        self.put(if tabs { "<<-" } else { "<<" });
        if self.rng.once_in(4) {
            self.blank();
        }
        let end = self.rng.pick(&["E", "EOF", "F", "E1"]);
        let half = end.len() / 2;
        match self.rng.below(16) {
            0 | 1 => self.put(&format!("'{end}'")),
            2 => self.put(&format!("\"{end}\"")),
            3 => self.put(&format!("\\{end}")),
            4 => self.put(&format!("{}''{}", &end[..half], &end[half..])),
            5 => self.put(&format!("$'{end}'")),
            6 => self.put(&format!("{}\\\n{}", &end[..half], &end[half..])),
            7 => {
                // a word that would expand elsewhere is taken as it is
                self.put(&format!("$x{end}"));
                self.here.push(Here { end: format!("$x{end}"), tabs });
                return;
            }
            _ => self.put(end),
        }
        self.here.push(Here { end: end.to_owned(), tabs });
    }

    fn arith(&mut self) {
        for i in 0..1 + self.rng.below(3) {
            if i > 0 {
                self.any(&[
                    "<<", " << ", "<<", ">>", "+", " + ", ",", " < ", "<", " > ", "<=", "&&", " || ", "*", " \\\n<< ", "=", "<<=", "-",
                ]);
            }
            let deep = self.more();
            match self.rng.below(if deep { 14 } else { 5 }) {
                0..=3 => self.any(&["1", "2", "x", "i", "16#ff", "$x", "a[1]", "010"]),
                4 => self.any(&["${#x}", "${x:-1}", "\"1\"", "${x:1}", "'1'", " 1 ", "(1)", "( 1 << 2 )", "\n1", "x++", "!1", "`echo 1`"]),
                5 | 6 => self.nested("(", Maker::arith, ")"),
                7 => self.nested("$((", Maker::arith, "))"),
                8 => self.nested("$[", Maker::arith, "]"),
                9 => self.nested("a[", Maker::arith, "]"),
                10 | 11 => self.substitution(),
                12 => self.quoted_substitution(),
                // the parser refuses the whole line for it, so not often
                _ if self.rng.once_in(12) => self.nested("${ ", |m| m.name('c'), "; }"),
                _ => self.put("1"),
            }
        }
    }

    /// A substitution in quotes: text in a word, but bash expands it where it expects a number.
    fn quoted_substitution(&mut self) {
        let (open, close) = [("'$(", ")'"), ("$'\\x24(", ")'"), ("'`", "`'"), ("\"\\$(", ")\"")][self.rng.below(4)];
        self.put(open);
        self.name('c');
        self.put(close);
    }

    /// A command behind a here-document whose text bash cannot expand to its end.
    fn cut_short(&mut self) {
        self.put("cat <<E\n");
        self.any(&["$[ ", "$(", "${x", "`", "$(cat <x <<E", "${x:-$("]);
        self.put("\nE\n");
        self.name('c');
    }

    /// `$( ... )` with a list of its own, whose here-documents mostly end inside it.
    fn substitution(&mut self) {
        let outer = std::mem::take(&mut self.here);
        let in_double = std::mem::replace(&mut self.in_double, false);
        self.put("$(");
        if self.rng.once_in(8) {
            self.any(&[" ", "\n", "\\\n"]);
        }
        self.depth += 1;
        self.list();
        self.depth -= 1;
        if !self.here.is_empty() && !self.rng.once_in(8) {
            self.line_end();
        }
        self.put(")");
        self.in_double = in_double;
        self.here.extend(outer);
    }

    /// `<( ... )`, `>( ... )` and the forms of them, and of `$( ... )`, that look like arithmetic.
    fn subshells(&mut self, open: &str) {
        let outer = std::mem::take(&mut self.here);
        self.put(open);
        self.depth += 1;
        self.list();
        self.end_here();
        if open.ends_with("((") {
            self.any(&["); (", ") | (", ") && (", ")\n("]);
            self.list();
            self.end_here();
            self.any(&[")", ") "]);
        }
        self.depth -= 1;
        self.put(")");
        self.here.extend(outer);
    }

    /// Ends the line when a here-document waits for its lines.
    fn end_here(&mut self) {
        if !self.here.is_empty() {
            self.line_end();
        }
    }

    fn word(&mut self) {
        for _ in 0..1 + self.rng.below(5) / 3 {
            let deep = self.more();
            match self.rng.below(if deep { 32 } else { 12 }) {
                0..=7 => self.any(&["a", "b1", "-x", "x/y", "x=1", "a.b", "1", "%", "+", ":", ",", "x#y", "^", "]"]),
                8 | 9 if self.in_double => self.any(&["a b", "#", "\\\"", "\\}", "\"a b\"", "'a b'", "\\$", "\\\\", "("]),
                8 => self.any(&[
                    "'a b'", "'#'", "'('", "\"a b\"", "\"'\"", "\"\\\"\"", "'\\'", "\\ ", "\\#", "\\(", "\\;", "''", "\"\"", "\"$\"",
                ]),
                9 => self.any(&[
                    "$'a\\'b'",
                    "$'\\x41'",
                    "$'\\101'",
                    "$'a\\nb'",
                    "$'\\\\'",
                    "$\"a b\"",
                    "$'\\x{42}c'",
                    "$'a\\0b'",
                    "$'\\u0041'",
                    "$'\\cB'",
                ]),
                10 => self
                    .any(&["$x", "${x}", "\"$x\"", "$1", "$#", "$$", "${#x}", "\"$@\"", "$?", "${x#a}", "${x##*/}", "${!x}", "\"${x}\""]),
                11 => self.any(&["${x:-(}", "${x:-)}", "${x:-\"}\"}", "${x/(/)}", "${x:-<<E}", "${x:-#}", "${x%%#*}", "\"${x:-'a b'}\""]),
                12 | 13 => self.nested("$((", Maker::arith, "))"),
                14 => self.nested("\"$((", Maker::arith, "))\""),
                15 => self.nested("$[", Maker::arith, "]"),
                16..=18 => self.substitution(),
                19 => self.nested("\"", Maker::substitution, "\""),
                20 => {
                    self.put("`");
                    self.name('c');
                    self.any(&["", " a", " 'a b'", " \\\\a", " # c", " \\$x", " \"a b\"", " $((1<<2))", " | c", "; c"]);
                    self.put("`");
                }
                21 => {
                    self.put("\"`");
                    self.name('c');
                    self.any(&["", " a", " 'a b'", " \\\"a b\\\"", " \\\"'\\\"", " # c", " \\$x", " \"a b\""]);
                    self.put("`\"");
                }
                29 if !self.in_double => self.quoted_substitution(),
                22 => {
                    self.nested("${x:", Maker::arith, "");
                    if self.rng.once_in(2) {
                        self.nested(":", Maker::arith, "");
                    }
                    self.put("}");
                }
                23 => self.nested("${a[", Maker::arith, "]}"),
                24 => {
                    let open = self.rng.pick(ANOTHER);
                    self.nested(open, Maker::word, "}");
                }
                25 if !self.in_double => {
                    self.in_double = true;
                    self.put("\"");
                    let open = self.rng.pick(ANOTHER);
                    self.nested(open, Maker::word, "}\"");
                    self.in_double = false;
                }
                26 | 27 if self.in_double => self.nested("<(", |m| m.name('c'), ")"),
                26 | 27 if !self.in_double => {
                    let open = self.rng.pick(&["<(", "<(", ">(", "<((", ">(("]);
                    self.subshells(open);
                }
                // looks like arithmetic, opens two subshells
                28 => self.subshells("$(("),
                30 if !self.in_double => {
                    let open = self.rng.pick(&["@(", "!(", "?(", "*(", "+("]);
                    self.nested(open, Maker::word, ")");
                }
                _ if self.in_double => self.any(&["a", "\\\n", "="]),
                _ => self.any(&["\\\n", "#", "x\\\ny", "\\\\", "a", "=", "!", "@", "{", "}", "\r", "x\r"]),
            }
        }
    }

    fn list_value(&mut self) {
        self.put("(");
        for i in 0..self.rng.below(4) {
            if i > 0 {
                match self.rng.below(8) {
                    0 => self.put("\n"),
                    1 => {
                        self.put(" ");
                        self.comment();
                        self.put("\n");
                    }
                    _ => self.blank(),
                }
            }
            if self.rng.once_in(4) {
                self.nested("[", Maker::arith, "]=");
            }
            self.word();
        }
        self.any(&["", "", " ", "\n"]);
        self.put(")");
    }

    fn assignment(&mut self) {
        match self.rng.below(8) {
            0..=2 => {
                self.any(&["x=", "a=", "a+=", "x+="]);
                if !self.rng.once_in(3) {
                    self.word();
                }
            }
            3 | 4 => {
                self.any(&["a=", "a+=", "b="]);
                self.list_value();
                if self.rng.once_in(5) {
                    self.any(&["#", "x", "#x", "\\\n"]);
                }
            }
            _ => {
                self.nested("a[", Maker::arith, "");
                self.any(&["]=", "]=", "]=", "]+=", "]"]);
                if !self.rng.once_in(3) {
                    self.word();
                }
            }
        }
    }

    fn redirection(&mut self) {
        match self.rng.below(12) {
            0..=5 => self.here_doc(),
            6 => {
                self.put("<<<");
                self.any(&["", " "]);
                self.word();
            }
            7 => self.any(&[">&-", "<&-", "2>&1", ">&2", "2>&-", "{v}>&1", "{v}>/dev/null", ">& -", "2>/dev/null", "&>/dev/null"]),
            _ => {
                self.any(&["", "", "2", "{v}", "1\\\n"]);
                self.any(&[">", ">>", ">|", "<>", "&>", ">\\\n>"]);
                self.any(&["", "", " "]);
                self.any(&["w1", "w2", "'w 3'", "w\"4\"", "w\\\n5", "$'w6'"]);
            }
        }
    }

    fn simple(&mut self) {
        for _ in 0..self.rng.below(5) / 3 {
            if self.rng.once_in(2) {
                self.assignment();
            } else {
                self.redirection();
            }
            self.blank();
        }
        match self.rng.below(19) {
            0 => match self.rng.below(4) {
                0 => self.nested("let \"x=", Maker::arith, "\""),
                1 => self.nested("let 'a[$(", |m| m.name('c'), ")]=1'"),
                2 => self.nested("let x=", Maker::list_value, ""),
                _ => self.any(&["let x=1", "let x=1+2 i++", "let i=$x", "let x=1 'i=1<<2'", "let \"i = 1 << 2\""]),
            },
            1 => {
                self.any(&["declare ", "declare -a ", "export ", "typeset ", "readonly ", "local "]);
                self.any(&["b=", "d+=", "g="]);
                if self.rng.once_in(2) {
                    self.list_value();
                } else {
                    self.word();
                }
            }
            2 => {
                // not `echo`: what a command prints is run-time text, and in the index of a list bash expands that too
                self.any(&["read x", "mapfile a", "printf -v x %s", "getopts ab x", ":", "true", "[ -n", "unset x"]);
                self.blank();
                self.word();
            }
            3 => {
                self.any(&[
                    "declare ",
                    "declare -a ",
                    "declare -i i=",
                    "local -a ",
                    "export ",
                    "test -v ",
                    "[[ -v ",
                    "[ -v ",
                    "printf -v ",
                    "unset ",
                    "read ",
                    "wait -n -p ",
                    "let x=",
                    "x=",
                    "x=",
                    "i=",
                    "c {",
                ]);
                let (open, close) = [
                    ("'a[$(", ")]'"),
                    ("\"a[\\$(", ")]\""),
                    ("a['$(", ")']"),
                    ("a[\"`", "`\"]=1"),
                    ("$'a[\\x24(", ")]'"),
                    ("'a=($(", "))'"),
                    ("a='([0]=<(", ") 1)'"),
                ][self.rng.below(7)];
                let cut = self.rng.once_in(6);
                self.nested(open, |m| if cut { m.cut_short() } else { m.name('c') }, close);
                self.any(&["", "", "", "}>w", " ]]", " ]", "; c $((x))", "; c ${a[i]}", "; c ${!x}"]);
            }
            _ => {
                let kind = if self.rng.once_in(6) { 'f' } else { 'c' };
                self.name(kind);
            }
        }
        while self.more() && !self.rng.once_in(3) {
            self.blank();
            if self.rng.once_in(4) {
                self.redirection();
            } else {
                self.word();
            }
        }
    }

    /// Between two commands of a list.
    fn separator(&mut self) {
        match self.rng.below(10) {
            0..=3 => self.line_end(),
            4 => self.any(&["&", " & ", "&\\\n"]),
            5 => self.any(&["&&", " && ", "&\\\n& "]),
            6 => self.any(&["||", " || "]),
            _ => self.any(&[";", "; ", " ; "]),
        }
    }

    fn list(&mut self) {
        self.pipeline();
        while self.more() && self.rng.once_in(2) {
            self.separator();
            self.pipeline();
        }
    }

    fn pipeline(&mut self) {
        if self.rng.once_in(12) {
            self.any(&["! ", "time ", "time -p "]);
        }
        self.command();
        while self.more() && self.rng.once_in(6) {
            self.any(&["|", " | ", "|&", "|\\\n"]);
            self.command();
        }
    }

    /// Ends a list where a word like `then` or `}` must follow.
    fn stop(&mut self) {
        if self.here.is_empty() && self.rng.once_in(2) {
            self.put("; ");
        } else {
            self.line_end();
        }
    }

    /// `list`, and its end before a closing word.
    fn body_of(&mut self, close: &str) {
        self.list();
        // a word that ends a list needs no `;` after a compound command
        let compound = ["]]", ")", "}", "fi", "done", "esac"].iter().any(|end| self.out.ends_with(end));
        if compound && self.here.is_empty() && self.rng.once_in(3) {
            self.put(" ");
        } else {
            self.stop();
        }
        self.put(close);
    }

    fn command(&mut self) {
        if !self.more() || !self.rng.once_in(3) {
            if self.rng.once_in(20) {
                self.put("coproc ");
            }
            self.simple();
            return;
        }
        self.compound();
        if self.rng.once_in(8) {
            self.blank();
            self.redirection();
        }
    }

    fn compound(&mut self) {
        self.depth += 1;
        match self.rng.below(19) {
            0 | 1 => {
                self.any(&["((", " (( "]);
                self.arith();
                self.any(&["))", " ))"]);
            }
            2 => {
                self.put("((");
                self.list();
                self.end_here();
                self.any(&["); (", ") | (", ") || (", ") ; ( "]);
                self.list();
                self.end_here();
                self.any(&["))", ") )"]);
            }
            3 => {
                self.any(&["(", "( "]);
                self.list();
                self.end_here();
                self.any(&[")", " )"]);
            }
            4 => {
                self.any(&["{ ", "{\n"]);
                self.body_of("}");
            }
            5 => {
                self.put("if ");
                self.body_of("then ");
                if self.rng.once_in(3) {
                    self.body_of("elif ");
                    self.body_of("then ");
                }
                if self.rng.once_in(2) {
                    self.body_of("else ");
                }
                self.body_of("fi");
            }
            6 => {
                self.any(&["while ", "until "]);
                self.list();
                self.stop();
                self.any(&["do ", "do\n"]);
                self.body_of("break; done");
            }
            7 | 8 => {
                self.any(&[
                    "for x in 1; do ",
                    "for x in 1 2\ndo ",
                    "for x; do ",
                    "for x do ",
                    "for x\nin 1; do ",
                    "set -- 1; for x do ",
                    "for x in 1; { ",
                    "select x in 1; do ",
                    "select x in 1\ndo ",
                ]);
                let brace = self.out.ends_with("{ ");
                self.body_of(if brace { "}" } else { "done" });
            }
            9 | 10 => {
                self.nested("for ((", Maker::arith, ";");
                self.any(&["", "1", "x<1<<1", "i < 1"]);
                self.nested(";", Maker::arith, "))");
                self.any(&[" do ", "\ndo ", "; do ", ";\ndo "]);
                self.body_of("break; done");
            }
            11 | 12 => {
                self.any(&["case x in ", "case x\nin\n", "case x in\n", "case $((1<<2)) in "]);
                for _ in 0..1 + self.rng.below(2) {
                    self.any(&["x) ", "(x) ", "a|x) ", "*) ", "( a | x ) ", "\"x\") ", "in) ", "if|x) ", "[[) ", "(esac|x) "]);
                    self.list();
                    self.end_here();
                    self.any(&[" ;; ", ";;\n", ";& ", ";;& "]);
                }
                self.put("esac");
            }
            13 | 14 => {
                self.put("[[ ");
                match self.rng.below(6) {
                    0 => {
                        self.any(&["x =~ (a<<b)", "x =~ (a #b)", "x =~ ^(a|b)$", "x =~ a|(b c)", "x =~ (\")\")", "x =~ a#b", "x =~ (a;b)"])
                    }
                    1 => self.any(&["x == @(a|b)", "x != !(a<<b)", "x = *(a #b)", "x == ?(\")\")"]),
                    _ => {
                        self.any(&[
                            "x =~ ",
                            "x == ",
                            "x != ",
                            "-n ",
                            "! -n ",
                            "(x == x) && x =~ ",
                            "x < y && x =~ ",
                            "x > ",
                            "$x == 1 ||\n -z ",
                        ]);
                        self.word();
                    }
                }
                self.put(" ]]");
            }
            15 => {
                self.any(&["g1() ", "g1 ( ) ", "function g1 ", "function g1 () ", "g1 ()\n", "function g1\n"]);
                if self.more() && self.rng.once_in(2) {
                    self.compound();
                    self.end_here();
                    self.put("; g1");
                } else if self.rng.once_in(2) {
                    self.put("{ ");
                    self.body_of("}; g1");
                } else {
                    self.put("( ");
                    self.list();
                    self.end_here();
                    self.put(" ); g1");
                }
            }
            16 | 17 => {
                self.any(&["time ", "time -p ", "! ", "! ! ", "coproc ", "coproc d ", "time ! "]);
                self.compound();
            }
            _ => {
                self.any(&["g2() ", "g2 () "]);
                self.nested("((", Maker::arith, ")); g2");
            }
        }
        self.depth -= 1;
    }

    /// Loose pieces and commands in a row.
    fn soup(&mut self) {
        for _ in 0..2 + self.rng.below(10) {
            if self.rng.once_in(3) {
                self.name('c');
                self.any(&["", " ", " ", ";", "\n"]);
            } else {
                self.any(PIECES);
            }
        }
    }

    /// Reserved words, commands and separators in a row, in a compound command.
    fn row(&mut self) {
        let (open, close) = AROUND[self.rng.below(AROUND.len())];
        self.put(open);
        for _ in 0..1 + self.rng.below(5) {
            if self.rng.once_in(2) {
                self.name('c');
            } else {
                self.any(WORDS);
            }
            self.put(" ");
        }
        self.put(close);
    }

    /// The text with a few characters taken out, put in or doubled.
    fn spoil(&mut self) {
        for _ in 0..1 + self.rng.below(2) {
            let at = self.rng.below(self.out.len() + 1);
            match self.rng.below(3) {
                0 => {
                    let to = (at + 1 + self.rng.below(3)).min(self.out.len());
                    self.out.replace_range(at..to, "");
                }
                1 => {
                    let to = (at + self.rng.below(8)).min(self.out.len());
                    let piece = self.out[at..to].to_owned();
                    self.out.insert_str(at, &piece);
                }
                _ => {
                    let piece = self.rng.pick(PIECES);
                    self.out.insert_str(at, piece);
                }
            }
        }
    }

    fn line(mut self) -> Vec<u8> {
        let patterns = self.rng.once_in(3);
        if patterns {
            self.put("shopt -s extglob\n");
        }
        let from = self.out.len();
        if self.rng.once_in(8) {
            self.soup();
        } else if self.rng.once_in(8) {
            self.row();
        } else {
            self.list();
            self.line_end();
            while self.more() && self.rng.once_in(2) {
                self.list();
                self.line_end();
            }
            if self.rng.once_in(4) {
                self.spoil();
            }
        }
        if patterns {
            for _ in 0..self.rng.below(3) {
                // (what was taken out can reach into the line before it)
                let ends: Vec<usize> = (from.min(self.out.len())..=self.out.len()).filter(|&i| self.out.is_char_boundary(i)).collect();
                let (at, pattern) = (ends[self.rng.below(ends.len())], self.rng.pick(PATTERNS));
                self.out.insert_str(at, pattern);
            }
        }
        // what comes after it all: a text read too far hides this one
        self.put("\n");
        self.name('c');
        self.put(" z\n");
        self.out.into_bytes()
    }
}

/// In each of these lines bash runs `last`, and the parser lists it: with any bash.
#[test]
fn a_line_after_the_hard_places_is_listed() {
    let Some(sandbox) = with_bash() else { return };
    let lines: Vec<Vec<u8>> = [
        "c $((1 << 20))\nlast",
        "c \"$((1 << 20))\"\nlast",
        "((x = 1 << 20))\nlast",
        // after `time` a word like `-a` names a function as any other does
        "time -a() ((1 <<x))\nlast",
        "c $[1 << 20]\nlast",
        "let 'x = 1 << 20'\nlast",
        "a[1<<2]=3\nlast",
        "x=abcdef; c ${x:1<<1}\nlast",
        "cat <<E\n$((1 << 20))\nE\nlast",
        "for ((i = 1<<1; i < 1<<2; i++)); do c; done\nlast",
        "((c1; c2) | c3)\nlast",
        "c $((c1; c2) | c3)\nlast",
        "cat <<E\nx\nE\r\ny\nE\nlast",
        "cat <<-E\n\tx\n\tE\nlast",
        "cat <<'E F'\n$x\nE F\nlast",
        "cat <<A <<B\n1\nA\n2\nB\nlast",
        "x=$(cat <<E\nx\nE\n)\nlast",
        "a=(b)#; last",
        "c \r#; last",
        "a=(b # )\n c); last",
        "c >&-; >&-last",
        "{fd}>f last",
        "for x do c; done; last",
        "[[ a =~ ^(a|b;)$ ]]; last",
        "la\\\nst",
        "$'l\\x61st'",
        "c `l'\\\n'ast`",
        "c \"`l'\\\n'ast`\"",
        "c $((`l'\\\n'ast`))",
        "c ${x-`l'\\\n'ast`}",
        "c `c \\`l'\\\\\n'ast\\``",
        "while c; coproc d do last; break; done",
        "if c; then coproc d fi; last",
        "if [[ 1 ]] then last; fi",
    ]
    .map(|l| l.as_bytes().to_vec())
    .into();
    for (line, ran) in lines.iter().zip(run(&sandbox, &lines)) {
        assert!(ran.commands.contains(&vec![b"last".to_vec()]), "bash does not run it: {}", line.escape_ascii());
        assert!(shellparse::parse(line).is_ok(), "{}", line.escape_ascii());
        assert_eq!(hidden(line, &ran), None, "{}", line.escape_ascii());
    }
}

/// Every command bash runs is one the parser lists, or the parser refuses the line.
#[test]
fn every_command_bash_runs_is_listed() {
    let Some(sandbox) = with_bash() else { return };
    let number = |name: &str, or: u64| std::env::var(name).ok().and_then(|n| n.parse().ok()).unwrap_or(or);
    let (tries, seed) = (number("SARINA_BASH_TRIES", 1500) as usize, number("SARINA_BASH_SEED", 1));
    const AT_ONCE: usize = 100;
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (faults, counts) = (std::sync::Mutex::new(Vec::new()), std::sync::Mutex::new(BTreeMap::<String, usize>::new()));
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(2, |n| n.get().min(8)) {
            scope.spawn(|| loop {
                let from = next.fetch_add(AT_ONCE, std::sync::atomic::Ordering::Relaxed);
                if from >= tries || faults.lock().unwrap().len() >= 12 {
                    return;
                }
                let lines: Vec<Vec<u8>> =
                    (from..(from + AT_ONCE).min(tries)).map(|i| Maker::new((seed << 32) + i as u64 + 1).line()).collect();
                let ran = run(&sandbox, &lines);
                let mut seen: HashMap<String, usize> = HashMap::new();
                for (line, ran) in lines.iter().zip(&ran) {
                    *seen.entry("commands bash ran".into()).or_default() += ran.commands.len();
                    *seen.entry("files made".into()).or_default() += ran.files.len();
                    match read(line) {
                        Err(e) => *seen.entry(format!("refused: {e}")).or_default() += 1,
                        Ok(_) => *seen.entry("lines read".into()).or_default() += 1,
                    }
                    if hidden(line, ran).is_some() {
                        faults.lock().unwrap().push(line.clone());
                    }
                }
                let mut counts = counts.lock().unwrap();
                for (what, n) in seen {
                    *counts.entry(what).or_default() += n;
                }
            });
        }
    });
    let counts = counts.into_inner().unwrap();
    println!("{tries} lines: {counts:#?}");
    let faults = faults.into_inner().unwrap();
    let mut told: Vec<String> = Vec::new();
    for line in faults.iter().take(12) {
        let (short, why) = shortest(&sandbox, line);
        told.push(format!("{why}\n  in      {}\n  made of {}", short.escape_ascii(), line.escape_ascii()));
    }
    let told = told.join("\n");
    let version =
        Command::new(&sandbox[0]).args(&sandbox[1..]).arg("echo $((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1]))").output().unwrap().stdout;
    let version: u32 = String::from_utf8_lossy(&version).trim().parse().unwrap();
    if version < 503 && !told.is_empty() {
        eprintln!("this bash is older than 5.3 and did what the parser does not show:\n{told}");
        return;
    }
    assert!(told.is_empty(), "the parser does not show what bash did:\n{told}");
    assert!(counts.get("commands bash ran").is_some_and(|n| *n > tries), "bash ran next to nothing: {counts:?}");
}
