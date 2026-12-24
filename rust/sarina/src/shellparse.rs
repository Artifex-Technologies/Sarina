//! Go: `go/tools/shellparse`. Splits a POSIX-shell command line into the simple commands it would run, so a safety check can
//! look at real program names and arguments instead of pattern-matching the raw string.
//!
//! It is a conservative reader, not an executor. It understands command separators (`; & && || | |&` newline), subshells and
//! brace groups, command substitution (`$(...)` and backticks), process substitution, quoting (single, double, backslash,
//! `$'...'`), here-documents and redirections. Every command it finds is returned in one flat list, including those nested
//! inside substitutions, so a caller cannot miss `echo $(rm x)` or `( rm x )`.
//!
//! A guard sees nothing but this list, so where bash's reading and this one part, a command can pass unseen. The rules
//! that say where a text ends are bash's own (5.3): arithmetic, subscripts, lists (`a=(...)`), patterns, comments,
//! here-documents, continued lines. `tests/shell_beside_bash.rs` compares the two on random lines. A line whose reading
//! depends on something that is not in it (`shopt -s extglob`) or that bash itself reads oddly is an error, never a guess.
//!
//! Anything whose value is only known at run time (a variable, a substitution, a glob) is marked with [`DYN`] in
//! [`Word::text`] so callers can refuse to guess at it.
//!
//! Texts are bytes, as in Go: `$'\xff'` makes a word that is not UTF-8, and the guards must see exactly those bytes.

/// Replaces any part of a word that is only known at run time.
pub const DYN: u8 = 0;

/// One shell word with quoting removed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Word {
    /// unquoted text; run-time parts are [`DYN`]
    pub text: Vec<u8>,
    /// some part was quoted or escaped
    pub quoted: bool,
    /// contains a `<(...)` or `>(...)` process substitution
    pub proc_sub: bool,
    /// Not in Go. The run-time parts of which the text shows where they come from: a guard that knows what one comes to can put
    /// it there. A number (`$((1))`) and what a pattern finds are none.
    pub parts: Vec<Part>,
    /// Not in Go. The elements of a `NAME=(...)`, whose text is [`DYN`].
    pub list: Vec<Word>,
    /// Not in Go, and not the parser's: a guard put values in, and by one that it does not know the word may be none or several.
    pub loose: bool,
    /// Not in Go. A `{` stands in it outside quotes, so that bash may make several words of it (`{a,b}`).
    pub brace: bool,
}

impl Word {
    /// Whether any part of the word is unknown until run time.
    pub fn dynamic(&self) -> bool {
        self.text.contains(&DYN)
    }
}

/// A part of a word that is made at run time.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Part {
    /// where its [`DYN`] is in the word's text
    pub at: usize,
    pub from: Source,
    /// It stands outside double quotes where bash cuts what it comes to at its blanks: the word may become several, or none.
    pub splits: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// The value of a parameter: the expansion as it is written, without the `$` and the braces (`HOME`, `x:-y`, `1`, `@`).
    Parameter(Vec<u8>),
    /// What the commands of a `$(...)` print: the index of the first one in the list, and the one past the last.
    Output(usize, usize),
    /// The name of a file with what the commands of a `<(...)` print, and of a `>(...)`: counted in the same way.
    File(usize, usize),
}

/// One redirection on a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redirect {
    /// `>`, `>>`, `>|`, `&>`, `&>>`, `<>`, `>&`, `<`, `<&`, `<<`, `<<-`, `<<<`
    pub op: String,
    pub target: Word,
    /// Not in Go. The descriptor in front of it as it is written (`2`, `{fd}`), empty where none is.
    pub fd: Vec<u8>,
}

impl Redirect {
    /// Whether the redirection can create or truncate a file.
    pub fn writes(&self) -> bool {
        match self.op.as_str() {
            ">" | ">>" | ">|" | "&>" | "&>>" | "<>" => true,
            // ">&2" and ">&-" duplicate or close a descriptor; ">&file" writes one.
            ">&" => {
                let t = &self.target.text;
                t != b"-" && (crate::gotext::atoi(t).is_none() || !t.iter().all(u8::is_ascii_digit))
            }
            _ => false,
        }
    }

    /// Not in Go. Whether the redirection gives the command a standard input of its own. One that is only another open one
    /// (`<&3`) does not count: what that holds is not said.
    pub fn reads(&self) -> bool {
        matches!(self.op.as_str(), "<" | "<<" | "<<-" | "<<<" | "<>") && (self.fd.is_empty() || crate::gotext::atoi(&self.fd) == Some(0))
    }
}

/// What bash takes an entry of the list for. Another shell may read the same text differently, and so does bash where an
/// alias stands for `case` or `[[`: a guard that cannot rule that out takes each of them for a command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Command,
    /// One pattern of a `case` clause (`a | b)` has two), with [`Command::data`].
    Pattern,
    /// What a `[[ ... ]]` holds after its first `&&`, `||` or `(`: words to compare. A redirection behind the `]]` is as real
    /// as any (`[[ a && b ]] >f`).
    Test,
}

/// One simple command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Command {
    /// leading NAME=value words
    pub assigns: Vec<Word>,
    /// program and arguments
    pub words: Vec<Word>,
    pub redirects: Vec<Redirect>,
    /// the here-documents attached to it, as the command reads them: what the shell puts in is [`DYN`]
    pub heredocs: Vec<Word>,
    /// non-zero: commands sharing an id form one pipeline, in order
    pub pipe_id: usize,
    /// set when this command is a function definition header
    pub func_name: Vec<u8>,
    /// a for/case word list: the words are data, not a command
    pub data: bool,
    /// Not in Go.
    pub kind: Kind,
    /// Not in Go. The variable a `for` or `select` sets to each of the words.
    pub loop_var: Vec<u8>,
    /// Not in Go. Non-zero for a command inside a subshell or a substitution (`( ... )`, `$( ... )`, backticks, a process
    /// substitution): the index in the list just past the innermost one's last command. Those commands run in a shell of
    /// their own, so what one of them changes (the folder) holds for the commands after it up to this index, and for none
    /// outside.
    pub subshell_end: usize,
    /// Not in Go. For the definition of a function, one past its body's commands in the list; 0 where that is not known, which
    /// can be as far as the list goes.
    pub body_end: usize,
    /// Not in Go. Non-zero when the command's standard input is a pipe whose writer is a command of the list: that
    /// command's index plus one. It is set for the pipeline's next member and, when that member is a subshell or a
    /// compound command (`{ }`, `if`, `while`, `until`, `for`, `select`, `case`), for the commands inside it, which read
    /// what it reads (`echo x | { a; sh; }`, `echo x | a $(sh)`); a pipeline inside it has its own writers. Where the
    /// writer is itself a subshell or a compound command (`(a; b) | c`), it is the index just past its last command.
    pub reads: usize,
    /// Not in Go. With `reads`: the index of the writer's first command. One less than `reads` for a simple command; for
    /// a subshell or a compound command every command from here up to `reads` is inside it.
    pub reads_from: usize,
    /// Not in Go. With `reads`: it is that reader itself. A command inside one may read something else, what the subshell or the
    /// compound command around it is given (`a | { b; } <<< x`).
    pub reader: bool,
    /// Not in Go. Non-zero for a command that stands in a quoted word of another one, where bash finds it only if it gets that word
    /// back and reads it as a number (`f 'a[$(b)]'`): the index in the list of the command the word belongs to, plus one.
    pub quoted_in: usize,
    /// Not in Go. For a command in a loop: where the outermost one around it lies in the list. What stands further down in it may
    /// run before the command does.
    pub turns: std::ops::Range<usize>,
    /// Not in Go. Non-zero inside a subshell or a compound command that is redirected behind its end (`{ a; } <<< x`): the index in
    /// the list of the innermost such redirection's entry, plus one. That entry has in it where the next one around it is.
    pub around: usize,
    /// Not in Go. How the command follows the one before it in the list, where that says where the shell is.
    pub after: After,
    /// Not in Go. With [`After::Plain`]: it runs, and in the shell itself, so that what it sets holds from there on. No `&&` or
    /// `||` stands before it, no `&` behind it, and it is in no pipeline.
    pub certain: bool,
}

impl Command {
    /// Not in Go. The variables the command sets in its shell. The value is `None` where the text does not show it: a
    /// list, an element, what `read`, `printf -v` and the like put in. An empty name stands for any variable: the
    /// name is made at run time, or a text is run that is not in the list. A loop's variable has one entry for each word.
    pub fn sets(&self) -> Vec<(Vec<u8>, Option<Word>)> {
        let mut out = Vec::new();
        let mut unknown = |name: &[u8]| out.push((if is_name(name) { name.to_vec() } else { Vec::new() }, None));
        // ${x:=value}
        let words = self.assigns.iter().chain(&self.words).chain(self.redirects.iter().map(|r| &r.target));
        for expr in words.flat_map(|w| &w.parts).filter_map(Part::parameter) {
            let end = expr.iter().position(|c| !c.is_ascii_alphanumeric() && *c != b'_').unwrap_or(expr.len());
            if expr[end..].starts_with(b"=") || expr[end..].starts_with(b":=") || expr[end..].starts_with(b"[") {
                unknown(&expr[..end]);
            }
        }
        if !self.loop_var.is_empty() {
            match self.words.as_slice() {
                [] => unknown(&self.loop_var),
                words => out.extend(words.iter().map(|w| (self.loop_var.clone(), Some(w.clone())))),
            }
        }
        if self.data {
            return out;
        }
        if self.words.is_empty() {
            out.extend(self.assigns.iter().map(|w| assignment(w).unwrap_or_default()));
        }
        let skipped = self.words.iter().take_while(|w| matches!(w.text.as_slice(), b"builtin" | b"command")).count();
        let Some((program, args)) = self.words[skipped..].split_first() else { return out };
        // the options that take a value, and whether the first operand is a name
        let (valued, first): (&[u8], usize) = match program.text.as_slice() {
            b"declare" | b"typeset" | b"local" | b"export" | b"readonly" => {
                let (options, names): (Vec<&Word>, Vec<&Word>) = args.iter().partition(|w| matches!(w.text.first(), Some(b'-' | b'+')));
                // these change the value on its way into the variable, or name another one
                let changed = options.iter().any(|w| w.text.iter().any(|c| [DYN, b'i', b'l', b'u', b'c', b'n'].contains(c)));
                for w in names {
                    match assignment(w) {
                        Some((name, value)) => out.push((name, value.filter(|_| !changed))),
                        None if w.dynamic() || program.text == b"local" => {
                            out.push((if is_name(&w.text) { w.text.clone() } else { Vec::new() }, None))
                        }
                        None => {}
                    }
                }
                return out;
            }
            b"read" => (b"adinNptu", 0),
            b"mapfile" | b"readarray" => (b"dnOsuCc", 0),
            b"getopts" => (b"", 1),
            b"unset" => (b"", 0),
            b"printf" => (b"v", usize::MAX),
            b"wait" => (b"p", usize::MAX),
            b"let" => {
                let text = args.iter().map(|w| w.text.as_slice()).collect::<Vec<_>>().join(&b' ');
                let names = text.split(|c| !c.is_ascii_alphanumeric() && *c != b'_' && *c != DYN);
                out.extend(
                    names.filter(|n| is_name(n) || n.contains(&DYN)).map(|n| (if is_name(n) { n.to_vec() } else { Vec::new() }, None)),
                );
                return out;
            }
            b"eval" | b"source" | b"." => {
                out.push((Vec::new(), None));
                return out;
            }
            _ => return out,
        };
        let mut names: Vec<&[u8]> = Vec::new();
        let mut args = args.iter().map(|w| w.text.as_slice()).peekable();
        while let Some(a) = args.next_if(|a| a.len() > 1 && a.starts_with(b"-")) {
            if a == b"--" {
                break;
            }
            // a letter with a value takes the rest of the word, or the next one
            let Some(i) = a.iter().position(|c| valued.contains(c) || *c == DYN) else { continue };
            let value = if i + 1 < a.len() || a[i] == DYN { &a[i + 1..] } else { args.next().unwrap_or_default() };
            match (program.text.as_slice(), a[i]) {
                (_, DYN) => names.push(b""),
                (b"read", b'a') | (b"printf", b'v') | (b"wait", b'p') => names.push(value),
                _ => {}
            }
        }
        names.extend(args.skip(first));
        match program.text.as_slice() {
            b"read" if names.is_empty() => names.push(b"REPLY"),
            b"mapfile" | b"readarray" if names.is_empty() => names.push(b"MAPFILE"),
            b"getopts" => names.extend([&b"OPTARG"[..], b"OPTIND"]),
            _ => {}
        }
        for name in names {
            // an element (`a[1]`) is part of its variable
            let name = &name[..name.iter().position(|&c| c == b'[').unwrap_or(name.len())];
            out.push((if is_name(name) { name.to_vec() } else { Vec::new() }, None));
        }
        out
    }
}

/// The variable a `NAME=value` word sets, and its value; `None` for a word that sets none.
fn assignment(w: &Word) -> Option<(Vec<u8>, Option<Word>)> {
    let i = w.text.iter().position(|&c| c == b'=')?;
    let end = w.text[..i].iter().position(|c| b"[+".contains(c)).unwrap_or(i);
    let name = &w.text[..end];
    if !is_name(name) {
        return name.contains(&DYN).then(Default::default);
    }
    // `NAME+=value` is `NAME=${NAME}value`; an element is not worked out
    let old = (&w.text[end..i] == b"+").then(|| Part { at: 0, from: Source::Parameter(name.to_vec()), splits: false });
    let before = usize::from(old.is_some());
    let text = [&[DYN][..before], &w.text[i + 1..]].concat();
    // bash cuts no value at its blanks
    let own = w.parts.iter().filter(|p| p.at > i).map(|p| Part { at: p.at - i - 1 + before, from: p.from.clone(), splits: false });
    let parts = old.into_iter().chain(own).collect();
    let shown = end + before == i;
    Some((name.to_vec(), shown.then(|| Word { text, quoted: w.quoted, proc_sub: w.proc_sub, parts, ..Word::default() })))
}

/// How a command follows the one before it in the list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum After {
    /// Nothing is known: it is inside a subshell, a substitution or a compound command, or a compound command, a
    /// function, `!` or `coproc` came before it in the text (it may run more than once, later, or not at all).
    #[default]
    Unknown,
    /// It is a command of the text's own list, and so is every command before it: the commands before it in the list
    /// ran or were skipped before it, each at most once.
    Plain,
    /// `Plain`, and it runs only when the command before it in the list ended with status 0: that command is a simple
    /// command of the same list (or the last member of a pipeline of them) and `&&` stands between the two.
    And,
    /// `Plain`, and it is the next member of the pipeline the command before it in the list is in.
    Pipe,
}

impl Part {
    /// The expansion it is, when it is a parameter's.
    pub fn parameter(&self) -> Option<&[u8]> {
        match &self.from {
            Source::Parameter(text) => Some(text),
            Source::Output(..) | Source::File(..) => None,
        }
    }
}

/// Parses `src`. It fails on unterminated quotes and substitutions, which a shell would reject too. The commands come in
/// source order, nested ones included.
pub fn parse(src: &[u8]) -> Result<Vec<Command>, String> {
    parse_with(src, false)
}

/// [`parse`], where `extglob` says whether extended patterns may be switched on when bash reads the text. `!(a)` and `x+()` are
/// words then, also at the start of a command where they are a subshell and a function otherwise, and what a pattern finds is
/// only known at run time ([`DYN`]).
pub fn parse_with(src: &[u8], extglob: bool) -> Result<Vec<Command>, String> {
    let mut shared = Shared { extglob, ..Shared::default() };
    let mut cmds = Vec::new();
    Parser::new(src, &mut cmds, &mut shared).parse_seq(0)?;
    if shared.brace_command {
        return Err("${ command; } runs a command where a parameter is expected".into());
    }
    if shared.case_in_sub {
        return Err("a case inside $(...) or <(...) cannot be checked".into());
    }
    Ok(cmds)
}

/// Reads the word of a `${x:-word}`, where blanks and separators are text, and the commands that run in it: the word's parts
/// are counted in that list.
pub fn parse_value(text: &[u8]) -> Result<(Word, Vec<Command>), String> {
    let (mut cmds, mut shared) = (Vec::new(), Shared::default());
    let (word, _) = Parser::new(text, &mut cmds, &mut shared).read_word(At::Value)?;
    Ok((word, cmds))
}

const MAX_DEPTH: usize = 40;
/// How many bytes may be read again, in one parse, where a text has two readings: each such text inside another doubles
/// the work.
const MAX_REREAD: usize = 256 << 10;

const UNTERMINATED: &str = "unterminated '(' in command";
const ODD_HEREDOC: &str = "a here-document starts where bash and this check may not agree on its lines";
const JOINED_TWICE: &str = "a \\ at the end of a line where bash reads the text twice";
/// `x b=(...)` is no command of bash, but `let y=$(x b=(...))` is read with a list in it: what `let`, `declare` and the like
/// allow holds inside the substitution too, up to its first separator.
const LIST_IN_ARGUMENT: &str = "a ( right behind a word that ends with = is a list of values in some places only";

/// A here-document waiting for its body. Go holds a pointer to the command; the port names it by index once it is in `out`,
/// and by the serial of the command still being read before that.
struct Pending {
    cmd: Target,
    /// the line it ends at
    end: Vec<u8>,
    strip: bool,
    raw: bool,
    /// where the substitution ended that left it open
    left_at: usize,
}

/// Where a here-document's body goes: a command already in `out`, the one still being read, or nowhere: its command was
/// read in a text that is read again.
#[derive(Clone, Copy)]
enum Target {
    Out(usize),
    Current(u64),
    Gone,
}

/// What [`Parser::back`] puts back before a text is read a second time.
struct Mark {
    out: usize,
    left_open: usize,
    pipes: usize,
    compound: bool,
    brace_command: bool,
    case_in_sub: bool,
}

/// Bash runs a `$(...)` from a text it wrote down itself after it had read it, and that writing loses a `;` after a
/// here-document: of `$(a <<E; b; c)` it runs `a` and `b c`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Printed {
    /// no here-document so far
    No,
    /// one began in the command being read
    Heredoc,
    /// and that command ended: a `;` between two commands from here on may be lost
    After,
    /// such a `;` was read
    Lost,
}

/// What nested parsers share: Go shares the pipeline counter; the serials name the commands being read.
#[derive(Default)]
struct Shared {
    pipes: usize,
    serial: u64,
    /// a compound command, a function definition, `!` or `coproc` was read: no command from here on is [`After::Plain`]
    compound: bool,
    /// a `${ command; }` was read: the line is refused once it is read to its end, so that a line Go's parser refused
    /// keeps the reason it gave
    brace_command: bool,
    /// A `case` was read inside a `$(...)`, `<(...)` or `>(...)`. This reader ends the substitution at the `)` of the
    /// first pattern and takes the rest for words or for quoted text, where bash runs it. Refused as `brace_command` is.
    case_in_sub: bool,
    /// Something stands in or around a `case` that bash takes for a syntax error. It runs nothing of such a text, but a shell
    /// that is typed into goes on with the next line: from here on what stands in a pattern's place is listed as commands.
    broken_case: bool,
    /// how many bytes were read a second time ([`MAX_REREAD`])
    reread: usize,
    /// extended patterns may be switched on ([`parse_with`])
    extglob: bool,
}

struct Parser<'a, 'o> {
    src: &'a [u8],
    pos: usize,
    out: &'o mut Vec<Command>,
    shared: &'o mut Shared,
    depth: usize,
    /// how many `${...}` and bracket pairs are being read inside one another (through the quoted strings they hold)
    braces: usize,
    /// how many `$(...)`, `<(...)` and `>(...)` are being read inside one another
    subs: usize,
    /// how many compound commands and subshells are open around the command being read
    nest: usize,
    /// The pipes being read, innermost last: the `nest` the reading member started at, and its writer's index plus one
    /// (0: not a command of the list) with its first command's index. Entries below `reads_floor` belong to the frames
    /// around this one.
    reads: Vec<(usize, usize, usize)>,
    reads_floor: usize,
    /// the command the last separator followed, when that was `&&` or `|` after a command of the list: its index and
    /// the separator
    link: Option<(usize, u8)>,
    /// the here-documents whose bodies start on the next line
    here: Vec<Pending>,
    /// Those that a `$(...)` ended without: bash reads them first, whatever waits outside.
    left_open: Vec<Pending>,
    /// up to where the text is read a second time (two subshells that looked like arithmetic)
    again: usize,
    /// inside `$(...)`, where a line that starts with a here-document's end word and holds a `)` ends it too
    closes: bool,
    /// inside `$(...)`: whether bash 5.3 still writes the next `;` down (`Printed`)
    printed: Printed,
    /// inside `[[ ... ]]`
    cond: bool,
    /// the last word was the reserved one, or the `(`, right after `coproc`
    after_coproc: bool,
    /// a here-document was read, or an unquoted parenthesis in a `${...}` (`escapes_hold`)
    misleads: bool,
    /// double quotes are around this place, at any depth (`ansi_inside`)
    quoted: bool,
    /// the text of a here-document, which a shell may read: what bash only takes for text runs there
    body: bool,
    /// bodies read for a command not finished yet (an outer frame's), by its serial, in reading order
    stash: Vec<(u64, Word)>,
    /// the run-time parts of the word being read ([`Word::parts`])
    parts: Vec<Part>,
}

fn reserved(t: &[u8]) -> bool {
    matches!(
        t,
        b"if"
            | b"then"
            | b"else"
            | b"elif"
            | b"fi"
            | b"while"
            | b"until"
            | b"do"
            | b"done"
            | b"{"
            | b"}"
            | b"!"
            | b"time"
            | b"coproc"
            | b"esac"
    )
}

/// What is left of the reading of a text that bash may expand, or may not (a pattern, a part of an index): what this reader
/// refuses is refused, but one that ends too early is only text.
fn refusal<T>(r: Result<T, String>) -> Result<(), String> {
    match r {
        Err(e) if !e.starts_with("unterminated") && !e.starts_with("redirection") => Err(e),
        _ => Ok(()),
    }
}

/// Whether what follows a `${` names a parameter and another value for it (`x:-word`, `x=word`, `x+word`). In double quotes
/// bash takes a `<(...)` in that word for text; after any other operator (`?`, `#`, `/`) it runs it.
fn has_another_value(param: &[u8]) -> bool {
    let name = param.iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
    let rest = param.get(name.max(1)..).unwrap_or_default();
    matches!(rest.strip_prefix(b":").unwrap_or(rest).first(), Some(b'-' | b'=' | b'+'))
}

/// Whether a `[` behind this, the start of what stands in a `${...}`, opens the index of its parameter.
fn before_index(param: &[u8]) -> bool {
    let name = unjoined(param);
    let name = name.strip_prefix(b"!").or(name.strip_prefix(b"#")).unwrap_or(&name);
    name.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_') || matches!(name, [c] if b"@*#?-$!".contains(c))
}

/// What was read since an unquoted `time` at the start of a command: bash takes `-p` and then `--` as part of it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterTime {
    No,
    /// `time`
    Time,
    /// `time -p`
    Posix,
}

/// Where a command is after an unquoted `coproc` at its start.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Coproc {
    No,
    /// `coproc` was the last word
    Word,
    /// one word followed it: the coprocess's name if a compound command comes next (no redirection before it), else the
    /// program
    Named,
    /// and after that word only arguments of the form `NAME=value`, where another may still be a list
    Assigned,
}

/// The second word after `coproc` is no list of values: bash stops at a reserved word in one there (`coproc if a=(!)`), and
/// goes on with the next line.
const LIST_AFTER_COPROC: &str = "a list of values right after coproc and one word";

/// The words that start a compound command after `coproc NAME` (a subshell's `(` is not a word).
fn compound_opener(t: &[u8]) -> bool {
    matches!(t, b"{" | b"if" | b"while" | b"until" | b"for" | b"select" | b"case" | b"[[")
}

/// A compound command that is open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Opened {
    Case,
    /// `while`, `until`, `for`, `select`
    Loop,
    Other,
}

/// The words that go on with a compound command or end it.
const CLOSING: [&[u8]; 8] = [b"then", b"do", b"done", b"fi", b"else", b"elif", b"}", b"esac"];

/// What a `for`, `select` or `case` waits for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Head {
    No,
    /// the loop's variable, or `((`
    Name,
    /// the word a `case` compares
    Subject,
    /// `in`, on this line or a later one (a loop may go on with `do` instead)
    In,
}

/// Where a word stands, as far as it changes how bash reads the word.
#[derive(Clone, Copy, PartialEq, Eq)]
enum At {
    /// where `NAME=value`, `NAME[...]=value` and `NAME=(...)` are assignments
    Start,
    /// an argument of `declare` and the like, which take `NAME=(...)`
    Declared,
    /// after `coproc NAME`: as at the start, but it is an argument
    Coproc,
    /// inside `NAME=(...)`, where `[...]=value` names an element
    List,
    /// what `=~` compares with
    Regex,
    /// what `==`, `=` and `!=` in `[[ ]]` compare with
    Pattern,
    /// the word of a `${x:-word}`, where blanks and separators are text
    Value,
    Argument,
}

/// The expansions bash steps over as a whole while it looks for a closing bracket. All else there is text to it, but
/// for quotes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Inside {
    /// arithmetic: `$(...)`
    Arithmetic,
    /// a subscript: `$(...)`, `${...}`, `$[...]`, `<(...)`
    Subscript,
    /// `( ... )` in a pattern or a regular expression: none
    Pattern,
}

/// Whether bash may run something while it expands a text.
fn runs(text: &[u8]) -> bool {
    text.contains(&b'`') || text.windows(2).any(|w| matches!(w, b"$(" | b"${" | b"<(" | b">("))
}

/// Whether a text holds a command to run, once it is expanded.
pub fn runs_command(text: &[u8]) -> bool {
    text.contains(&b'`') || text.windows(2).any(|w| w == b"$(")
}

/// Whether a text may name a variable with an index in which a command runs: `a[$(b)]`.
pub fn runs_in_index(text: &[u8]) -> bool {
    runs_command(text) && (1..text.len()).any(|i| is_index(text, i))
}

/// Whether an index may begin at this place of a text: a `[` with a name before it.
fn is_index(text: &[u8], i: usize) -> bool {
    text[i] == b'[' && (matches!(text[i - 1], b'_' | DYN) || text[i - 1].is_ascii_alphanumeric())
}

fn is_name(t: &[u8]) -> bool {
    t.iter().enumerate().all(|(i, c)| *c == b'_' || c.is_ascii_alphabetic() || i > 0 && c.is_ascii_digit()) && !t.is_empty()
}

/// Whether the command is a builtin that takes `NAME=(...)` as an argument. `program` is where the program's name stands
/// after `coproc NAME a=1`.
fn takes_lists(cmd: &Command, program: usize) -> bool {
    [0, 1, program].iter().filter_map(|&i| cmd.words.get(i)).any(|w| {
        let names: [&[u8]; 8] = [b"alias", b"declare", b"eval", b"export", b"let", b"local", b"readonly", b"typeset"];
        !w.quoted && names.contains(&w.text.as_slice())
    })
}

/// Whether a word right before a `<` or `>` belongs to the redirection: `2>file`, `{fd}>file`.
fn names_descriptor(raw: &[u8]) -> bool {
    let raw = unjoined(raw);
    let braced = raw.strip_prefix(b"{").and_then(|r| r.strip_suffix(b"}")).is_some_and(|r| {
        let (name, subscript) = r.split_at(r.iter().position(|&c| c == b'[').unwrap_or(r.len()));
        is_name(name) && (subscript.is_empty() || subscript.ends_with(b"]"))
    });
    braced || crate::gotext::atoi(&raw).is_some() && raw.iter().all(u8::is_ascii_digit)
}

/// A text without its continued lines.
fn unjoined(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i..].starts_with(b"\\\n") {
            i += 2;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    out
}

/// The line a here-document ends at: its word as written, without quotes, since nothing in it is expanded. `None`: it
/// holds a substitution, which bash compares as it would print it.
fn end_word(raw: &[u8]) -> Option<Vec<u8>> {
    let raw = unjoined(raw);
    let mut out = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let rest = &raw[i..];
        match rest {
            [b'$' | b'<' | b'>', b'(', ..] => return None,
            [b'$', b'\'', ..] => {
                let (text, len) = ansi_quoted(&rest[2..])?;
                out.extend(text);
                i += 2 + len;
            }
            [b'\'', ..] => {
                let len = rest[1..].iter().position(|&c| c == b'\'')?;
                out.extend_from_slice(&rest[1..=len]);
                i += len + 2;
            }
            [b'$', b'"', ..] => i += 1,
            [b'"', ..] => {
                i += 1;
                while *raw.get(i)? != b'"' {
                    if raw[i] == b'\\' && raw.get(i + 1).is_some_and(|c| b"$`\"\\".contains(c)) {
                        i += 1;
                    }
                    out.push(raw[i]);
                    i += 1;
                }
                i += 1;
            }
            [b'\\', c, ..] => {
                out.push(*c);
                i += 2;
            }
            [c, ..] => {
                out.push(*c);
                i += 1;
            }
            [] => break,
        }
    }
    Some(out)
}

fn is_meta(c: u8) -> bool {
    b" \t\n;&|()<>".contains(&c)
}

/// The inside of `$'...'` decoded, and how far it goes with its closing quote; `None` when it has none. A NUL byte ends
/// the text, as in bash.
fn ansi_quoted(src: &[u8]) -> Option<(Vec<u8>, usize)> {
    let mut end = 0;
    while *src.get(end)? != b'\'' {
        end += if src[end] == b'\\' { 2 } else { 1 };
    }
    let (text, mut out, mut i) = (&src[..end], Vec::new(), 0);
    while i < end {
        if text[i] != b'\\' {
            out.push(text[i]);
            i += 1;
            continue;
        }
        let before = out.len();
        i += 1 + ansi_escape(&text[i + 1..], &mut out);
        if out[before..] == [0] {
            out.pop();
            break;
        }
    }
    Some((out, end + 1))
}

/// Decodes the escape that `t` starts with (its backslash is taken); returns its length.
fn ansi_escape(t: &[u8], out: &mut Vec<u8>) -> usize {
    let number = |from: usize, radix: u32, most: usize| {
        let digits = t[from..].iter().take(most).map_while(|&c| (c as char).to_digit(radix));
        digits.fold((0u32, 0), |(n, len), d| (n.wrapping_mul(radix).wrapping_add(d), len + 1))
    };
    let Some(&c) = t.first() else { return 0 };
    out.push(match c {
        b'n' => b'\n',
        b't' => b'\t',
        b'r' => b'\r',
        b'a' => 7,
        b'b' => 8,
        b'e' | b'E' => 27,
        b'f' => 12,
        b'v' => 11,
        b'\\' | b'\'' | b'"' | b'?' => c,
        b'0'..=b'7' => {
            let (n, len) = number(0, 8, 3);
            out.push(n as u8);
            return len;
        }
        b'x' if t.get(1) == Some(&b'{') => {
            let (n, len) = number(2, 16, usize::MAX);
            out.push(n as u8);
            return 2 + len + usize::from(t.get(2 + len) == Some(&b'}'));
        }
        b'x' | b'u' | b'U' => {
            let (n, len) = number(
                1,
                16,
                if c == b'x' {
                    2
                } else if c == b'u' {
                    4
                } else {
                    8
                },
            );
            match len {
                0 => out.extend([b'\\', c]),
                _ if c == b'x' => out.push(n as u8),
                // Go writes U+FFFD for anything that is not a valid character (a surrogate, above U+10FFFF)
                _ => out.extend_from_slice(char::from_u32(n).unwrap_or('\u{FFFD}').encode_utf8(&mut [0; 4]).as_bytes()),
            }
            return 1 + len;
        }
        // a control character; a backslash is written twice
        b'c' if t.len() > 1 => {
            out.push(if t[1] == b'?' { 0x7f } else { t[1].to_ascii_uppercase() & 0x1f });
            return if t[1..].starts_with(b"\\\\") { 3 } else { 2 };
        }
        _ => {
            out.extend([b'\\', c]);
            return 1;
        }
    });
    1
}

/// The command being read in `parse_seq`, with a serial so a here-document pending on it can find it after it is finished.
struct Current {
    cmd: Command,
    serial: u64,
}

impl<'a, 'o> Parser<'a, 'o> {
    fn new(src: &'a [u8], out: &'o mut Vec<Command>, shared: &'o mut Shared) -> Self {
        Parser {
            src,
            pos: 0,
            out,
            shared,
            depth: 0,
            braces: 0,
            subs: 0,
            nest: 0,
            reads: Vec::new(),
            reads_floor: 0,
            link: None,
            here: Vec::new(),
            left_open: Vec::new(),
            again: 0,
            closes: false,
            misleads: false,
            printed: Printed::No,
            cond: false,
            after_coproc: false,
            quoted: false,
            body: false,
            stash: Vec::new(),
            parts: Vec::new(),
        }
    }

    fn next_pipe(&mut self) -> usize {
        self.shared.pipes += 1;
        self.shared.pipes
    }

    fn next_serial(&mut self) -> u64 {
        self.shared.serial += 1;
        self.shared.serial
    }

    fn eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    /// The character at `at`, 0 past the end.
    fn byte(&self, at: usize) -> u8 {
        self.src.get(at).copied().unwrap_or(0)
    }

    fn peek(&self) -> u8 {
        self.byte(self.pos)
    }

    /// `at`, past the continued lines that start there: bash drops a `\` at a line's end with the line break before it
    /// reads on, also in the middle of an operator. Not so inside single quotes and comments.
    fn join(&self, mut at: usize) -> usize {
        while self.byte(at) == b'\\' && self.byte(at + 1) == b'\n' {
            at += 2;
        }
        at
    }

    /// Past the current character.
    fn step(&mut self) {
        self.pos = self.join(self.pos + 1);
    }

    /// The character after the current one.
    fn second(&self) -> u8 {
        self.byte(self.join(self.pos + 1))
    }

    /// The first position at or after `at` that holds no blank.
    fn past_blanks(&self, at: usize) -> usize {
        let mut at = self.join(at);
        while matches!(self.byte(at), b' ' | b'\t') {
            at = self.join(at + 1);
        }
        at
    }

    /// Where `( )` ends when it stands at the current position.
    fn empty_parens(&self) -> Option<usize> {
        let close = self.past_blanks(self.pos + 1);
        (self.peek() == b'(' && self.byte(close) == b')').then_some(close + 1)
    }

    /// Reads a subshell or a substitution up to its ')' and marks its commands with where it ends.
    fn subshell(&mut self) -> Result<(), String> {
        let start = self.out.len();
        self.nest += 1;
        let r = self.parse_seq(b')');
        self.nest -= 1;
        self.mark_subshell(start);
        r
    }

    /// The commands of `$(...)`, `<(...)` or `>(...)`, read from after its `(`. `dollar`: it may be `$((...))`, a number, and
    /// the answer is false then.
    fn substitution(&mut self, dollar: bool) -> Result<bool, String> {
        self.pos = self.join(self.pos);
        if self.peek() == b'(' {
            return self.double(dollar);
        }
        self.commands().map(|()| true)
    }

    fn commands(&mut self) -> Result<(), String> {
        // bash reads it on its own: the here-documents and the `[[` around it wait until it ends
        let here = std::mem::take(&mut self.here);
        let (closes, cond) = (std::mem::replace(&mut self.closes, true), std::mem::replace(&mut self.cond, false));
        let printed = std::mem::replace(&mut self.printed, Printed::No);
        self.subs += 1;
        let r = self.subshell();
        self.subs -= 1;
        (self.closes, self.cond, self.printed) = (closes, cond, printed);
        let left_at = self.pos;
        self.left_open.extend(std::mem::replace(&mut self.here, here).into_iter().map(|h| Pending { left_at, ..h }));
        r
    }

    /// `$((`, `<((` and `>((`, read from the second `(`. Bash takes everything up to the `)` that closes the first one,
    /// the way it reads arithmetic, and looks then what it has: arithmetic after a `$` when the second `(` is closed
    /// right before, else a list of commands that begins with a subshell (`$((a); (b))`).
    fn double(&mut self, dollar: bool) -> Result<bool, String> {
        let (from, mark, left_open) = (self.pos, self.mark(), self.left_open.len());
        self.pos += 1;
        self.pair(b'(', b')', Inside::Arithmetic, &mut Vec::new())?;
        self.pos = self.join(self.pos);
        if dollar && self.peek() == b')' {
            self.pos += 1;
            self.no_comment(from)?;
            return self.stays_arithmetic(from).map(|()| false);
        }
        self.pair(b'(', b')', Inside::Arithmetic, &mut Vec::new())?;
        self.back(mark, from)?;
        if !dollar {
            // bash looks for the end of `<((` in both ways
            let end = std::mem::replace(&mut self.pos, from);
            self.left_open.truncate(left_open);
            self.commands()?;
            if self.pos != end || self.left_open.len() > left_open {
                return Err("a <(( or >(( ends at another place when its commands are read".into());
            }
            return Ok(true);
        }
        self.no_comment(from)?;
        let src = self.src;
        self.sub(&src[from..self.pos - 1], self.quoted).map(|()| true)
    }

    /// Bash looks at the text of a `$((...))`, which begins at `from`, once more before it works it out, and runs it as
    /// commands when its parentheses do not add up. It counts them all but the quoted ones, also in a `${x:-(}`.
    fn stays_arithmetic(&mut self, from: usize) -> Result<(), String> {
        let src = self.src;
        let text = &src[from + 1..self.pos - 2];
        if !text.iter().any(|c| b"()".contains(c)) {
            return Ok(());
        }
        self.reread(text.len())?;
        if self.adds_up(text) {
            return Ok(());
        }
        Err("bash may run a $(( ... )) as commands when its parentheses do not add up".into())
    }

    /// Refuses a `#` in the text of a `$((`, which begins at `from`, that makes the end of it uncertain: bash finds that
    /// end twice, and only the second time a `#` after a blank starts a comment.
    fn no_comment(&self, from: usize) -> Result<(), String> {
        for line in self.src[from..self.pos].split(|&c| c == b'\n') {
            let comment = (0..line.len()).find(|&i| line[i] == b'#' && (i == 0 || is_meta(line[i - 1])));
            if comment.is_some_and(|i| line[i..].iter().any(|c| b"()'\"`$\\".contains(c))) {
                return Err("a # inside $(( ... )) may start a comment for bash".into());
            }
        }
        Ok(())
    }

    /// `((` where a command may start, read when it is arithmetic: when the `)` that closes the second `(` has another
    /// right behind it. Else false: two subshells are opened.
    fn arithmetic(&mut self) -> Result<bool, String> {
        let (from, mark) = (self.pos, self.mark());
        self.step();
        self.pos += 1;
        self.pair(b'(', b')', Inside::Arithmetic, &mut Vec::new())?;
        if self.peek() == b')' {
            self.pos += 1;
            return Ok(true);
        }
        // bash reads what it took so far again, but not for the lines of a here-document (`read_heredocs`)
        self.again = self.again.max(self.pos);
        self.back(mark, from)?;
        self.pos = from;
        Ok(false)
    }

    /// `!(`: a subshell whose status is turned round, or a pattern where `extglob` is on (`parse_with`). Read as the subshell; an
    /// error where the two end at different places.
    fn not_or_pattern(&mut self) -> Result<(), String> {
        let (from, mark, here, left_open) = (self.pos, self.mark(), self.here.len(), self.left_open.len());
        self.pos += 1;
        self.pair(b'(', b')', Inside::Pattern, &mut Vec::new())?;
        let end = self.pos;
        self.back(mark, from)?;
        self.left_open.truncate(left_open);
        self.pos = from + 1;
        self.subshell()?;
        if self.pos != end || self.here.len() != here || self.left_open.len() != left_open {
            return Err("a !( ... ) reads differently as a pattern and as a subshell".into());
        }
        Ok(())
    }

    fn mark(&self) -> Mark {
        let s = &self.shared;
        Mark {
            out: self.out.len(),
            left_open: self.left_open.len(),
            pipes: s.pipes,
            compound: s.compound,
            brace_command: s.brace_command,
            case_in_sub: s.case_in_sub,
        }
    }

    /// Forgets the commands read since `m`: their text, from `from` to here, is read again, as something else.
    fn back(&mut self, m: Mark, from: usize) -> Result<(), String> {
        // bash has joined its lines by then, also those in a comment or a here-document
        if self.src[from..self.pos].windows(2).any(|w| w == b"\\\n") {
            return Err(JOINED_TWICE.into());
        }
        self.out.truncate(m.out);
        // their here-documents are read all the same
        for h in &mut self.left_open[m.left_open..] {
            h.cmd = Target::Gone;
        }
        let s = &mut *self.shared;
        (s.pipes, s.compound, s.brace_command, s.case_in_sub) = (m.pipes, m.compound, m.brace_command, m.case_in_sub);
        self.reread(self.pos - from)
    }

    /// Counts a text that is read twice.
    fn reread(&mut self, len: usize) -> Result<(), String> {
        self.shared.reread += len;
        if self.shared.reread > MAX_REREAD {
            return Err("too much of the command has two readings".into());
        }
        Ok(())
    }

    /// Whether every parenthesis of `text` outside quotes has its other half, as bash counts them.
    fn adds_up(&mut self, text: &[u8]) -> bool {
        let (mut cmds, mut open) = (Vec::new(), 0usize);
        let mut shared = Shared { reread: self.shared.reread, extglob: self.shared.extglob, ..Shared::default() };
        let mut p = Parser { depth: self.depth, braces: self.braces, ..Parser::new(text, &mut cmds, &mut shared) };
        while !p.eof() {
            match p.peek() {
                b'(' => open += 1,
                b')' if open == 0 => return false,
                b')' => open -= 1,
                b'\\' => p.pos += 1,
                b'$' if p.byte(p.pos + 1) == b'\'' => match ansi_quoted(&text[p.pos + 2..]) {
                    Some((quoted, len)) if !quoted.contains(&b'\'') => p.pos += len + 1,
                    _ => return false,
                },
                b'\'' => match text[p.pos + 1..].iter().position(|&c| c == b'\'') {
                    Some(len) => p.pos += len + 1,
                    None => return false,
                },
                b'"' => {
                    p.pos += 1;
                    if p.read_double(&mut Vec::new(), true).is_err() {
                        return false;
                    }
                    continue;
                }
                _ => {}
            }
            p.pos += 1;
        }
        self.shared.reread = shared.reread;
        open == 0
    }

    fn mark_subshell(&mut self, start: usize) {
        let end = self.out.len();
        for c in &mut self.out[start..] {
            if c.subshell_end == 0 {
                c.subshell_end = end;
            }
        }
    }

    /// Notes the outermost loop around the commands from `start` on.
    fn mark_loop(&mut self, start: usize) {
        let turns = start..self.out.len();
        for c in &mut self.out[start..] {
            c.turns = turns.clone();
        }
    }

    /// parse_seq reads commands until EOF (term == 0) or the matching ')' (term == b')').
    fn parse_seq(&mut self, term: u8) -> Result<(), String> {
        self.depth += 1;
        let (nest, floor) = (self.nest, self.reads_floor);
        self.reads_floor = self.reads.len();
        let r = self.parse_seq_inner(term);
        // compound commands and pipes left open end with the text
        self.reads.truncate(self.reads_floor);
        self.reads_floor = floor;
        self.nest = nest;
        self.depth -= 1;
        r
    }

    /// Ends the command being read. `sep`: what ended it, `|` for a pipe, `&` for `&&`, 0 for anything else. `from`: the
    /// length of the list when this member of the pipeline began.
    fn finish(&mut self, cur: &mut Current, pipe: &mut usize, sep: u8, from: usize) -> Result<(), String> {
        let cmd = std::mem::take(&mut cur.cmd);
        let quoted = self.evaluated(&cmd)?;
        let mut pushed = None;
        // what is redirected behind a subshell or a compound command stands in an entry of its own
        let behind = cmd.words.is_empty() && cmd.assigns.is_empty() && cmd.func_name.is_empty() && cmd.loop_var.is_empty();
        let link = self.link.take();
        // the pipes inside a compound command that ended without a separator (`{ a | while b; do c; done }`)
        while self.reads.len() > self.reads_floor && self.reads.last().is_some_and(|r| r.0 > self.nest) {
            self.reads.pop();
        }
        if !cmd.words.is_empty()
            || !cmd.assigns.is_empty()
            || !cmd.redirects.is_empty()
            || !cmd.func_name.is_empty()
            || !cmd.loop_var.is_empty()
        {
            if sep == b'|' && *pipe == 0 {
                *pipe = self.next_pipe();
            }
            let mut cmd = cmd;
            if !cmd.func_name.is_empty() {
                self.shared.compound = true;
            }
            cmd.pipe_id = *pipe;
            cmd.certain &= *pipe == 0;
            if let Some(r) = self.reads.last() {
                (cmd.reads, cmd.reads_from) = (r.1, r.2);
                cmd.reader = r.1 != 0 && r.0 == self.nest;
            }
            cmd.after = match link {
                _ if self.shared.compound || self.nest != 0 => After::Unknown,
                Some((before, b'&')) if before + 1 == self.out.len() => After::And,
                Some((before, b'|')) if before + 1 == self.out.len() => After::Pipe,
                _ => After::Plain,
            };
            let serial = cur.serial;
            let mut i = 0;
            while i < self.stash.len() {
                if self.stash[i].0 == serial {
                    cmd.heredocs.push(self.stash.remove(i).1);
                } else {
                    i += 1;
                }
            }
            let idx = self.out.len();
            self.out[quoted..].iter_mut().for_each(|c| c.quoted_in = idx + 1);
            if behind {
                self.out[from..].iter_mut().filter(|c| c.around == 0).for_each(|c| c.around = idx + 1);
            }
            self.out.push(cmd);
            pushed = Some(idx);
            // here-documents waiting for this command now point at its place in out
            for h in &mut self.here {
                if let Target::Current(s) = h.cmd {
                    if s == cur.serial {
                        h.cmd = Target::Out(idx);
                    }
                }
            }
        }
        // a command that was dropped (nothing in it) cannot have here-documents: a "<<" adds a redirect
        if sep != b'|' {
            *pipe = 0;
        }
        cur.serial = self.next_serial();
        if let (Some(i), b'&' | b'|') = (pushed, sep) {
            self.link = Some((i, sep));
        }
        // Who reads what: the member of a pipeline that started at this depth ends here. After a `|` the next member
        // reads this command, or the commands of the subshell or compound command that ended here (none when it held
        // no command).
        let writer = match (sep, pushed) {
            (b'|', Some(i)) if behind => Some((i + 1, from)),
            (b'|', Some(i)) => Some((i + 1, i)),
            (b'|', None) if from < self.out.len() => Some((self.out.len(), from)),
            (b'|', None) => Some((0, 0)),
            _ => None,
        };
        let own = self.reads.len() > self.reads_floor && self.reads.last().is_some_and(|r| r.0 == self.nest);
        match (own, writer) {
            (true, Some(w)) => {
                if let Some(top) = self.reads.last_mut() {
                    (top.1, top.2) = w;
                }
            }
            (true, None) => {
                self.reads.pop();
            }
            (false, Some(w)) => self.reads.push((self.nest, w.0, w.1)),
            (false, None) => {}
        }
        Ok(())
    }

    /// Lists what a builtin runs out of a quoted word: it expands the subscript of a variable it is given by name
    /// (`let 'a[$(x)]=1'`, `test -v 'a[$(x)]'`), and `declare -a` the text of a list (`'a=($(x))'`). A quoted value that
    /// names such a variable is expanded where bash expects a number later: `x='a[$(b)]'; ((x))`. It may come there from
    /// any word (`read x <<<'a[$(b)]'`, `set -- 'a[$(b)]'; (($1))`), of which only the subscript is looked into. Returned is where
    /// what those hold begins in the list ([`Command::quoted_in`]).
    fn evaluated(&mut self, cmd: &Command) -> Result<usize, String> {
        let program = cmd.words.iter().map(|w| w.text.as_slice()).find(|t| !matches!(*t, b"builtin" | b"command"));
        let made = |p: &[u8]| p.iter().any(|c| [DYN, b'*', b'?', b'{'].contains(c));
        let declares = |p: &[u8]| made(p) || matches!(p, b"declare" | b"typeset" | b"local" | b"export" | b"readonly");
        let names = |p: &[u8]| declares(p) || matches!(p, b"let" | b"unset" | b"read" | b"wait" | b"printf" | b"test" | b"[" | b"[[");
        let named = cmd.kind == Kind::Test || program.is_some_and(names);
        let words = if cmd.data || !named { &[] } else { &cmd.words[..] };
        for w in cmd.assigns.iter().chain(words).filter(|w| w.quoted) {
            if let Some(i) = w.text.iter().position(|&c| c == b'[').filter(|&i| i > 0) {
                // an unknown part may be empty: `"a[\$$x(b)]"`
                let unknown = |i: usize, t: &[u8]| t[i] == DYN && i > 0 && t[i - 1] == b'$' && t.get(i + 1) == Some(&b'(');
                let text: Vec<u8> = (i..w.text.len()).filter(|&i| !unknown(i, &w.text)).map(|i| w.text[i]).collect();
                self.as_index(&text)?;
            }
        }
        for w in words.iter().filter(|w| w.quoted && program.is_some_and(declares)) {
            let Some(i) = w.text.iter().position(|&c| c == b'=') else { continue };
            let value = &w.text[i + 1..];
            let runs = value.contains(&b'`') || value.windows(2).any(|t| b"$<>".contains(&t[0]) && t[1] == b'(');
            if value.starts_with(b"(") && runs {
                self.reread(value.len())?;
                let nest = self.nest;
                self.inner(value, nest).list_value()?;
            }
        }
        let start = self.out.len();
        let others = if words.is_empty() { &cmd.words[..] } else { &[] };
        let here = cmd.redirects.iter().filter(|r| r.op == "<<<").map(|r| &r.target);
        for w in others.iter().chain(here).filter(|w| w.quoted && runs_command(&w.text)) {
            for i in (1..w.text.len()).filter(|&i| is_index(&w.text, i)) {
                self.subscript(&w.text[i..])?;
            }
        }
        Ok(start)
    }

    /// Lists what runs in the subscript a text begins with. One that does not end is none.
    fn subscript(&mut self, text: &[u8]) -> Result<(), String> {
        let (nest, start) = (self.nest + 1, self.out.len());
        let mut p = self.inner(text, nest);
        p.pos = 1;
        let r = p.pair(b'[', b']', Inside::Subscript, &mut Vec::new());
        let read = p.pos;
        self.mark_subshell(start);
        self.reread(read)?;
        match r {
            Err(e) if e.starts_with("unterminated") => {
                self.out.truncate(start);
                Ok(())
            }
            r => r,
        }
    }

    fn parse_seq_inner(&mut self, term: u8) -> Result<(), String> {
        if self.depth > MAX_DEPTH {
            return Err("command nesting is too deep".into());
        }
        let serial = self.next_serial();
        let in_test = if self.cond { Kind::Test } else { Kind::Command };
        let mut cur = Current { cmd: Command { kind: in_test, ..Command::default() }, serial };
        let mut pipe = 0usize;
        let mut head = Head::No;
        let mut after_time = AfterTime::No;
        let mut coproc = Coproc::No;
        let mut program = 0; // the word after `coproc NAME a=1`
        let mut may_skip = false; // a `&&` or `||` was the last separator with a command before it
        let mut descriptor = Vec::new(); // what stands right before the redirection that comes next
        let mut tested = false; // the last word was the `]]` that ends a `[[`
        let mut equals = None; // where the last word ended, when that was with a `=`
        let (mut piped, mut piped_time) = (false, false); // nothing was read since a `|`, and it was so before a `time`
        let nest_floor = self.nest; // a closing word with nothing open in this frame closes nothing
                                    // where the pipeline's member being read began in the list, for each compound command open in this frame
        let mut starts = vec![self.out.len()];
        // the compound commands open in this frame, and whether the patterns of a clause may come next
        let (mut opened, mut clause) = (Vec::new(), false);
        let (mut loops, mut turns) = (0, 0); // how many of them are loops, and where the first of those begins in the list
        let nothing = |c: &Command| c.words.is_empty() && c.assigns.is_empty() && c.redirects.is_empty();
        // the functions whose bodies are still being read: how deep each was defined, and where it is in the list
        let mut bodies: Vec<(usize, usize)> = Vec::new();

        macro_rules! finish {
            ($sep:expr) => {
                finish!($sep, $sep == b'&', true)
            };
            // whether the next command may be skipped, and whether this one runs in the shell itself
            ($sep:expr, $skip:expr, $here:expr) => {{
                let ends = !nothing(&cur.cmd) || !cur.cmd.func_name.is_empty() || !cur.cmd.loop_var.is_empty();
                cur.cmd.certain = $here && !may_skip;
                may_skip = $skip || may_skip && !ends && $sep == 0;
                self.shared.broken_case |= matches!(head, Head::Subject | Head::In) && cur.cmd.loop_var.is_empty();
                let open = self.nest - nest_floor;
                starts.resize(open + 1, self.out.len());
                self.finish(&mut cur, &mut pipe, $sep, starts[open])?;
                starts[open] = self.out.len();
                // (a line break may stand between the name and the body)
                if let Some((_, at)) = bodies.pop_if(|(nest, at)| *nest == self.nest && self.out.len() > *at + 1) {
                    self.out[at].body_end = self.out.len();
                }
                cur.cmd.kind = if self.cond { Kind::Test } else { Kind::Command };
                head = Head::No;
                after_time = AfterTime::No;
                (coproc, program) = (Coproc::No, 0);
                (piped, piped_time) = ($sep == b'|', false);
                if self.printed == Printed::Heredoc {
                    self.printed = Printed::After;
                }
            }};
        }

        // ends the header of a function (one with an empty name is not listed: `''()`)
        macro_rules! define {
            ($name:expr) => {{
                let before = self.out.len();
                cur.cmd.func_name = $name;
                finish!(0);
                if self.out.len() > before {
                    bodies.push((self.nest, self.out.len() - 1));
                }
            }};
        }

        loop {
            self.pos = self.past_blanks(self.pos);
            if self.eof() {
                cur.cmd.certain = !may_skip;
                let from = starts.get(self.nest - nest_floor).copied().unwrap_or(self.out.len());
                self.finish(&mut cur, &mut pipe, 0, from)?;
                if term != 0 {
                    return Err(UNTERMINATED.into());
                }
                if loops > 0 {
                    self.mark_loop(turns);
                }
                return Ok(());
            }
            if clause && !b"\n#".contains(&self.peek()) {
                clause = false;
                if self.patterns()? {
                    finish!(0);
                    continue;
                }
            }
            let at = match cur.cmd.words.last() {
                _ if cur.cmd.data => At::Argument,
                Some(w) if self.cond && !w.quoted => match w.text.as_slice() {
                    b"=~" => At::Regex,
                    b"==" | b"=" | b"!=" => At::Pattern,
                    _ => At::Argument,
                },
                None if !self.cond => At::Start,
                _ if coproc != Coproc::No => At::Coproc,
                _ if !self.cond && takes_lists(&cur.cmd, program) => At::Declared,
                _ => At::Argument,
            };
            let c = self.peek();
            if self.printed == Printed::Lost && !b"\n#".contains(&c) {
                self.printed = Printed::After;
                if c != b')' && !self.closing_word() {
                    return Err("bash loses a ; that follows a here-document inside $(...): a line break is safe there".into());
                }
            }
            let behind = std::mem::take(&mut piped);
            match c {
                b'#' => {
                    self.comment();
                    piped = behind;
                }
                b'\n' => {
                    self.pos += 1;
                    // "a |\n b" is still one pipeline, and "for x\n in" one loop
                    if behind {
                        piped = true;
                    } else if head != Head::In {
                        finish!(0);
                    }
                    self.read_heredocs()?;
                }
                b';' => {
                    self.step();
                    let mut signs = vec![b';'];
                    while self.peek() == b';' || self.peek() == b'&' {
                        signs.push(self.peek());
                        self.step();
                    }
                    let after = self.printed == Printed::After;
                    finish!(0);
                    clause = matches!(signs.as_slice(), b";;" | b";&" | b";;&") && opened.last() == Some(&Opened::Case);
                    if after {
                        self.printed = Printed::Lost;
                    }
                }
                b'&' => {
                    self.step();
                    match self.peek() {
                        // &> and &>>
                        b'>' => {
                            coproc = Coproc::No;
                            self.read_redirect(&mut cur, "&", Vec::new())?;
                        }
                        b'&' => {
                            self.step();
                            finish!(b'&');
                        }
                        _ => finish!(0, false, false),
                    }
                }
                b'|' if at != At::Regex => {
                    self.step();
                    if self.peek() == b'|' {
                        self.step();
                        finish!(0, true, true);
                    } else {
                        if self.peek() == b'&' {
                            self.step();
                        }
                        finish!(b'|');
                    }
                }
                b')' => {
                    self.pos += 1;
                    finish!(0);
                    if term == b')' {
                        if loops > 0 {
                            self.mark_loop(turns);
                        }
                        return Ok(());
                    }
                    // A stray ')' (a case pattern terminator) just ends a command.
                }
                b'(' if at != At::Regex => {
                    if equals == Some(self.pos) && self.empty_parens().is_none() {
                        return Err(LIST_IN_ARGUMENT.into());
                    }
                    if coproc == Coproc::Named {
                        // "coproc NAME ( ... )": NAME names the coprocess, it is not a program
                        cur.cmd.words.clear();
                        coproc = Coproc::No;
                    }
                    if head == Head::Name && self.second() == b'(' {
                        // for ((...; ...; ...))
                        self.step();
                        self.pos += 1;
                        let mut parts = Vec::new();
                        self.pair(b'(', b')', Inside::Arithmetic, &mut parts)?;
                        if self.peek() != b')' || parts.iter().filter(|&&c| c == b';').count() != 2 {
                            return Err("a for (( ... )) that is not (( a; b; c ))".into());
                        }
                        self.pos += 1;
                        finish!(0);
                        continue;
                    }
                    let name = match &cur.cmd.words[..] {
                        // `time -a()`: the word was listed as an option of the time program
                        [time, name] if time.text == b"time" && !time.quoted => Some(name),
                        [name] => Some(name),
                        _ => None,
                    };
                    let name = name.filter(|name| cur.cmd.assigns.is_empty() && !name.dynamic()).map(|name| name.text.clone());
                    if let Some((name, end)) = name.zip(self.empty_parens()).filter(|_| !self.cond) {
                        // name() function definition
                        self.pos = end;
                        cur.cmd.words.clear();
                        define!(name);
                        continue;
                    }
                    if self.second() == b'(' && nothing(&cur.cmd) && !self.cond && self.arithmetic()? {
                        continue;
                    }
                    self.pos += 1;
                    self.after_coproc = coproc == Coproc::Word;
                    self.subshell()?;
                }
                // a comparison
                b'<' | b'>' if self.cond && self.second() != b'(' => {
                    self.step();
                    cur.cmd.words.push(Word { text: vec![c], ..Word::default() });
                }
                b'<' | b'>' if self.second() != b'(' => {
                    coproc = Coproc::No;
                    self.read_redirect(&mut cur, "", std::mem::take(&mut descriptor))?;
                }
                _ => {
                    let from = self.pos;
                    let after_coproc = std::mem::take(&mut self.after_coproc);
                    let (w, given) = self.read_word(at)?;
                    equals = w.text.ends_with(b"=").then_some(self.pos);
                    if after_coproc && !w.list.is_empty() {
                        return Err(LIST_AFTER_COPROC.into());
                    }
                    let assigns = given && at == At::Start;
                    if self.cond {
                        self.cond = w.quoted || w.text != b"]]";
                        tested = !self.cond;
                        cur.cmd.words.push(w);
                        continue;
                    }
                    let glued = matches!(self.peek(), b'<' | b'>') && self.second() != b'(';
                    if glued && !w.quoted && names_descriptor(&self.src[from..self.pos]) {
                        descriptor = unjoined(&self.src[from..self.pos]);
                        continue;
                    }
                    if glued && w.quoted && w.text.starts_with(b"{") {
                        // `{a['$(b)']}>f` stores the descriptor in a variable, whose index is expanded
                        self.as_index(&w.text)?;
                    }
                    match head {
                        Head::Name => {
                            cur.cmd.loop_var = w.text;
                            head = Head::In;
                            continue;
                        }
                        Head::Subject => {
                            cur.cmd.words.push(w);
                            head = Head::In;
                            continue;
                        }
                        Head::In if !w.quoted && w.text == b"in" => {
                            head = Head::No;
                            if cur.cmd.loop_var.is_empty() {
                                finish!(0);
                                clause = opened.last() == Some(&Opened::Case);
                            }
                            continue;
                        }
                        // "for x do": the words are the positional parameters
                        Head::In if !w.quoted && w.text == b"do" => {
                            finish!(0);
                            continue;
                        }
                        _ => {}
                    }
                    if cur.cmd.data {
                        // `case x y in`
                        self.shared.broken_case |= head == Head::In && cur.cmd.loop_var.is_empty();
                        cur.cmd.words.push(w);
                        continue;
                    }
                    if tested && !w.quoted && CLOSING.contains(&w.text.as_slice()) {
                        // `if [[ a ]] then b`
                        finish!(0);
                    }
                    tested = false;
                    if coproc == Coproc::Assigned && !given {
                        (coproc, program) = (Coproc::No, cur.cmd.words.len());
                    }
                    if coproc == Coproc::Named {
                        // "coproc NAME compound-command": the word after `coproc` named the coprocess, and the compound
                        // command's first word is read as the start of a command (bash takes NAME only before one).
                        // The word that goes on with the compound command around it ends this one: `coproc a do b`
                        coproc = Coproc::No;
                        if !w.quoted && compound_opener(&w.text) {
                            cur.cmd.words.clear();
                        } else if !w.quoted && CLOSING.contains(&w.text.as_slice()) {
                            finish!(0);
                        } else if given {
                            coproc = Coproc::Assigned;
                        }
                    }
                    let at_start = nothing(&cur.cmd);
                    if self.subs > 0 && cur.cmd.words.is_empty() && cur.cmd.assigns.is_empty() && !at_start && !w.quoted {
                        // `$(>f ! sudo id)`: bash writes the redirection behind the words, and `!` is no program then
                        let option = after_time != AfterTime::No && w.text.starts_with(b"-");
                        if option || reserved(&w.text) || compound_opener(&w.text) || w.text == b"function" {
                            return Err("inside $(...) bash moves a redirection behind the reserved word after it".into());
                        }
                    }
                    let word = !w.quoted && (reserved(&w.text) || compound_opener(&w.text) || w.text == b"function");
                    if at_start && piped_time && (word || self.src[from..self.pos].contains(&b'[')) {
                        return Err("time behind a | is a program, and what follows it is no reserved word and no index".into());
                    }
                    if at_start && after_time != AfterTime::No {
                        // bash reads `time [-p] [--]` and then the pipeline it times
                        let was = std::mem::replace(&mut after_time, AfterTime::No);
                        if !w.quoted && w.text == b"-p" && was == AfterTime::Time {
                            after_time = AfterTime::Posix;
                            continue;
                        }
                        if !w.quoted && w.text == b"--" {
                            continue;
                        }
                        if w.text.starts_with(b"-") && !w.text.iter().any(|c| [DYN, b'*', b'?', b'[', b'{'].contains(c)) {
                            // Any other option: bash looks for a program of that name and fails, but a shell where `time`
                            // is not a reserved word (dash, bash in POSIX mode) runs the time program with it. Read the
                            // stricter way: `time` is the program, and the guards know which of its options take a value.
                            // An option made at run time (a variable, a glob, a brace) stays the command's first word:
                            // whether it takes a value, and so which word is the program, is not known.
                            cur.cmd.words.push(Word { text: b"time".to_vec(), ..Word::default() });
                            cur.cmd.words.push(w);
                            continue;
                        }
                    }
                    // `coproc time x` runs the time program
                    let timed = coproc == Coproc::Word && w.text == b"time";
                    if at_start && !w.quoted && reserved(&w.text) && !timed {
                        self.after_coproc = coproc == Coproc::Word;
                        coproc = Coproc::No;
                        self.shared.compound |= w.text != b"time";
                        match w.text.as_slice() {
                            b"time" => (after_time, piped_time) = (AfterTime::Time, behind),
                            b"coproc" => coproc = Coproc::Word,
                            b"!" if self.byte(self.pos) == b'(' => self.not_or_pattern()?,
                            b"{" | b"if" | b"while" | b"until" => {
                                self.nest += 1;
                                opened.push(if matches!(w.text.as_slice(), b"while" | b"until") { Opened::Loop } else { Opened::Other });
                                starts.resize(self.nest - nest_floor + 1, self.out.len());
                            }
                            b"}" | b"fi" | b"done" | b"esac" => {
                                self.nest -= usize::from(self.nest > nest_floor);
                                // `for x in 1; { a; }` leaves its `for` open here
                                let closed = opened.pop();
                                self.shared.broken_case |= closed.is_none_or(|c| (c == Opened::Case) != (w.text == b"esac"));
                                if closed == Some(Opened::Loop) {
                                    loops -= 1;
                                    if loops == 0 {
                                        self.mark_loop(turns);
                                    }
                                }
                            }
                            _ => {}
                        }
                        if opened.last() == Some(&Opened::Loop) && matches!(w.text.as_slice(), b"while" | b"until") {
                            turns = if loops == 0 { self.out.len() } else { turns };
                            loops += 1;
                        }
                        continue;
                    }
                    if coproc == Coproc::Word {
                        let name = at_start && !assigns && !(!w.quoted && compound_opener(&w.text));
                        coproc = if name { Coproc::Named } else { Coproc::No };
                    }
                    if at_start && !w.quoted {
                        // the word of a pattern in a `case` is none of these
                        let pattern = matches!(self.byte(self.past_blanks(self.pos)), b')' | b'|');
                        self.shared.compound |= matches!(w.text.as_slice(), b"for" | b"select" | b"case" | b"function" | b"[[");
                        match w.text.as_slice() {
                            b"for" | b"select" => {
                                head = Head::Name;
                                cur.cmd.data = true;
                                self.nest += 1;
                                opened.push(Opened::Loop);
                                turns = if loops == 0 { self.out.len() } else { turns };
                                loops += 1;
                                starts.resize(self.nest - nest_floor + 1, self.out.len());
                                continue;
                            }
                            b"case" => {
                                self.shared.case_in_sub |= self.subs > 0;
                                cur.cmd.data = true;
                                head = Head::Subject;
                                self.nest += 1;
                                opened.push(Opened::Case);
                                starts.resize(self.nest - nest_floor + 1, self.out.len());
                                continue;
                            }
                            b"function" => {
                                // "function name": the next word names it
                                let nw = self.read_word_if_any()?;
                                define!(nw.text);
                                self.pos = self.past_blanks(self.pos);
                                self.pos = self.empty_parens().unwrap_or(self.pos);
                                continue;
                            }
                            b"[[" => self.cond = !pattern,
                            _ => {}
                        }
                    }
                    if assigns {
                        cur.cmd.assigns.push(w);
                    } else {
                        cur.cmd.words.push(w);
                    }
                }
            }
        }
    }

    /// The patterns of a `case` clause, `a | b)` or `(a | b)`, read where one may begin: each is listed, and so is what runs in
    /// it. False, and nothing is read: the `esac` that ends the `case` stands here, or something bash refuses.
    fn patterns(&mut self) -> Result<bool, String> {
        if self.shared.broken_case {
            return Ok(false);
        }
        let (from, mark) = (self.pos, self.mark());
        if self.peek() == b'(' {
            self.step();
        }
        loop {
            self.pos = self.past_blanks(self.pos);
            let word = match self.peek() {
                b'<' | b'>' => self.second() == b'(',
                c => !self.eof() && !b";&|()\n#".contains(&c),
            };
            if !word {
                break;
            }
            let first = self.pos == from;
            let (w, _) = self.read_word(At::Argument)?;
            // behind a `(` or a `|` it is a pattern like any other
            if first && !w.quoted && w.text == b"esac" {
                self.pos = from;
                return Ok(false);
            }
            let (reads, reads_from) = self.reads.last().map_or((0, 0), |r| (r.1, r.2));
            self.out.push(Command { words: vec![w], data: true, kind: Kind::Pattern, reads, reads_from, ..Command::default() });
            self.pos = self.past_blanks(self.pos);
            match self.peek() {
                b'|' => self.step(),
                b')' => {
                    self.pos += 1;
                    return Ok(true);
                }
                _ => break,
            }
        }
        self.back(mark, from)?;
        self.pos = from;
        self.shared.broken_case = true;
        Ok(false)
    }

    /// Whether a word stands here that goes on with a compound command or ends it.
    fn closing_word(&self) -> bool {
        let rest = &self.src[self.pos..];
        CLOSING.iter().any(|w| rest.starts_with(w) && rest.get(w.len()).is_none_or(|&c| is_meta(c)))
    }

    fn comment(&mut self) {
        while !self.eof() && self.peek() != b'\n' {
            self.pos += 1;
        }
    }

    fn read_word_if_any(&mut self) -> Result<Word, String> {
        self.pos = self.past_blanks(self.pos);
        if self.eof() || b";&|()<>\n".contains(&self.peek()) {
            return Ok(Word::default());
        }
        Ok(self.read_word(At::Argument)?.0)
    }

    /// read_word reads one word starting at the current position, and says whether it has the form of an assignment where
    /// bash takes one.
    fn read_word(&mut self, at: At) -> Result<(Word, bool), String> {
        // a word inside a substitution of this one keeps its own list
        let outer = std::mem::take(&mut self.parts);
        let (from, mut b) = (self.pos, Vec::new());
        let mut w = Word::default();
        // whether all of it so far stands there as it is, where its subscript ended, and where its value starts
        let (mut plain, mut subscript, mut value) = (true, None, None);
        loop {
            let before = self.pos;
            self.pos = self.join(self.pos);
            if self.eof() {
                break;
            }
            let c = self.peek();
            if (c == b'<' || c == b'>') && self.second() == b'(' {
                let first = self.out.len();
                self.proc_sub()?;
                self.made(&mut b, Source::File(first, self.out.len()), false);
                w.proc_sub = true;
                plain = false;
                continue;
            }
            if c == b'(' && at != At::Value {
                if value == Some(b.len()) && matches!(at, At::Start | At::Declared | At::Coproc) {
                    if at == At::Coproc {
                        return Err(LIST_AFTER_COPROC.into());
                    }
                    // NAME=( ... ): what the variable holds then is not worked out
                    w.list = self.list_value()?;
                    b.push(DYN);
                    plain = false;
                    continue;
                }
                // `@(a|b)`: only `extglob` makes it a word, and without it bash stops here, but for `!(` alone
                // (`not_or_pattern`) and for `a@()`, which names a function. With it the sign may also be the one of a `$@`. In
                // a list of values it is refused: without `extglob` bash stops there and goes on with the next line.
                let glob = !matches!(at, At::Regex | At::List)
                    && (at == At::Pattern || !self.cond)
                    && b.last().is_some_and(|&last| {
                        let sign = self.src[before - 1];
                        let of_parameter = self.shared.extglob && last == DYN && self.src[..before - 1].ends_with(b"$");
                        b"?*+@!".contains(&sign) && (last == sign || of_parameter)
                    });
                let word = at == At::Pattern
                    || self.shared.extglob
                    || !(b == b"!" && matches!(at, At::Start | At::Declared)) && self.empty_parens().is_none();
                if glob && word || at == At::Regex {
                    let sign = b.len().saturating_sub(1);
                    self.pos += 1;
                    b.push(b'(');
                    self.pair(b'(', b')', Inside::Pattern, &mut b)?;
                    b.push(b')');
                    plain = false;
                    if glob && self.shared.extglob {
                        // the names it finds, of a program or a file, are known only then (`pair` keeps no variable of its inside)
                        b.truncate(sign);
                        b.push(DYN);
                    }
                    continue;
                }
            }
            if is_meta(c) && at != At::Value && !(c == b'|' && at == At::Regex) {
                break;
            }
            match c {
                b'[' if plain && (matches!(at, At::Start | At::Coproc) && is_name(&b) || at == At::List && b.is_empty()) => {
                    let from = self.pos;
                    self.pos += 1;
                    b.push(b'[');
                    self.pair(b'[', b']', Inside::Subscript, &mut b)?;
                    b.push(b']');
                    subscript = Some(b.len());
                    if at == At::List {
                        let text = unjoined(&self.src[from..self.pos]);
                        let holds = |two: &[u8]| text.windows(2).any(|w| w == two);
                        if holds(b"${") && (holds(b"<(") || holds(b">(")) {
                            return Err("a <(...) in the index of a list with a ${...}".into());
                        }
                        // bash expands this one a second time, without its quotes
                        self.as_index(&b)?;
                    }
                }
                b'=' if plain && value.is_none() && matches!(at, At::Start | At::Declared | At::Coproc) => {
                    let name = b.strip_suffix(b"+").unwrap_or(&b);
                    if is_name(name) || subscript == Some(name.len()) {
                        value = Some(b.len() + 1);
                    }
                    b.push(c);
                    self.pos += 1;
                }
                b'\\' if at == At::List && self.subs > 0 && b" \t()<>;&|'\"`\\".contains(&self.byte(self.pos + 1)) => {
                    return Err("bash loses the \\ in a list of values inside $(...)".into());
                }
                b'\\' => {
                    w.quoted = true;
                    plain = false;
                    if self.pos + 1 < self.src.len() {
                        let size = rune_len(&self.src[self.pos + 1..]);
                        b.extend_from_slice(&self.src[self.pos + 1..self.pos + 1 + size]);
                        self.pos += 1 + size;
                    } else {
                        b.push(c);
                        self.pos += 1;
                    }
                }
                b'\'' => {
                    w.quoted = true;
                    plain = false;
                    let Some(end) = self.src[self.pos + 1..].iter().position(|&x| x == b'\'') else {
                        return Err("unterminated single quote".into());
                    };
                    b.extend_from_slice(&self.src[self.pos + 1..self.pos + 1 + end]);
                    self.pos += end + 2;
                }
                b'"' => {
                    w.quoted = true;
                    plain = false;
                    self.pos += 1;
                    self.read_double(&mut b, true)?;
                }
                b'`' => {
                    plain = false;
                    let first = self.out.len();
                    self.backtick(false)?;
                    self.made(&mut b, Source::Output(first, self.out.len()), true);
                }
                b'$' => {
                    plain = false;
                    self.read_dollar(&mut b, &mut w, false)?;
                }
                // glob characters stay visible; callers decide
                _ => {
                    w.brace |= c == b'{';
                    b.push(c);
                    self.pos += 1;
                }
            }
        }
        let equals = |w: &[u8]| w.starts_with(b"]=") || w == b"]+=";
        if at == At::Start && subscript.is_some() && value.is_none() && self.src[from..self.pos].windows(3).any(equals) {
            return Err("a word with an index that bash may take for an assignment".into());
        }
        w.text = b;
        w.parts = std::mem::replace(&mut self.parts, outer);
        Ok((w, value.is_some()))
    }

    /// The inside of `NAME=( ... )`: words, with comments and line ends between them. Its elements are values, no
    /// commands; what they substitute is listed.
    fn list_value(&mut self) -> Result<Vec<Word>, String> {
        self.pos += 1;
        let mut list = Vec::new();
        loop {
            self.pos = self.past_blanks(self.pos);
            match self.peek() {
                _ if self.eof() => return Err(UNTERMINATED.into()),
                b')' => {
                    self.pos += 1;
                    return Ok(list);
                }
                b'#' => self.comment(),
                b'\n' if self.here.is_empty() && self.left_open.is_empty() => self.pos += 1,
                b'\n' => return Err(ODD_HEREDOC.into()),
                // bash stops here too, but goes on with the next line
                c if is_meta(c) && !(matches!(c, b'<' | b'>') && self.second() == b'(') => {
                    return Err(format!("a list of values holds a {}", c as char));
                }
                _ => list.push(self.read_word(At::List)?.0),
            }
        }
    }

    /// Reads up to the `close` that ends an `open` already taken, as bash reads arithmetic, subscripts and patterns:
    /// quotes hide both, the expansions of `inside` are read as a whole, and nothing else counts, no comment, no
    /// here-document, no separator. What runs in there is listed; `text` gets the rest.
    fn pair(&mut self, open: u8, close: u8, inside: Inside, text: &mut Vec<u8>) -> Result<(), String> {
        if self.braces >= MAX_DEPTH {
            return Err("command nesting is too deep".into());
        }
        self.braces += 1;
        let outer = std::mem::take(&mut self.misleads);
        let r = self.pair_inner(open, close, inside, text);
        self.misleads |= outer;
        self.braces -= 1;
        r
    }

    fn pair_inner(&mut self, open: u8, close: u8, inside: Inside, text: &mut Vec<u8>) -> Result<(), String> {
        let (from, parts, start, left_open) = (self.pos, self.parts.len(), text.len(), self.left_open.len());
        let mut depth = 1;
        // whether a quote stands in it: bash finds its end with the quotes, and expands it as if they were text
        let mut whole = false;
        let mut brace = false;
        loop {
            self.pos = self.join(self.pos);
            if self.eof() {
                return Err(format!("unterminated '{}' in command", open as char));
            }
            let c = self.peek();
            let next = self.second();
            let unit = c == b'$'
                && match inside {
                    Inside::Pattern => false,
                    Inside::Arithmetic => next == b'(',
                    Inside::Subscript => b"({[".contains(&next),
                };
            match c {
                _ if c == close => {
                    depth -= 1;
                    self.pos += 1;
                    if depth == 0 {
                        break;
                    }
                    text.push(c);
                }
                _ if c == open => {
                    depth += 1;
                    self.pos += 1;
                    text.push(c);
                }
                b'$' if unit || next.is_ascii_alphanumeric() || b"_@*#?-$!".contains(&next) => {
                    self.read_dollar(text, &mut Word::default(), true)?;
                }
                b'<' | b'>' if inside == Inside::Subscript => {
                    if self.opens_process(text)? {
                        let from = self.pos;
                        self.proc_sub()?;
                        self.taken_for_text(from)?;
                        text.push(DYN);
                    }
                }
                b'\\' => {
                    text.push(self.byte(self.pos + 1));
                    self.pos += 2;
                }
                b'\'' => {
                    let Some(len) = self.src[self.pos + 1..].iter().position(|&x| x == b'\'') else {
                        return Err("unterminated single quote".into());
                    };
                    whole = true;
                    text.extend_from_slice(&self.src[self.pos + 1..self.pos + 1 + len]);
                    self.pos += len + 2;
                }
                b'"' => {
                    self.pos += 1;
                    self.read_double(text, false)?;
                }
                b'`' => {
                    self.backtick(false)?;
                    text.push(DYN);
                }
                b'$' if next == b'\'' => {
                    self.step();
                    text.extend(self.ansi_inside(inside != Inside::Pattern)?);
                }
                // in an index bash runs the `<(...)` of an unquoted `${x-<(a)}`
                // and that of an extended pattern
                b'<' | b'>' if (brace || inside == Inside::Pattern) && next == b'(' => {
                    self.also_process()?;
                    self.pos += 1;
                    text.push(c);
                }
                // `${` and `$[` are read on inside, one character after the other
                b'$' => {
                    self.step();
                    if next == b'{' {
                        self.brace_command(self.pos + 1);
                        brace |= inside == Inside::Arithmetic;
                    }
                    text.push(if next == b'{' || next == b'[' { DYN } else { c });
                }
                _ => {
                    self.pos += 1;
                    text.push(c);
                }
            }
        }
        self.parts.truncate(parts);
        if self.left_open.len() > left_open {
            // bash puts the lines from below in here before it reads this text again
            return Err(ODD_HEREDOC.into());
        }
        if whole || inside == Inside::Pattern {
            self.as_text(from)?;
        }
        if inside != Inside::Pattern {
            self.escapes_hold(from)?;
        }
        if inside == Inside::Arithmetic && self.src[from..self.pos].iter().any(|c| b"'\"".contains(c)) {
            // between brackets bash runs the `<(...)` of a `${x-<(a)}` though it stands in quotes
            let text = unjoined(&self.src[from..self.pos]);
            let holds = |two: &[u8]| text.windows(2).any(|w| w == two);
            if holds(b"${") && (holds(b"<(") || holds(b">(")) {
                return Err("a <(...) in arithmetic with quotes and a ${...}".into());
            }
        }
        if inside == Inside::Pattern && text[start..].contains(&DYN) {
            text.truncate(start);
            text.push(DYN);
        }
        Ok(())
    }

    /// `$'...'` inside arithmetic, a subscript, a pattern or `${...}`, read from its quote. Where double quotes are around it
    /// all (`"$(a ${x:-$'...'})"`), bash 5.3 puts the decoded text there without quotes and reads it again, so it is
    /// refused there.
    ///
    /// `number`: bash expands the decoded text, so one with a character that means something then is refused too.
    fn ansi_inside(&mut self, number: bool) -> Result<Vec<u8>, String> {
        if self.quoted {
            return Err("bash takes the quotes off a $'...' in this place inside double quotes".into());
        }
        let Some((text, len)) = ansi_quoted(&self.src[self.pos + 1..]) else {
            return Err("unterminated $'...' quote".into());
        };
        if number && text.iter().any(|c| b"$`()'\"\\".contains(c)) {
            return Err("a $'...' in arithmetic or an index stands for a quote, a $ or a parenthesis".into());
        }
        self.pos += 1 + len;
        Ok(text)
    }

    /// Adds a run-time part to the text being read.
    fn made(&mut self, text: &mut Vec<u8>, from: Source, splits: bool) {
        self.parts.push(Part { at: text.len(), from, splits });
        text.push(DYN);
    }

    /// read_dollar handles $ outside of single quotes. `in_double`: inside double quotes, arithmetic or a here-document's
    /// body, where a `${...}` reads quotes its own way.
    fn read_dollar(&mut self, b: &mut Vec<u8>, w: &mut Word, in_double: bool) -> Result<(), String> {
        let at = self.join(self.pos + 1);
        match self.byte(at) {
            b'\'' if !in_double => {
                // $'...' ANSI-C quoting
                w.quoted = true;
                let Some((text, len)) = ansi_quoted(&self.src[at + 1..]) else {
                    return Err("unterminated $'...' quote".into());
                };
                b.extend(text);
                self.pos = at + 1 + len;
                return Ok(());
            }
            b'"' if !in_double => {
                w.quoted = true;
                self.pos = at + 1;
                return self.read_double(b, true);
            }
            b'(' => {
                self.pos = at + 1;
                let first = self.out.len();
                if self.substitution(true)? {
                    self.made(b, Source::Output(first, self.out.len()), !in_double);
                } else {
                    b.push(DYN);
                }
                return Ok(());
            }
            b'[' => {
                self.pos = at + 1;
                self.pair(b'[', b']', Inside::Arithmetic, &mut Vec::new())?;
                b.push(DYN);
                return Ok(());
            }
            b'{' => {
                self.pos = at + 1;
                self.brace_command(self.pos);
                let start = self.pos;
                self.skip_brace_param(in_double)?;
                self.made(b, Source::Parameter(self.src[start..self.pos - 1].to_vec()), !in_double);
                return Ok(());
            }
            c if c == b'_' || c.is_ascii_alphabetic() => {
                self.pos = at;
                let mut name = Vec::new();
                while self.peek() == b'_' || self.peek().is_ascii_alphanumeric() {
                    name.push(self.peek());
                    self.step();
                }
                self.made(b, Source::Parameter(name), !in_double);
                return Ok(());
            }
            c if c.is_ascii_digit() || b"@*#?-$!".contains(&c) => {
                self.pos = at + 1;
                self.made(b, Source::Parameter(vec![c]), !in_double);
                return Ok(());
            }
            _ => {}
        }
        b.push(b'$');
        self.pos += 1;
        Ok(())
    }

    /// read_double reads the inside of "..." (the opening quote is consumed) and consumes the closing quote. `own`: the
    /// string is a word's, not one inside a `${...}` or arithmetic (`backtick`).
    fn read_double(&mut self, b: &mut Vec<u8>, own: bool) -> Result<(), String> {
        let outer = std::mem::replace(&mut self.quoted, true);
        let r = self.read_double_inner(b, own);
        self.quoted = outer;
        r
    }

    fn read_double_inner(&mut self, b: &mut Vec<u8>, own: bool) -> Result<(), String> {
        loop {
            self.pos = self.join(self.pos);
            if self.eof() {
                return Err("unterminated double quote".into());
            }
            let c = self.peek();
            match c {
                b'"' => {
                    self.pos += 1;
                    return Ok(());
                }
                b'\\' => {
                    let n = self.byte(self.pos + 1);
                    if b"$`\"\\".contains(&n) {
                        b.push(n);
                        self.pos += 2;
                    } else {
                        b.push(b'\\');
                        self.pos += 1;
                    }
                }
                b'`' => {
                    let first = self.out.len();
                    self.backtick(own)?;
                    self.made(b, Source::Output(first, self.out.len()), false);
                }
                b'$' if self.second() == b'$' => {
                    self.process_id()?;
                    b.push(DYN);
                }
                b'$' => self.read_dollar(b, &mut Word::default(), true)?,
                _ => {
                    b.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    /// Reads a `$$` in double quotes or in a `${...}`. Bash looks for the end of those as if its second `$` could start a
    /// `$(...)` or a `${...}`, and expands them as if it could not.
    fn process_id(&mut self) -> Result<(), String> {
        self.step();
        self.pos += 1;
        match self.byte(self.join(self.pos)) {
            b'(' | b'{' => Err("bash finds two ends for a text that holds $$( or $${".into()),
            _ => Ok(()),
        }
    }

    /// skip_brace_param skips ${...}, still parsing substitutions inside it. A `}` inside quotes does not end it, and only
    /// a nested `${` opens another level (a bare `{` is text), as bash reads it: ending early or late would hide the
    /// commands that follow in a word, or read a word as commands.
    ///
    /// Outside double quotes, `'...'` and `$'...'` are skipped as text and `"..."` is read as a double-quoted string. Inside
    /// double quotes (`in_double`; a here-document's body counts) bash and a POSIX shell disagree about a single quote:
    /// bash lets it protect a `}`, sh takes it as a character. Both give the same reading only when the text up to the
    /// next single quote holds nothing that either would act on, so anything else is refused rather than guessed at.
    fn skip_brace_param(&mut self, in_double: bool) -> Result<(), String> {
        // A quoted string inside it can hold another expansion, and that one a quoted string. Counted apart from
        // `depth`, which Go's parser counts and the fixtures pin.
        if self.braces >= MAX_DEPTH {
            return Err("command nesting is too deep".into());
        }
        self.braces += 1;
        let known = self.parts.len();
        let outer = std::mem::take(&mut self.misleads);
        let r = self.skip_brace_param_inner(in_double);
        self.misleads |= outer;
        // what a quoted string inside it holds is no part of the word
        self.parts.truncate(known);
        self.braces -= 1;
        r
    }

    /// brace_command notes a `${ command; }` or `${| command; }`, which bash 5.3 runs in the shell itself: after
    /// `${`, a blank, a newline or a `|` starts a command list, not a parameter name. Its end is a `}` where a
    /// command may start, which this skipping reader does not find, so [`parse`] refuses the line. `at`: behind the `{`.
    fn brace_command(&mut self, at: usize) {
        if matches!(self.byte(self.join(at)), b' ' | b'\t' | b'\n' | b'|') {
            self.shared.brace_command = true;
        }
    }

    fn skip_brace_param_inner(&mut self, in_double: bool) -> Result<(), String> {
        // `number`: in an index or a slice, or what follows one; `whole`: a quote stands there (see `pair_inner`)
        let (from, mut number, mut whole) = (self.pos, false, false);
        // where the text of each `${` that is open starts, and how many `[` of its parameter's index are open
        let mut levels = vec![(from, 0)];
        let mut runs = self.body || !has_another_value(&self.src[from..]);
        let mut sink = Vec::new();
        while !self.eof() {
            let c = self.peek();
            let next = self.second();
            match c {
                b'\\' => {
                    self.pos += 2;
                    continue;
                }
                b'$' if next == b'(' || next == b'[' => {
                    let at = self.pos;
                    self.read_dollar(&mut sink, &mut Word::default(), true)?;
                    let text = &self.src[at..self.pos];
                    let opened = text.windows(2).filter(|w| w == b"${").count();
                    if next == b'[' && text.iter().filter(|&&c| c == b'}').count() > opened {
                        return Err("a } inside $[...] ends the ${...} around it for bash".into());
                    }
                    continue;
                }
                b'$' if next == b'{' => {
                    self.step();
                    self.pos += 1;
                    levels.push((self.pos, 0));
                    self.brace_command(self.pos);
                    runs |= !has_another_value(&self.src[self.pos.min(self.src.len())..]);
                    continue;
                }
                b'$' if next == b'\'' && !in_double => {
                    self.step();
                    self.ansi_inside(number)?;
                    continue;
                }
                b'$' if next == b'$' => {
                    self.process_id()?;
                    continue;
                }
                b'`' => {
                    self.backtick(false)?;
                    continue;
                }
                b'<' | b'>' => {
                    if !self.opens_process(&mut sink)? {
                        continue;
                    }
                    // Bash runs a process substitution in the word of an unquoted expansion. In a quoted one it only
                    // takes it as a whole, for text, and runs what stands in that, but for some operators.
                    let (from, mark) = (self.pos, self.mark());
                    self.proc_sub()?;
                    if in_double || number {
                        self.taken_for_text(from)?;
                    }
                    if in_double {
                        if runs {
                            self.reread(self.pos - from)?;
                        } else {
                            self.back(mark, from)?;
                        }
                        let src = self.src;
                        refusal(self.expanded(&src[from..self.pos], false))?;
                    }
                    continue;
                }
                b'"' => {
                    self.pos += 1;
                    self.read_double(&mut sink, false)?;
                    sink.clear();
                    continue;
                }
                b'\'' => {
                    let Some(len) = self.src[self.pos + 1..].iter().position(|&x| x == b'\'') else {
                        return Err("unterminated single quote in ${...}".into());
                    };
                    let src = self.src;
                    let inside = &src[self.pos + 1..self.pos + 1 + len];
                    if in_double && inside.iter().any(|x| b"{}$`\"\\".contains(x)) {
                        return Err("a single quote inside a double-quoted ${...} is read differently by bash and sh".into());
                    }
                    if number {
                        // both by itself and with what is around it: bash finds the end of that in more than one way
                        whole = true;
                        refusal(self.expanded(inside, false))?;
                    }
                    self.pos += len + 2;
                    continue;
                }
                b'}' => {
                    if levels.pop().is_some_and(|(_, index)| index > 0) {
                        return Err("bash finds two ends for a ${...} with a } in its index".into());
                    }
                    if levels.is_empty() {
                        self.pos += 1;
                        if whole {
                            self.as_text(from)?;
                        }
                        if number {
                            self.escapes_hold(from)?;
                        }
                        return Ok(());
                    }
                }
                b'(' | b')' => self.misleads = true,
                b'[' => {
                    number = true;
                    if let Some((start, index)) = levels.last_mut() {
                        *index += usize::from(*index > 0 || before_index(&self.src[*start..self.pos]));
                    }
                }
                b']' => {
                    if let Some((_, index)) = levels.last_mut() {
                        *index = index.saturating_sub(1);
                    }
                }
                b':' if !b"-=?+".contains(&next) => number = true,
                _ => {}
            }
            self.pos += 1;
        }
        Err("unterminated ${...}".into())
    }

    /// backtick parses `...` (the opening backtick is at pos). `quoted`: right inside a word's double quotes, where bash
    /// takes the backslash off a `\"` too. In quotes inside a `${...}` it does so in some places and not in others, and
    /// both readings are listed.
    fn backtick(&mut self, quoted: bool) -> Result<(), String> {
        let from = self.pos;
        self.backtick_text(quoted)?;
        if !quoted && self.quoted && self.src[from..self.pos].windows(2).any(|w| w == b"\\\"") {
            self.reread(self.pos - from)?;
            self.pos = from;
            self.backtick_text(true)?;
        }
        Ok(())
    }

    fn backtick_text(&mut self, quoted: bool) -> Result<(), String> {
        self.pos += 1;
        let mut inner = Vec::new();
        loop {
            if self.eof() {
                return Err("unterminated backtick substitution".into());
            }
            let c = self.peek();
            if c == b'\\' && self.pos + 1 < self.src.len() {
                let n = self.src[self.pos + 1];
                if n == b'`' || n == b'\\' || n == b'$' || quoted && n == b'"' {
                    inner.push(n);
                    self.pos += 2;
                    continue;
                }
                // bash joins the lines before it reads the text, between single quotes too
                if n == b'\n' {
                    self.pos += 2;
                    continue;
                }
            }
            if c == b'`' {
                self.pos += 1;
                break;
            }
            inner.push(c);
            self.pos += 1;
        }
        self.sub(&inner, false)
    }

    /// A parser for a text of its own, whose commands join this one's list.
    fn inner<'b>(&'b mut self, text: &'b [u8], nest: usize) -> Parser<'b, 'b> {
        Parser {
            depth: self.depth,
            braces: self.braces,
            subs: self.subs,
            nest,
            reads: self.reads.last().copied().into_iter().collect(),
            ..Parser::new(text, &mut *self.out, &mut *self.shared)
        }
    }

    /// sub parses text as its own script, adding its commands to the output.
    fn sub(&mut self, text: &[u8], quoted: bool) -> Result<(), String> {
        if self.depth >= MAX_DEPTH {
            return Err("command nesting is too deep".into());
        }
        // Go's sub-parser collects into its own list and appends it only on success; an error discards the whole parse, so
        // appending as it goes is the same
        let start = self.out.len();
        let mut p = self.inner(text, self.nest + 1);
        p.quoted = quoted;
        let r = p.parse_seq(0);
        self.mark_subshell(start);
        r
    }

    /// Refuses a `\$` or a "\`" in a text read from `from`, where bash expects a number, when a here-document stands in it
    /// or a `${...}` with a parenthesis (`${x:-(}`): bash looks for the end of a `$(...)` there by its parentheses and
    /// quotes, all of them, and expands what follows a wrong end twice.
    fn escapes_hold(&self, from: usize) -> Result<(), String> {
        let mut pairs = self.src[from..self.pos].windows(2);
        if self.misleads && pairs.any(|w| w == b"\\$" || w == b"\\`") {
            return Err("a \\$ in an index or arithmetic with a here-document or a parenthesis in a ${...}".into());
        }
        Ok(())
    }

    /// Reads the `<` and `>` that stand here, inside `${...}` or a subscript, and says whether the last one opens a
    /// process substitution (it is left to `proc_sub` then). Bash takes them two at a time there: the `(` of `<<(` is
    /// text while it looks for the end. When it expands that text it may run it all the same, so it is listed too.
    fn opens_process(&mut self, text: &mut Vec<u8>) -> Result<bool, String> {
        let mut odd = true;
        while matches!(self.second(), b'<' | b'>') {
            text.push(self.peek());
            self.step();
            odd = !odd;
        }
        if odd && self.second() == b'(' {
            return Ok(true);
        }
        if self.second() == b'(' {
            self.also_process()?;
        }
        text.push(self.peek());
        self.pos += 1;
        Ok(false)
    }

    /// Lists what the `<(...)` that stands here runs, and stays where it is: its text is read again as something else.
    fn also_process(&mut self) -> Result<(), String> {
        let (at, here, left_open) = (self.pos, self.here.len(), self.left_open.len());
        refusal(self.proc_sub())?;
        self.reread(self.pos.max(at) - at)?;
        self.pos = at;
        self.here.truncate(here);
        self.left_open.truncate(left_open);
        Ok(())
    }

    /// Checks a `<(...)` that was read from `from` where bash takes it for text and expands that: in an index or a slice,
    /// and in a `${...}` in double quotes. It writes the text down before, with quotes of its own, and a here-document's
    /// lines in it.
    fn taken_for_text(&self, from: usize) -> Result<(), String> {
        let text = &self.src[from..self.pos];
        if text.iter().any(|c| b"'\"\\".contains(c)) || text.windows(2).any(|w| w == b"<<") {
            return Err("quotes or a here-document in a <(...) that bash takes for text".into());
        }
        Ok(())
    }

    /// proc_sub parses <(...) or >(...).
    fn proc_sub(&mut self) -> Result<(), String> {
        self.step();
        self.pos += 1;
        self.substitution(false).map(drop)
    }

    /// read_redirect reads a redirection operator and its target. prefix "&" means the leading '&' of &> or &>> was already
    /// consumed.
    fn read_redirect(&mut self, cur: &mut Current, prefix: &str, fd: Vec<u8>) -> Result<(), String> {
        let mut op = prefix.to_owned();
        let c = self.peek();
        self.step();
        op.push(c as char);
        let n = self.peek();
        if c == b'>' && (n == b'>' || n == b'|') {
            op.push(n as char);
            self.step();
        } else if n == b'&' && (c == b'>' && prefix.is_empty() || c == b'<') {
            op.push('&');
            self.step();
        } else if c == b'<' && n == b'>' {
            op.push('>');
            self.step();
        } else if c == b'<' && n == b'<' {
            op.push('<');
            self.step();
            if self.peek() == b'<' {
                op.push('<');
                self.step();
            } else if self.peek() == b'-' {
                op.push('-');
                self.step();
            }
        }
        self.pos = self.past_blanks(self.pos);
        if self.eof() || b";&|()\n".contains(&self.peek()) && self.peek() != b'&' {
            return Err(format!("redirection {op} has no target"));
        }
        if matches!(op.as_str(), ">&" | "<&") && self.peek() == b'-' {
            // it closes the descriptor, and what follows is a word of its own: `>&-ls`
            self.pos += 1;
            cur.cmd.redirects.push(Redirect { op, target: Word { text: b"-".to_vec(), ..Word::default() }, fd });
            return Ok(());
        }
        let from = self.pos;
        let (target, _) = self.read_word(At::Argument)?;
        if op == "<<" || op == "<<-" {
            let Some(end) = end_word(&self.src[from..self.pos]) else {
                return Err("a here-document's end word holds a substitution".into());
            };
            self.misleads = true;
            self.here.push(Pending { cmd: Target::Current(cur.serial), end, strip: op == "<<-", raw: target.quoted, left_at: 0 });
            if self.closes && self.printed == Printed::No {
                self.printed = Printed::Heredoc;
            }
        }
        cur.cmd.redirects.push(Redirect { op, target, fd });
        Ok(())
    }

    /// read_heredocs consumes the bodies of pending here-documents, which start on the line after the operator. For an
    /// unquoted delimiter the shell expands substitutions in the body, so those are parsed as commands too.
    fn read_heredocs(&mut self) -> Result<(), String> {
        let left_open = std::mem::take(&mut self.left_open);
        let late = left_open.len();
        let waiting: Vec<Pending> = left_open.into_iter().chain(std::mem::take(&mut self.here)).collect();
        let Some(first) = waiting.first() else { return Ok(()) };
        // Bash takes the lines after the one it is on: from another place than here when it reads the text a second time,
        // or when a substitution ended without its here-document and a quoted line break followed.
        if self.pos <= self.again || late > 0 && self.src.get(first.left_at..self.pos - 1).is_none_or(|t| t.contains(&b'\n')) {
            return Err(ODD_HEREDOC.into());
        }
        let last = waiting.len();
        for (i, h) in waiting.into_iter().enumerate() {
            let mut body = Vec::new();
            while !self.eof() {
                let from = self.pos;
                let line = self.body_line(h.raw);
                let tabs = if h.strip { line.iter().take_while(|&&c| c == b'\t').count() } else { 0 };
                let bare = &line[tabs..];
                if bare == h.end || line == h.end {
                    break;
                }
                if (self.closes || i < late) && bare.starts_with(&h.end) && bare[h.end.len()..].contains(&b')') {
                    // `E)`: the rest of the line is read on
                    if i < late || i + 1 < last {
                        return Err(ODD_HEREDOC.into());
                    }
                    self.pos = from;
                    for _ in 0..tabs + h.end.len() {
                        self.pos = if h.raw { self.pos } else { self.join(self.pos) } + 1;
                    }
                    break;
                }
                body.extend_from_slice(bare);
                body.push(b'\n');
            }
            let body = if h.raw { Word { text: body, ..Word::default() } } else { self.expanded(&body, true)? };
            match h.cmd {
                Target::Out(i) => self.out[i].heredocs.push(body),
                // a command of an outer frame, still being read: its bodies join it when it is finished
                Target::Current(s) => self.stash.push((s, body)),
                Target::Gone => {}
            }
        }
        Ok(())
    }

    /// The next line of a here-document, without its line break. Where the end word is not quoted (`raw` is not set) a
    /// `\` at its end joins the next one to it, before bash looks for the end word.
    fn body_line(&mut self, raw: bool) -> Vec<u8> {
        let mut line = Vec::new();
        while !self.eof() {
            let c = self.peek();
            self.pos += 1;
            if c == b'\n' {
                break;
            }
            if c == b'\\' && !raw && !self.eof() {
                let n = self.peek();
                self.pos += 1;
                if n != b'\n' {
                    line.extend([c, n]);
                }
                continue;
            }
            line.push(c);
        }
        line
    }

    /// A text the shell expands as it expands a here-document, with [`DYN`] for what it puts in. The commands it runs for
    /// that join the list. `body`: of a here-document.
    fn expanded(&mut self, text: &[u8], body: bool) -> Result<Word, String> {
        let nest = self.nest;
        let mut q = self.inner(text, nest);
        q.body = body;
        let (mut out, mut w) = (Vec::with_capacity(text.len()), Word::default());
        while !q.eof() {
            match q.peek() {
                b'\\' if b"$`\\".contains(&q.byte(q.pos + 1)) => {
                    out.push(q.byte(q.pos + 1));
                    q.pos += 2;
                }
                b'`' => {
                    let first = q.out.len();
                    q.backtick(false)?;
                    q.made(&mut out, Source::Output(first, q.out.len()), false);
                }
                b'$' => q.read_dollar(&mut out, &mut w, true)?,
                c => {
                    out.push(c);
                    q.pos += 1;
                }
            }
        }
        w.text = out;
        w.parts = std::mem::take(&mut q.parts);
        Ok(w)
    }

    /// Reads what stands between `from` and the sign just read once more, with its single quotes as characters: bash expands
    /// it after it has found its end.
    fn as_text(&mut self, from: usize) -> Result<(), String> {
        let src = self.src;
        let text = &src[from..self.pos - 1];
        // Bash has joined the lines by then, in a comment too (`+($(a # \` hides the next line), but for those that stood
        // between the quotes as it read them first.
        if text.windows(2).any(|w| w == b"\\\n") && runs(&unjoined(text)) {
            return Err(JOINED_TWICE.into());
        }
        self.reread(text.len() + 1)?;
        self.as_index(text)
    }

    /// [`Self::expanded`] for a text that bash takes for an index or a number: one that does not end is refused, since bash
    /// runs what stands before the place where it cannot go on.
    fn as_index(&mut self, text: &[u8]) -> Result<(), String> {
        match self.expanded(text, false) {
            Err(e) if e.starts_with("unterminated") => Err("a quote in an index or arithmetic hides the end of a substitution".into()),
            r => r.map(drop),
        }
    }
}

/// The length of the character at the start of `b` as Go's `utf8.DecodeRuneInString` reads it: a byte that does not start
/// a valid sequence counts as one.
fn rune_len(b: &[u8]) -> usize {
    let n = match b[0] {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return 1,
    };
    if b.len() >= n && std::str::from_utf8(&b[..n]).is_ok() {
        n
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    /// The words of each command, joined, as a caller sees them (run-time parts as `?`).
    fn words(src: &str) -> Vec<String> {
        let show = |w: &super::Word| String::from_utf8_lossy(&w.text).replace('\0', "?");
        parse(src.as_bytes()).unwrap().iter().map(|c| c.words.iter().map(show).collect::<Vec<_>>().join(" ")).collect()
    }

    /// `time [-p] [--]` is bash's reserved word and leaves the command; any other option makes it the time program.
    #[test]
    fn time_and_its_options() {
        assert_eq!(words("time -p sudo x"), ["sudo x"]);
        assert_eq!(words("time -- sudo x"), ["sudo x"]);
        assert_eq!(words("time -p -- sudo x"), ["sudo x"]);
        assert_eq!(words("time time -p ls"), ["ls"]);
        assert_eq!(words("time -p { a; }; b"), ["a", "b"]);
        assert_eq!(words("time -p if a; then b; fi"), ["a", "b"]);
        assert_eq!(words("time -f %e sudo x"), ["time -f %e sudo x"]);
        // bash defines a function `-f` here, and a shell without that word stops
        assert_eq!(words("time -f() ((1 <<x))\nsudo x"), ["", "sudo x"]);
        assert_eq!(words("time -p -f () { a; }; b"), ["", "a", "b"]);
        assert_eq!(words("time -p -p sudo x"), ["time -p sudo x"]);
        assert_eq!(words("time '-p' sudo x"), ["time -p sudo x"]);
        assert_eq!(words("time; -p x"), ["-p x"]);
        assert_eq!(words("ls time -p"), ["ls time -p"]);
        assert_eq!(words("X=1 time -p ls"), ["time -p ls"]);
        // an option only known at run time is not read as the time program's: it stays the first word
        assert_eq!(words("time -$o out sudo x"), ["-? out sudo x"]);
        assert_eq!(words("time -${o}p sudo x"), ["-?p sudo x"]);
        assert_eq!(words("time -[fo] out sudo x"), ["-[fo] out sudo x"]);
    }

    /// `coproc NAME` before a compound command names the coprocess; before anything else the word is the program.
    #[test]
    fn coproc_and_its_name() {
        assert_eq!(words("coproc N { a; }"), ["a"]);
        assert_eq!(words("coproc N if a; then b; fi"), ["a", "b"]);
        assert_eq!(words("coproc N for i in 1 2; do a; done"), ["1 2", "a"]);
        assert_eq!(words("coproc N (a; b)"), ["a", "b"]);
        assert_eq!(words("coproc N [[ -n $(a) ]]"), ["a", "[[ -n ? ]]"]);
        assert_eq!(words("coproc a b"), ["a b"]);
        assert_eq!(words("coproc { a if; }"), ["a if"]);
        assert_eq!(words("coproc a 'if' b"), ["a if b"]);
        // a word that ends a list ends the coprocess after its first word too
        assert_eq!(words("while a; coproc b do c; done"), ["a", "b", "c"]);
        assert_eq!(words("if a; then coproc b else c; fi; d"), ["a", "b", "c", "d"]);
        assert_eq!(words("{ coproc a }; b"), ["a", "b"]);
        assert_eq!(words("coproc a b do c"), ["a b do c"]);
        assert_eq!(words("coproc a 'do' c"), ["a do c"]);
        assert_eq!(words("coproc a time c"), ["a time c"]);
        // after a redirection the first word is the program again
        assert_eq!(words("coproc a >f { b"), ["a { b"]);
        assert_eq!(words("coproc a 2>&1 } b"), ["a } b"]);
        assert_eq!(words("coproc a &>f do b"), ["a do b"]);
        // bash takes no `{` in this list, and goes on with the next line
        assert!(parse(b"coproc a x=({)\nb").is_err());
        assert!(parse(b"coproc a b[1]=2 x=() c").is_err());
        for line in [
            "coproc if x=(!)\nb; then c; fi",
            "coproc while x=(in) b; do c; done",
            "coproc { x=(if)\nb; }",
            "coproc (x=(!)\nb)",
            "coproc ! x=(!)\nb",
        ] {
            assert!(parse(line.as_bytes()).is_err(), "{line}");
        }
        assert_eq!(words("coproc if a; then x=(!) b; fi"), ["a", "b"]);
        assert_eq!(words("coproc { a; x=(!) b; }"), ["a", "b"]);
        assert_eq!(words("coproc N if x=(!) a; then x=(if) b; fi; (x=(!) c)"), ["a", "b", "c"]);
        assert_eq!(words("coproc a b=1 { c"), ["a b=1 { c"]);
        assert_eq!(words("coproc a b=1 declare c=(e) d"), ["a b=1 declare c=? d"]);
        assert_eq!(words("coproc a b=1 c=2 declare d e=(f)"), ["a b=1 c=2 declare d e=?"]);
        assert_eq!(words("coproc a declare c=(e) d"), ["a declare c=? d"]);
        // bash takes neither of these two
        assert!(parse(b"coproc a b=1 >f declare c=(e) d").is_err());
        assert!(parse(b"coproc a b=1 declare; c d e=(f)").is_err());
    }

    /// Inside `${...}` a quoted `}` and a bare `{` are text; where bash and sh would read on differently it is an error.
    #[test]
    fn quotes_inside_a_parameter_expansion() {
        assert_eq!(words("echo ${x:-\"}\"}\nb"), ["echo ?", "b"]);
        assert_eq!(words("echo ${x:-'$('}; b; echo ')'}"), ["echo ?", "b", "echo )}"]);
        assert_eq!(words("echo ${x:-{}; b; echo }"), ["echo ?", "b", "echo }"]);
        assert_eq!(words("echo ${x:-{a}}"), ["echo ?}"]);
        assert_eq!(words("echo ${x:-${y:-'}'}} b"), ["echo ? b"]);
        assert_eq!(words("echo ${x:-$'\\'}'} b"), ["echo ? b"]);
        assert_eq!(words("echo ${x:-\"$(a)\"} b"), ["a", "echo ? b"]);
        assert_eq!(words("echo \"${x:-\"}\"}\" b"), ["echo ? b"]);
        assert_eq!(words("echo \"${x:-'a b'}\" c"), ["echo ? c"]);
        // a process substitution runs inside an unquoted expansion; inside a quoted one it does after some operators
        assert_eq!(words("echo ${x:-<(a)} ${x:->(b; c)} d"), ["a", "b", "c", "echo ? ? d"]);
        for of in [
            "x:?<(a)",
            "x?<(a)",
            "x#<(a)",
            "x##<(a)",
            "x%<(a)",
            "x/<(a)/b",
            "x/b/<(a)",
            "x^<(a)",
            "x,,<(a)",
            "?#<(a)",
            "x:-${x#<(a)}",
            "x#${x-<(a)}",
        ] {
            assert_eq!(words(&format!("echo \"${{{of}}}\" b")), ["a", "echo ? b"], "{of}");
            assert_eq!(words(&format!("cat <<E\n${{{of}}}\nE")), ["cat", "a"], "{of}");
        }
        for of in ["x:-<(a)", "x-<(a)", "x:=<(a)", "x=<(a)", "x:+<(a)", "1+<(a)", "?-<(a)"] {
            assert_eq!(words(&format!("echo \"${{{of}}}\" b")), ["echo ? b"], "{of}");
        }
        assert!(parse(b"echo \"${x:-'}\"; b; echo \"'}\"").is_err());
        assert!(parse(b"echo \"${x:-it's}\"").is_err());
        assert!(parse(b"echo ${x:-'}").is_err());
        // quoted strings and expansions inside one another without end: an error, not a crash
        let deep = ["\"${x:-".repeat(100_000), "ls".into(), "}\"".repeat(100_000)].concat();
        assert_eq!(parse(deep.as_bytes()), Err("command nesting is too deep".into()));
        assert_eq!(parse("\"${x:-".repeat(100_000).as_bytes()), Err("command nesting is too deep".into()));
        assert_eq!(words(&["\"${x:-".repeat(15), "ls".into(), "}\"".repeat(15)].concat()), ["?"]);
    }

    /// `${ command; }` and `${| command; }` run the command: such a line is an error, a plain expansion is not.
    #[test]
    fn a_command_in_braces_is_not_an_expansion() {
        let why = Err("${ command; } runs a command where a parameter is expected".to_string());
        for src in [
            "echo ${ a; }",
            "echo ${\ta; }",
            "echo ${\na\n}",
            "echo ${| a; }",
            "echo ${|a; }",
            "echo \"${ a; }\"",
            "echo ${x:-${ a; }}",
            "echo \"${x:-${| a; }}\"",
            "echo ${\\\n a; }",
            "cat <<E\n${ a; }\nE",
            // and in arithmetic, which is read one character after the other
            "(( ${ a; } ))",
            "((${ a; }))",
            "(( ${| a; } ))",
            "(( $\\\n{\\\n a; } ))",
            "echo $(( ${ a; } ))",
            "echo \"$(( ${ a; } ))\"",
            "echo $[ ${ a; } ]",
            "(( ${x:-${ a; }} ))",
            "while (( ${ a; } )); do b; done",
            "cat <<E\n$(( ${ a; } ))\nE",
        ] {
            assert_eq!(parse(src.as_bytes()), why, "{src}");
        }
        assert_eq!(words("echo ${x} ${x:- a} ${x:-|} '${ a; }' \\${ a\ncat <<'E'\n${ a; }\nE"), ["echo ? ? ? ${ a; } ${ a", "cat"]);
    }

    /// Bash runs what stands before the place where a text it reads as an index cannot go on: such a line is an error.
    #[test]
    fn an_index_that_does_not_end_is_no_text() {
        for open in ["$[ ", "$(", "${x", "$(cat <cat <<E"] {
            for src in ["x='a[$(cat <<E\nOPEN\nE\nb)]'; a[x]=1", "x='a[$(cat <<E\nOPEN\nE\nb)]'; ((x))", "a=(['$(cat <<E\nOPEN\nE\nb)']=1)"]
            {
                let src = src.replace("OPEN", open);
                assert!(parse(src.as_bytes()).is_err(), "{src}");
            }
        }
        for src in [
            "declare -a 'a=($(cat <<E\n$[ \nE\nb))'",
            "let 'x=a[$(echo \"$(cat <<E\n$(\nE\nb)\")]'",
            "test -v 'a[$(`e!(cho x` 1\nb)]'",
            "echo ${a['$(cat <<E\n$[ \nE\nb)']}",
            "echo ${x:'$(cat <<E\n$[ \nE\nb)'}",
        ] {
            assert!(parse(src.as_bytes()).is_err(), "{src}");
        }
        assert_eq!(words("x='a[$(b)]' c"), ["b", "c"]);
        assert_eq!(words("[ \"$x\" = 'a[1] $ {' ]"), ["[ ? = a[1] $ { ]"]);
    }

    /// Bash splits a line into words at the first `}`, and then reads an index up to its `]`: a quote behind that `}` can
    /// hold a command that runs. Such a line is an error, any other `[` in an expansion is not.
    #[test]
    fn a_brace_in_an_index_is_no_end() {
        let why = Err("bash finds two ends for a ${...} with a } in its index".to_string());
        for of in
            ["v[}]", "v[a}b]", "v[a[k]}]", "v[${x}}]", "v[$(a)}]", "v\\\n[}]", "\\\nv[}]", "!v[}]", "#v[}]", "@[}]", "[}]", "x:-${v[}]}"]
        {
            for src in [format!(": \"${{{of}:-\"'$(a)'\"}}\""), format!("cat <<E\n${{{of}}}\nE"), format!("b${{{of}}} c")] {
                assert_eq!(parse(src.as_bytes()), why, "{src}");
            }
        }
        for of in ["v[@]", "#v[@]", "v[i[1]]", "v[${x}]", "v[${w[1]}]", "v[\"}\"]", "v[\\}]", "v#[", "v/[/]", "v:-[", "x-[a", "v[1]#["] {
            assert_eq!(words(&format!("b${{{of}}} c")), ["b? c"], "{of}");
        }
    }

    /// While bash looks for the end of quotes or of a `${...}`, the second `$` of `$$(` starts a substitution; when it expands
    /// them, `$$` is a number. A quote behind it can hold a command that runs, so such a line is an error.
    #[test]
    fn a_process_id_before_a_parenthesis() {
        let why = Err("bash finds two ends for a text that holds $$( or $${".to_string());
        for src in [
            "b \"$$(\"'$(a)'\")\"",
            "b \"$${\"'$(a)'\"}\"",
            "b \"$$$$(\"'$(a)'\")\"",
            "b \"$$\\\n(\"'$(a)'\")\"",
            "b \"${x:-$$(}\"'$(a)'\")}\"",
            "b \"${x:-$$\\\n{}\"'$(a)'\"}}\"",
            "b ${x:-$$(y})}",
            "b \"$(c \"$$(\"'$(a)'\")\")\"",
        ] {
            assert_eq!(parse(src.as_bytes()), why, "{src}");
        }
        assert_eq!(words("b \"$$ (c) $$-{} \\$$ $$\" '$$(c)'"), ["b ? (c) ?-{} $$ ? $$(c)"]);
        assert_eq!(words("b \"$$$(a)\"\ncat <<E\n$$(x)\nE"), ["a", "b ??", "cat"]);
    }

    /// A `case` inside a substitution: the `)` of its first pattern would end the substitution here and not in bash,
    /// so the line is an error. Where no substitution is around it, the commands of every clause are read.
    #[test]
    fn a_case_inside_a_substitution() {
        let why = Err("a case inside $(...) or <(...) cannot be checked".to_string());
        for src in [
            "echo $(case x in y) a;; esac)",
            "echo \"$(case x in y) a;; esac)\"",
            "echo ${x:-$(case x in y) a;; esac)}",
            "cat <(case x in y) a;; esac)",
            "echo $( (case x in y) a;; esac) )",
            "echo $(if b; then case x in y) a;; esac; fi)",
            "echo $(ca\\\nse x in y) a;; esac)",
            "cat <<E\n$(case x in y) a;; esac)\nE",
            "echo `echo $(case x in y) a;; esac)`",
        ] {
            assert_eq!(parse(src.as_bytes()), why, "{src}");
        }
        assert_eq!(words("case x in y) a;; z) b;; esac"), ["x", "y", "a", "z", "b"]);
        assert_eq!(words("(case x in y) a;; esac)"), ["x", "y", "a"]);
        assert_eq!(words("echo `case x in y) a;; esac`"), ["x", "y", "a", "echo ?"]);
        assert_eq!(
            words("echo $(echo case) $(\\case) '$(case x in y) a;; esac)'"),
            ["echo case", "case", "echo ? ? $(case x in y) a;; esac)"]
        );
    }

    /// `<<` in arithmetic is a shift: what stands on the lines after it is run.
    #[test]
    fn a_shift_is_no_here_document() {
        for (first, own) in [
            ("echo $((1 << 20))", "echo ?"),
            ("echo $(( 1<<2 )) >f", "echo ?"),
            ("echo \"$((1 << 20))\"", "echo ?"),
            ("echo $[1 << 20]", "echo ?"),
            ("echo \"$[1<<20]\"", "echo ?"),
            ("((x = 1 << 20))", "sudo id"),
            ("(( (1 << 2) + (1 << 3) ))", "sudo id"),
            ("let 'x = 1 << 20'", "let x = 1 << 20"),
            ("a[1<<2]=3", ""),
            ("a[(1<<2)+1]+=3 b", "b"),
            ("x=${a:1<<2:1<<3}", ""),
            ("echo ${a[1<<2]} ${a:1<<2}", "echo ? ?"),
            ("x=([1<<2]=3)", ""),
            ("[[ $((1<<2)) -gt 3 ]]", "[[ ? -gt 3 ]]"),
            ("cat <<E\n$((1 << 20)) $[1<<2]\nE", "cat"),
            ("cat <<E\n\"$((1 << 20))\"\nE", "cat"),
        ] {
            let listed = words(&format!("{first}\nsudo id"));
            assert_eq!(listed.last().map(String::as_str), Some("sudo id"), "{first}");
            assert_eq!(listed[0], own, "{first}");
            assert_eq!(listed.len(), if own == "sudo id" { 1 } else { 2 }, "{first}: {listed:?}");
        }
        assert_eq!(words("for ((i = 1 << 2; i < 1<<4; i++)); do a; done\nb"), ["a", "b"]);
        assert_eq!(words("for ((i=0;;)) { a; }; b"), ["a", "b"]);
        // what arithmetic substitutes is run, single quotes or not
        assert_eq!(words("echo $(( $(a) + `b` + ${x:-$(c)} ))"), ["a", "b", "c", "echo ?"]);
        assert_eq!(words("((x = '$(a)')); let 'y[$(b)]=1'; z[$(c)]=1"), ["a", "b", "let y[$(b)]=1", "c", ""]);
        // unquoted, `let` is given a here-document
        assert_eq!(words("let x=1<<2\na\n2\nb"), ["let x=1", "b"]);
    }

    /// `((` that opens two subshells: their commands are read, and `<<` starts a here-document there.
    #[test]
    fn two_subshells_are_no_arithmetic() {
        assert_eq!(words("((a; b) | c)"), ["a", "b", "c"]);
        assert_eq!(words("((a) )"), ["a"]);
        assert_eq!(words("( (a) ; (b))"), ["a", "b"]);
        assert_eq!(words("echo $((a; b) | c)"), ["a", "b", "c", "echo ?"]);
        assert_eq!(words("echo \"$((sudo id); (b))\""), ["sudo id", "b", "echo ?"]);
        assert_eq!(words("cat <((a); b)"), ["a", "b", "cat ?"]);
        assert_eq!(words("echo $((cat <<E\nx\nE\n) ; b)"), ["cat", "b", "echo ?"]);
        // bash counts the parentheses once more before it takes the text for arithmetic
        for src in [
            "echo $(( 1 + ${x:-(} ))",
            "echo $((sudo id $(: ${x:-(}) ))",
            "echo \"$((1 #))\nsudo id))\"",
            "echo $((a) # it's (\nb)",
            "echo $((a) | \\\n b)",
            "echo $(( $(cat <<E) ))\nx\nE",
            "((a <<E\nx\nE\n) | b)\nc",
        ] {
            assert!(parse(src.as_bytes()).is_err(), "{src}: {:?}", words(src));
        }
        assert_eq!(words("echo $(( (1 + 2) * $(a '(') + \"3\" ))"), ["a (", "echo ?"]);
        // strings and arithmetic inside one another without end: an error, not a crash
        for open in ["\"$((", "\"$[", "a[\"$[", "$((\"${x:-", "[[ x =~ (\"$(("] {
            assert!(parse(open.repeat(10_000).as_bytes()).is_err(), "{open}");
        }
        // each such text inside another is read twice: an error, not an endless reading
        let deep = ["((".repeat(30), "a".into(), ") )".repeat(30)].concat();
        let _ = parse(deep.as_bytes());
        let deep = (0..30).fold("a".to_string(), |t, _| format!("(($(echo \"{t}\")) )"));
        let _ = parse(deep.as_bytes());
    }

    /// A here-document ends at the line that is its end word and nothing else.
    #[test]
    fn where_a_here_document_ends() {
        let body = |src: &str| {
            let cmds = parse(src.as_bytes()).unwrap();
            let bodies =
                cmds.iter().flat_map(|c| &c.heredocs).map(|h| String::from_utf8_lossy(&h.text).replace('\0', "?")).collect::<Vec<_>>();
            (
                bodies.join("|"),
                cmds.iter().skip(1).map(|c| String::from_utf8_lossy(&c.words[0].text).into_owned()).collect::<Vec<_>>().join(" "),
            )
        };
        let is = |src: &str, text: &str, then: &str| assert_eq!(body(src), (text.to_string(), then.to_string()), "{src:?}");
        is("cat <<E\nx\nE\r\nb\nE\nc", "x\nE\r\nb\n", "c");
        is("cat <<E\nx\n E\nE \nEE\nE\nc", "x\n E\nE \nEE\n", "c");
        is("cat <<E\r\nx\nE\nE\r\nc", "x\nE\n", "c");
        is("cat <<-E\n\tx\n \tE\n\t\tE\nc", "x\n \tE\n", "c");
        is("cat <<-'\tE'\nx\n\tE\nc", "x\n", "c");
        is("cat <<E\n\tE\nE\nc", "\tE\n", "c");
        for end in ["'E F'", "\"E F\"", "E\\ F", "E' 'F", "$'E\\x20F'", "$\"E F\""] {
            is(&format!("cat <<{end}\n$x `y`\nE\nE F\nc"), "$x `y`\nE\n", "c");
        }
        is("cat <<$x\nE\n$x\nc", "E\n", "c");
        is("cat <<''\nx\n\nc", "x\n", "c");
        is("cat <<A <<B\n1\nB\nA\n2\nA\nB\nc", "1\nB\n|2\nA\n", "c");
        is("cat <<A; cat <<-B\n1\nA\n\t2\n\tB\nc", "1\n|2\n", "cat c");
        // one that never ends goes to the end of the text
        is("cat <<E\nx\nsudo id", "x\nsudo id\n", "");
        // a \ at a line's end joins the next line, unless the end word is quoted
        is("cat <<E\nx\\\nE\ny\nE\nc", "xE\ny\n", "c");
        is("cat <<E\nE\\\n\nc", "", "c");
        is("cat <<'E'\nx\\\nE\nc", "x\\\n", "c");
        // as the command reads it: `\$` is a `$`, and what the shell puts in is unknown
        is("cat <<E\n$x \\$x \\\\ \\a \"\nE\nc", "? $x \\ \\a \"\n", "c");
        // the line break inside a quoted string, a list or a substitution does not start it
        is("cat <<E 'a\nb'\nx\nE\nc", "x\n", "c");
        assert_eq!(words("cat <<E $(a\nb)\nx\nE\nc"), ["a", "b", "cat ?", "c"]);
        assert!(parse(b"cat <<E; a=(1\nx\nE\n)\nc").is_err());
        assert!(parse(b"cat <<$(a)\nx\n$(a)\nc").is_err());
        // inside `$(...)` its own line, or that line up to the `)`
        assert_eq!(words("x=$(cat <<E\nx\nE\n)\nsudo id"), ["cat", "", "sudo id"]);
        assert_eq!(words("x=$(cat <<E\nx\nE)\nsudo id"), ["cat", "", "sudo id"]);
        assert_eq!(words("x=\"$(cat <<'E'\nit's \\\nE\n)\"\nsudo id"), ["cat", "", "sudo id"]);
        assert_eq!(words("echo $(cat <<E) b\nx\nE\nsudo id"), ["cat", "echo ? b", "sudo id"]);
        assert_eq!(words("echo `cat <<E\nx\nE\n`\nsudo id"), ["cat", "echo ?", "sudo id"]);
        // bash loses a `;` after it there, and runs `env sudo id`
        assert!(parse(b"x=$(cat <<E; env; sudo id\nx\nE\n)").is_err());
        assert_eq!(words("x=$(cat <<E\nx\nE\nif a; then b; fi\nc)"), ["cat", "a", "b", "c", ""]);
        assert_eq!(words("cat <<E; b; c\nx\nE\nd; e"), ["cat", "b", "c", "d", "e"]);
    }

    /// Where a `#` starts a comment, and where a line goes on.
    #[test]
    fn comments_and_continued_lines() {
        assert_eq!(words("a # b; c\nd"), ["a", "d"]);
        assert_eq!(words("a;# b\nc"), ["a", "c"]);
        assert_eq!(words("(a)# b\nc"), ["a", "c"]);
        assert_eq!(words("a b#c '#' \\# d"), ["a b#c # # d"]);
        // a carriage return is a character of the word, and what follows a list is still the word
        assert_eq!(words("a\r# b; c"), ["a\r# b", "c"]);
        assert_eq!(words("a \r#; sudo id"), ["a \r#", "sudo id"]);
        assert_eq!(words("a=(b)#; sudo id"), ["", "sudo id"]);
        assert_eq!(words("a=(b # )\n c); sudo id"), ["", "sudo id"]);
        assert_eq!(words("a=([1]=x [$(b)]=y `c`) d"), ["b", "c", "d"]);
        // a continued line is gone before bash looks at anything else
        assert_eq!(words("a \\\n#b\nc"), ["a", "c"]);
        assert_eq!(words("su\\\ndo id; echo $\\\n(b) &\\\n& c"), ["sudo id", "b", "echo ?", "c"]);
        assert_eq!(words("echo 'a\\\nb' # x \\\nsudo id"), ["echo a\\\nb", "sudo id"]);
    }

    /// Where a word starts and ends in the rarer places, which decides what is a program.
    #[test]
    fn what_starts_a_command() {
        assert_eq!(words("a >&- b; >&-sudo id; <&- c"), ["a b", "sudo id", "c"]);
        assert_eq!(words("{fd}>f sudo id; 2>f b; x{fd}>f; {f d}>f"), ["sudo id", "b", "x{fd}", "{f d}"]);
        assert_eq!(words("f ( ) { a; }; g () (b); function h ( ) { c; }"), ["", "a", "", "b", "", "c"]);
        assert_eq!(words("for x do sudo id; done"), ["", "sudo id"]);
        assert_eq!(words("for x\nin 1; do sudo id; done"), ["1", "sudo id"]);
        assert_eq!(words("[[ a < b && c > d ]] && sudo id"), ["[[ a < b", "c > d ]]", "sudo id"]);
        assert_eq!(words("[[ a =~ ^(b|c; d)$ ]]; sudo id"), ["[[ a =~ ^(b|c; d)$ ]]", "sudo id"]);
        assert_eq!(words("[[ a == @(b|c) ]]; sudo id"), ["[[ a == @(b|c) ]]", "sudo id"]);
        assert_eq!(words("! (sudo id); !(b)"), ["sudo id", "b"]);
        assert_eq!(words("$'\\x73udo' id; $'\\163u\\u0064o' id; a $'\\cAb\\0c'"), ["sudo id", "sudo id", "a \u{1}b"]);
        assert_eq!(words("coproc time sudo id"), ["time sudo id"]);
        // bash writes the text of a `$(...)` down and reads that
        assert!(parse(b"echo $(>f ! sudo id)").is_err());
        assert!(parse(b"echo $(a=(\\( b))").is_err());
        assert!(parse(b"echo \"$(a=(\\ )))\" b").is_err());
        // two of them become one, which quotes the `)`
        assert!(parse(b"echo $(b $(a=(1\\\\\n) <c)) d").is_err());
        assert_eq!(words("a=(\\( b); >f ! sudo id"), ["", "! sudo id"]);
        // an expansion inside another, a process substitution after a shift or two
        assert_eq!(words("echo ${x:-<(a)} ${x:1<<(b)} \"${x:-<(c $(d))}\""), ["a", "b", "d", "echo ? ? ?"]);
        assert!(words("echo \"${x:-\"`\\\"a\\\" b`\"}\"").concat().contains("a b"));
        assert!(parse(b"echo \"$(a ${x:-$'\\n sudo id'})\"").is_err());
        // a ( in a ${...} or a here-document misleads bash about the end of a $(...), and then it expands a \$( there
        for line in [
            "((a[$(b <<E\n'\nE\n)\"\\$(sudo id)\"]))",
            "((a[$(b ${x:-(})\"\\$(sudo id)\"]))",
            "a[$(b ${x:-(})\\$(sudo id)]=1",
            "echo ${x:b[$(b ${x:-(})\"\\$(sudo id)\"]}",
        ] {
            assert!(parse(line.as_bytes()).is_err(), "{line}");
        }
        assert_eq!(words("((a[$(b \"(\" \"\\$c\")] + ${x})); echo ${x:-()}; a[\\$x]=1"), ["b ( $c", "echo ?", ""]);
        // behind a `|` it is the time program, and `a[` a word like any other
        assert!(parse(b"a | time b[& sudo id ;]=1 c").is_err());
        assert!(parse(b"a | time case\nsudo id").is_err());
        assert!(parse(b"(a) | # b\n time -p { c").is_err());
        assert!(parse(b"a | time -- time b").is_err());
        assert_eq!(words("a | { time { b; }; time c[1]=2 d; }"), ["a", "b", "d"]);
        assert_eq!(words("time b[1&2]=1 c; a | time b [c]"), ["c", "a", "b [c]"]);
        // a file, unless it is a descriptor's number or a plain `-`
        let writes = |src: &str| parse(src.as_bytes()).unwrap()[0].redirects[0].writes();
        assert!(writes("a >&\\-1") && writes("a >&+1") && writes("a >&f") && !writes("a >&2") && !writes("a >&-"));
        // bash takes the first word for an assignment: it finds the `]=` inside
        assert!(parse(b"(a[$(a[)]= b)] sudo id)").is_err());
        assert_eq!(words("a[$(b)] c; a[1] d"), ["b", "a[?] c", "a[1] d"]);
        // `]]` ends its command as `))` and `}` do
        assert_eq!(words("if [[ -f x ]] then sudo id; fi"), ["[[ -f x ]]", "sudo id"]);
        assert_eq!(words("if [[ (a) && b ]] then sudo id; fi").last(), Some(&"sudo id".into()));
        assert_eq!(words("while [[ a ]] do b; done; { [[ a ]] } | c"), ["[[ a ]]", "b", "[[ a ]]", "c"]);
        assert_eq!(words("[[ a == then ]]; [[ a ]] '}'"), ["[[ a == then ]]", "[[ a ]] }"]);
        // without its quotes an end word lets the here-document's lines be expanded
        assert!(parse(b"echo \"$(a $((<<$'E' b\n$(sudo id)\nE\n); (c) ))\"").is_err());
        // where bash expects a number it expands a quoted text too
        for number in ["'$(sudo id)'", "1:'$(sudo id)'", "'$('sudo id')'"] {
            assert!(words(&format!("echo ${{x:{number}}}")).starts_with(&["sudo id".into()]), "{number}");
            assert!(words(&format!("echo ${{a[{}]}}", number.replace(':', "+"))).starts_with(&["sudo id".into()]), "{number}");
        }
        assert_eq!(words("echo ${x:-'$(sudo id)'} ${x#a:'b'}"), ["echo ? ?"]);
        assert!(parse(b"echo ${x:${y:-'$(sudo id)'}}").is_err());
        // the whole text at once: a quote in it ends nothing
        for line in ["(('$('sudo id')'))", "echo $(('$('sudo id')'))", "a['$('sudo id')']=1", "for (('$('sudo id')';;)); do :; done"] {
            assert!(words(line).contains(&"sudo id".into()), "{line}: {:?}", words(line));
        }
        assert!(parse(b"echo \"${x-$${})}\"").is_err());
        assert!(parse(b"echo ${x:$[}<(sudo id;])}").is_err());
        for line in ["(($'\\x24(''sudo id)'))", "echo ${x:$'\\x24(sudo id)'}", "a[$'\\x60sudo id\\x60']=1", "echo ${a[$'\\x24(sudo id)']}"]
        {
            assert!(parse(line.as_bytes()).is_err(), "{line}");
        }
        assert_eq!(words("a[$'b\\n']=1; echo ${x:$'1'} $((1+$'2'))"), ["", "echo ? ?"]);
        assert_eq!(words("((a[${x-<(sudo id)}])); (( ${x} < (2) ))"), ["sudo id"]);
        for line in ["((\"a[${x-<(sudo id)}]\"))", "(('a[${x->(sudo id)}]'))", "echo $((1+'[$\\\n{x-<(sudo id)}]'))"] {
            assert!(parse(line.as_bytes()).is_err(), "{line}");
        }
        assert_eq!(words("(( \"${x}\" < (2) ))\n(( \"$x\" <(2) ))"), [""; 0]);
        assert_eq!(words("echo ${x:$[${y}+1]}"), ["echo ?"]);
        assert!(parse(b"(($[$[[]'$(sudo id)']($((((])))))))").is_err());
        assert_eq!(words("a['x(']=1 b[$c'y']=2; echo ${a['$x']}"), ["", "echo ?"]);
        // a builtin that is given a variable by name, a value that is a variable's name, the text of a list
        for line in [
            "wait -n -p 'a[$(sudo id)]'",
            "$x 'a[$(sudo id)]'",
            "l{,}et 'a[$(sudo id)]'",
            "let \"a[\\$$x(sudo id)]\"",
            "x='a[$(sudo id)]'; ((x))",
            "declare -i x; x+='a[`sudo id`]'",
            "c {a['$(sudo id)']}>w",
            "declare -a 'x=($(sudo id))'",
            "local -a x='(1 <(sudo id))'",
            "export -a 'x+=(\"`sudo id`\")'",
        ] {
            assert!(words(line).contains(&"sudo id".into()), "{line}: {:?}", words(line));
        }
        assert_eq!(
            words("export x='(a|b)' y='(a; $b)' z='((1<<2))'; c '{a[$(b)]}' >w"),
            ["export x=(a|b) y=(a; $b) z=((1<<2))", "b", "c {a[$(b)]}"]
        );
        // an index in a list is expanded twice
        assert_eq!(words("a=([\"\\$(b)\"]=1 [\\$\\(c\\)]=2) d"), ["b", "c", "d"]);
        // and the text of a <(...), which it writes down with quotes of its own; in double quotes it is text everywhere
        for text in ["'$(sudo id)'", "$'\\x24(sudo id)'", "\\\\$(sudo id)", "<<'E'\n$(sudo id)\nE\n"] {
            for line in ["echo ${x:<(a @)}", "echo ${b[<(a @)]}", "b[<(a @)]=1", "echo \"${x:-<(a @)}\""] {
                let line = line.replace('@', text);
                assert!(parse(line.as_bytes()).is_err(), "{line}");
            }
        }
        assert_eq!(words("echo ${a[i<(j)]} ${x:i>(j)}"), ["j", "j", "echo ? ?"]);
        assert!(parse(b"echo $(($($'\\''<<F\n'\nF)x))").is_err());
        // bash stops at these, and in a quoted substitution runs the command around it without that word
        for src in ["for (()) do a; done", "for ((a; b)); do c; done", "echo \"$(for (()) do a; done)\""] {
            assert!(parse(src.as_bytes()).is_err(), "{src}");
        }
        assert_eq!(words("for ((;;)); do a; done; for (($(b); $((1; 2)); 3)) do c; done"), ["a", "b", "c"]);
    }

    /// What a guard is told of a command's variables: a value where the text shows it, else that it is not known.
    #[test]
    fn the_variables_a_command_sets() {
        let sets = |src: &str| {
            let show = |w: Option<super::Word>| w.map_or("?".into(), |w| String::from_utf8_lossy(&w.text).replace('\0', "$"));
            let of = |c: &super::Command| {
                c.sets().into_iter().map(|(n, w)| format!("{}={}", String::from_utf8_lossy(&n), show(w))).collect::<Vec<_>>()
            };
            parse(src.as_bytes()).unwrap().iter().flat_map(of).collect::<Vec<_>>().join(" ")
        };
        for (src, set) in [
            ("a=1 b='x y' c=", "a=1 b=x y c="),
            ("a=$HOME/x", "a=$/x"),
            ("a=1 cmd", ""),
            ("a=(1 2)", "a=$"),
            ("a=()", "a=$"),
            // the old value and one more
            ("a+=1", "a=$1"),
            ("a[1]=x", "a=?"),
            ("a=$(b)", "a=$"),
            ("a=$((1))", "a=$"),
            ("declare a=1 -r b", "a=1"),
            ("declare a=(1)", "a=$"),
            ("export a=$HOME; readonly b=2", "a=$ b=2"),
            ("declare -l a=X; declare -n b=a", "a=? b=?"),
            ("local a b=1", "a=? b=1"),
            ("declare $x", "=?"),
            ("command export a=1; builtin read b", "a=1 b=?"),
            ("read a b", "a=? b=?"),
            ("read -r -p text -t1 a; read; read -ra b", "a=? REPLY=? b=?"),
            ("read $x; read a[1]", "=? a=?"),
            ("mapfile -t a; readarray -d x; mapfile -n 2 b", "a=? MAPFILE=? b=?"),
            ("printf -v a %s x; printf -va x; printf a; printf -- -v", "a=? a=?"),
            ("getopts ab: o", "o=? OPTARG=? OPTIND=?"),
            ("for a in 1 $x; do :; done", "a=1 a=$"),
            ("for a do :; done", "a=?"),
            ("select a in x; do :; done", "a=x"),
            ("unset a; unset -v b", "a=? b=?"),
            ("let 'a = 1' b++", "a=? b=?"),
            (": ${a:=1} ${b=2} ${c:-3} ${d}", "a=? b=?"),
            ("eval x; . ./f", "=? =?"),
            ("ls a=1; echo read b", ""),
        ] {
            assert_eq!(sets(src), set, "{src}");
        }
    }

    /// The commands of a subshell or a substitution carry the index just past it; those of the line itself carry none.
    #[test]
    fn subshell_ends() {
        let ends = |src: &str| parse(src.as_bytes()).unwrap().iter().map(|c| c.subshell_end).collect::<Vec<_>>();
        assert_eq!(ends("a; b"), [0, 0]);
        assert_eq!(ends("(a; b); c"), [2, 2, 0]);
        assert_eq!(ends("a $(b; (c)) d; e"), [2, 2, 0, 0]);
        assert_eq!(ends("a `b` <(c); { d; }"), [1, 2, 0, 0]);
    }

    /// How each command follows the one before it, where the list alone says so.
    #[test]
    fn what_a_command_follows() {
        use super::After::{And, Pipe, Plain, Unknown};
        let after = |src: &str| parse(src.as_bytes()).unwrap().iter().map(|c| c.after).collect::<Vec<_>>();
        assert_eq!(after("a && b && c; d"), [Plain, And, And, Plain]);
        assert_eq!(after("a && b | c && d || e"), [Plain, And, Pipe, And, Plain]);
        assert_eq!(after("a & b &&\\\n c"), [Plain, Plain, And]);
        assert_eq!(after("time a && time -p b"), [Plain, And]);
        // a line break after `&&`, a substitution or a subshell between the two: not said
        assert_eq!(after("a &&\n b"), [Plain, Plain]);
        assert_eq!(after("a && b $(c) && d"), [Plain, Unknown, Plain, And]);
        assert_eq!(after("a && (b) && c"), [Plain, Unknown, Plain]);
        assert_eq!(after("(a && b)"), [Unknown, Unknown]);
        // from a compound command, a function, `!` or `coproc` on, nothing is said
        assert_eq!(after("a && b; { c; }; d && e"), [Plain, And, Unknown, Unknown, Unknown]);
        assert_eq!(after("a && ! b && c"), [Plain, Unknown, Unknown]);
        assert_eq!(after("coproc a && b"), [Unknown, Unknown]);
        assert_eq!(after("a; f() { b; }; c && d"), [Plain, Unknown, Unknown, Unknown, Unknown]);
        assert_eq!(after("[[ a && b ]] && c"), [Unknown, Unknown, Unknown]);
        assert_eq!(after("a; for i in 1; do b && c; done; d && e"), [Plain, Unknown, Unknown, Unknown, Unknown, Unknown]);
        assert_eq!(after("a && if b; then c; fi"), [Plain, Unknown, Unknown]);
        assert_eq!(after("case x in fi) a && b;; esac; c && d"), [Unknown; 6]);
    }

    /// Whose output each command reads through a pipe (the writer's index plus one): the next member of the pipeline,
    /// and the commands inside it when it is a subshell or a compound command.
    #[test]
    fn who_reads_a_pipe() {
        let reads = |src: &str| parse(src.as_bytes()).unwrap().iter().map(|c| c.reads).collect::<Vec<_>>();
        let from = |src: &str| parse(src.as_bytes()).unwrap().iter().map(|c| c.reads_from).collect::<Vec<_>>();
        assert_eq!(reads("a | b; c"), [0, 1, 0]);
        assert_eq!(reads("a | b | c"), [0, 1, 2]);
        assert_eq!(reads("a |& b && c || d"), [0, 1, 0, 0]);
        assert_eq!(reads("a |\n b\n c"), [0, 1, 0]);
        assert_eq!(reads("(a) |\n b\n c"), [0, 1, 0]);
        assert_eq!(reads("{ a; } | # d\n\n b; c"), [0, 1, 0]);
        assert_eq!(reads("a | { b; c; }; d"), [0, 1, 1, 0]);
        assert_eq!(reads("a | { b; c; }\n{ d; }"), [0, 1, 1, 0]);
        assert_eq!(reads("a | (b; c); (d)"), [0, 1, 1, 0]);
        assert_eq!(reads("a | (b; c) | d"), [0, 1, 1, 3]);
        assert_eq!(from("a | (b; c) | d"), [0, 0, 0, 1]);
        assert_eq!(reads("a | while b; do c; done; d"), [0, 1, 1, 0]);
        assert_eq!(reads("a | if b; then c; else d; fi && e"), [0, 1, 1, 1, 0]);
        assert_eq!(reads("a | for i in 1 2; do b; done; c"), [0, 1, 1, 0]);
        // the word after `case` and each pattern are in the list too
        assert_eq!(reads("a | case x in y) b;; esac; c"), [0, 1, 1, 1, 0]);
        // the commands of a substitution in the reader's words come before it in the list
        assert_eq!(reads("a | b $(c) `d`; e"), [0, 1, 1, 1, 0]);
        assert_eq!(reads("a $(b) | c"), [0, 0, 2]);
        // a pipeline inside the reader has its own writers, and its first member reads what the reader reads
        assert_eq!(reads("a | { b | c; d; }; e"), [0, 1, 2, 1, 0]);
        assert_eq!(reads("a | (b | (c; d) | e; f)"), [0, 1, 2, 2, 4, 1]);
        assert_eq!(from("a | (b | (c; d) | e; f)"), [0, 0, 1, 1, 2, 0]);
        // a subshell or a compound command that writes: its commands, from the first to just past the last
        assert_eq!(reads("(a | b) | c; d"), [0, 1, 2, 0]);
        assert_eq!(from("(a | b) | c; d"), [0, 0, 0, 0]);
        assert_eq!((reads("x; { a; b; } | c"), from("x; { a; b; } | c")), (vec![0, 0, 0, 3], vec![0, 0, 0, 1]));
        assert_eq!((reads("if a; then b; fi | c"), from("if a; then b; fi | c")), (vec![0, 0, 2], vec![0, 0, 0]));
        assert_eq!(
            (reads("x; while a; do b; done | { c; }"), from("x; while a; do b; done | { c; }")),
            (vec![0, 0, 0, 3], vec![0, 0, 0, 1])
        );
        assert_eq!((reads("a | { b; } | c"), from("a | { b; } | c")), (vec![0, 1, 2], vec![0, 0, 1]));
        assert_eq!((reads("x; () | c"), from("x; () | c")), (vec![0, 0], vec![0, 0]));
        assert_eq!((reads("a; { { b; }; c; } | d"), from("a; { { b; }; c; } | d")), (vec![0, 0, 0, 3], vec![0, 0, 0, 1]));
        // who is that reader itself, and no command inside it
        let reader = |src: &str| parse(src.as_bytes()).unwrap().iter().map(|c| c.reader).collect::<Vec<_>>();
        assert_eq!(reader("a | b | c; d"), [false, true, true, false]);
        assert_eq!(reader("a | { b; } | c"), [false, false, true]);
        assert_eq!(reader("a | (b) <<< c"), [false, false, true]);
        assert_eq!(reader("a | (b | c; d)"), [false, false, true, false]);
        assert_eq!(reader("a | b $(c)"), [false, false, true]);
        assert_eq!(reader("a | for i in $(b); do c; done"), [false; 4]);
        // a compound command that ends right behind another one leaves no pipe open
        assert_eq!(reads("{ a | while b; do c; done }\nd; while e; do f; done"), [0, 1, 1, 0, 0, 0]);
        assert_eq!(reads("{ a | (b) } | c; d"), [0, 1, 2, 0]);
        // closing words with nothing open, and words that only look like them
        assert_eq!(reads("a | b }; c | d fi; e"), [0, 1, 0, 3, 0]);
        assert_eq!(reads("}; a | { b; }; }; c"), [0, 1, 0]);
    }

    /// A list of values behind an argument is no command, but inside `let` or `declare` bash reads on over it: `<<` is a shift
    /// in it, and the next line is a command.
    #[test]
    fn a_list_behind_an_argument() {
        for src in [
            "let x=$(a b=([1<<2]=3))\nc",
            "declare x=\"$(a b+=([1<<2]=3))\"\nc",
            "export x=<(a b=\\\n([1<<2]=3))\nc",
            "let x=$([[ b=([1<<2]=3) ]])\nc",
            "let x=$(a b[1]=([1<<2]=3))\nc",
        ] {
            assert_eq!(parse(src.as_bytes()), Err(super::LIST_IN_ARGUMENT.into()), "{src}");
        }
        assert_eq!(words("declare -a a=(b) c=(d); e"), ["declare -a a=? c=?", "e"]);
        assert_eq!(words("a b=; (c); d e=&&(f) && [[ g= == h ]]"), ["a b=", "c", "d e=", "f", "[[ g= == h ]]"]);
        assert_eq!(words("case a= in c=) (b);; esac"), ["a=", "c=", "b"]);
        assert_eq!(words("let x=$(a b=( ) c)\nd"), ["a b= c", "let x=?", "d"]);
    }

    /// Where extended patterns are on, one is part of a word wherever it stands, and what it finds is only known at run time.
    #[test]
    fn extended_patterns_are_words_where_they_are_on() {
        let words = |src: &str, on: bool| -> Vec<String> {
            let shown = |w: &super::Word| String::from_utf8_lossy(&w.text).replace(super::DYN as char, "~");
            let list = super::parse_with(src.as_bytes(), on).unwrap_or_else(|e| panic!("{src}: {e}"));
            list.iter().map(|c| c.words.iter().map(shown).collect::<Vec<_>>().join(" ")).collect()
        };
        for (src, off, on) in [
            // a subshell, a function and a word that ends before the parenthesis, or a pattern
            ("!(a) b", &["a", "b"][..], &["~ b"][..]),
            ("x+() { a; }", &["", "a"], &["x~ { a"]),
            ("rm d/!()", &["rm d/!"], &["rm d/~"]),
            ("rm d/!(a|b).c", &["rm d/!(a|b).c"], &["rm d/~.c"]),
            ("a=1 !(b) c", &["b", "! c"], &["~ c"]),
            ("coproc x@() b", &["b"], &["x~ b"]),
            ("c @\\\n(a)", &["c @(a)"], &["c ~"]),
            ("c @(a; $(b))", &["b", "c @(a; $(b))"], &["b", "c ~"]),
            ("c $@(a)b", &["a", "c ~ b"], &["c ~b"]),
            // the same in both: `! (`, a function's name with a space behind it, a quoted sign, and what `[[` always knows
            ("! (a); b", &["a", "b"], &["a", "b"]),
            ("x+ () { a; }", &["", "a"], &["", "a"]),
            ("c '!(a)' \"@(b)\"", &["c !(a) @(b)"], &["c !(a) @(b)"]),
            ("[[ a == !() ]] && b", &["[[ a == !() ]]", "b"], &["[[ a == ~ ]]", "b"]),
        ] {
            assert_eq!(words(src, false), off, "{src}");
            assert_eq!(words(src, true), on, "{src}, with extended patterns");
        }
        // a variable in a pattern is not the run-time part that comes after it
        let at =
            |on| super::parse_with(b"c a@($x)b$(d)$y", on).unwrap().last().unwrap().words[1].parts.iter().map(|p| p.at).collect::<Vec<_>>();
        assert_eq!((at(true), at(false)), (vec![3, 4], vec![6, 7]));
    }

    /// A run-time part keeps where it comes from, at its place in the word it is in: a parameter as it is written, or the commands
    /// whose output it is. A loop keeps the variable it sets.
    #[test]
    fn the_parts_of_a_word() {
        use super::Source::{File, Output, Parameter};
        // a parameter's place and text, or the commands of a `$(...)`, with a `/` where bash cuts what it comes to
        let shown = |p: &super::Part| {
            let from = match &p.from {
                Parameter(text) => String::from_utf8_lossy(text).into_owned(),
                Output(first, end) => format!("{first}..{end}"),
                File(first, end) => format!("<{first}..{end}"),
            };
            format!("{}{}{from}", p.at, if p.splits { "/" } else { "=" })
        };
        let parts = |src: &str| -> String {
            let list = parse(src.as_bytes()).unwrap();
            let of = |w: &super::Word| w.parts.iter().map(shown).collect::<Vec<_>>().join(",");
            list.iter().flat_map(|c| &c.words).map(of).collect::<Vec<_>>().join(" ")
        };
        for (src, is) in [
            ("cat a$x/\"${HOME}\"b '$y'", " 1/x,3=HOME "),
            ("cat ${x:-\"$HOME/y\"}$z", " 0/x:-\"$HOME/y\",1/z"),
            // a word inside a substitution has its own
            ("a $(b $c)$d$1$@", " 0/c  0/0..1,1/d,2/1,3/@"),
            ("a \"$(b; (c)) `d`\" $((1)) <(e) *", "     0=0..2,2=2..3  0=<3..4 "),
            // (what a sum comes to is not worked out)
            ("a \"$(b $(c))\"$(($(d)))", "  0/0..1   0=0..2"),
        ] {
            assert_eq!(parts(src), is, "{src}");
        }
        let list = parse(b"for f in a $b; do c; done").unwrap();
        assert_eq!((list[0].data, &list[0].loop_var[..], list[0].words[1].parts.len()), (true, &b"f"[..], 1));
        assert!(list[1].loop_var.is_empty());
        // the bodies of here-documents have them too, but for one that nothing is put into
        let list = parse(b"a <<E <<'F'\nb $c\nE\n$d\nF\n").unwrap();
        assert_eq!(list[0].heredocs.iter().map(|h| h.parts.iter().map(shown).collect()).collect::<Vec<String>>(), ["2=c", ""]);
    }

    /// The word of a `${x:-word}` is one word, whatever blanks and separators stand in it, and what it runs is told with it.
    #[test]
    fn the_word_of_another_value() {
        let read = |text: &str| {
            let (word, cmds) = super::parse_value(text.as_bytes()).unwrap();
            let names = cmds.iter().map(|c| String::from_utf8_lossy(&c.words[0].text).into_owned()).collect::<Vec<_>>().join(" ");
            (String::from_utf8_lossy(&word.text).replace('\0', "?"), word.parts.len(), names)
        };
        assert_eq!(read("; a | (b) & 'c d'"), ("; a | (b) & c d".into(), 0, String::new()));
        assert_eq!(read("$x $(a; b) >f"), ("? ? >f".into(), 2, "a b".into()));
        assert_eq!(read(""), (String::new(), 0, String::new()));
        assert!(super::parse_value(b"'a").is_err());
    }

    /// A command that is certain to run in the shell itself: what it sets holds from there on.
    #[test]
    fn what_runs_in_the_shell_for_certain() {
        let certain = |src: &str| parse(src.as_bytes()).unwrap().iter().map(|c| u8::from(c.certain)).collect::<Vec<_>>();
        assert_eq!(certain("a; b\nc"), [1, 1, 1]);
        assert_eq!(certain("a && b; c || d; e"), [1, 0, 1, 0, 1]);
        assert_eq!(certain("a ||\n\n b\n c &&\\\n d && e; f"), [1, 0, 1, 0, 0, 1]);
        assert_eq!(certain("a & b; c | d; e"), [0, 1, 0, 0, 1]);
        // a substitution in a word says nothing of the command it is in
        assert_eq!(certain("a || b $(c); d $(e || f)").iter().skip(2).copied().collect::<Vec<_>>(), [0, 1, 0, 1]);
    }

    /// The redirections behind a compound command that hold for what stands in it, from the innermost one on.
    #[test]
    fn what_is_redirected_around_a_command() {
        let around = |src: &str| parse(src.as_bytes()).unwrap().iter().map(|c| c.around).collect::<Vec<_>>();
        assert_eq!(around("a; { b; c; } <x; d"), [0, 4, 4, 0, 0]);
        assert_eq!(around("{ a; { b; } <x; c; } <y"), [5, 3, 5, 5, 0]);
        assert_eq!(around("(a) <x; while b; do c; done <y"), [2, 0, 5, 5, 0]);
        assert_eq!(around("{ a; }; b <x"), [0, 0]);
        assert_eq!(around("f() { a; } <x; f"), [0, 3, 0, 0]);
    }

    /// Who writes into a pipe behind a group that is redirected: the commands in it, not the entry of the redirection.
    #[test]
    fn a_redirected_group_writes() {
        for src in ["{ a; b; } 2>&1 | c", "(a; b) 2>/dev/null | c", "for i in a; do b; done 2>x | c"] {
            let list = parse(src.as_bytes()).unwrap();
            let c = list.iter().find(|c| c.words.first().is_some_and(|w| w.text == b"c")).unwrap();
            assert_eq!((c.reads_from, c.reads), (0, 3), "{src}");
        }
    }

    /// Bash refuses a function without a name. Its body is read all the same, and nothing behind it is taken for a part of it.
    #[test]
    fn a_function_without_a_name() {
        for src in ["\"\"() { a; }; b", "''() { a; }; b", "function \"\" { a; }; b", "f() { \"\"() { a; }; }; b"] {
            let list = parse(src.as_bytes()).unwrap();
            let names: Vec<_> = list.iter().flat_map(|c| &c.words).map(|w| &w.text[..]).collect();
            assert_eq!(names, [b"a", b"b"], "{src}");
        }
    }

    /// Whether a brace that is not quoted stands in a word: only that one can begin a list.
    #[test]
    fn a_brace_in_a_word() {
        let brace = |src: &str| parse(src.as_bytes()).unwrap()[0].words.iter().map(|w| w.brace).collect::<Vec<_>>();
        assert_eq!(brace("a {b,c} \"{b,c}\" '{b,c}' \\{b,c} ${b} x{1..2}"), [false, true, false, false, false, false, true]);
    }

    /// Where the outermost loop around a command lies in the list.
    #[test]
    fn what_a_loop_repeats() {
        let turns = |src: &str| parse(src.as_bytes()).unwrap().iter().map(|c| (c.turns.start, c.turns.end)).collect::<Vec<_>>();
        const NO: (usize, usize) = (0, 0);
        assert_eq!(turns("a; while b; do c; d; done; e"), [NO, (1, 4), (1, 4), (1, 4), NO]);
        assert_eq!(turns("a; { until b; do c; done; }; d"), [NO, (1, 3), (1, 3), NO]);
        // the outermost of several, and two in a row
        assert_eq!(turns("while a; do while b; do c; done; d; done"), [(0, 4); 4]);
        assert_eq!(turns("while a; do b; done; while c; do d; done"), [(0, 2), (0, 2), (2, 4), (2, 4)]);
        assert_eq!(turns("(while a; do b; done); c"), [(0, 2), (0, 2), NO]);
        assert_eq!(turns("while a; do (b; c); done; d"), [(0, 3), (0, 3), (0, 3), NO]);
        assert_eq!(turns("x=$(while a; do b; done); c"), [(0, 2), (0, 2), NO, NO]);
        // the words a loop goes over come before its body, a list in braces is a body too, and one in a function counts
        let last = |src: &str| turns(src).last().copied().unwrap();
        assert_eq!(last("a; for x in 1; do b; done"), (1, 3));
        assert_eq!(last("a; for x in 1; { b; }"), (1, 3));
        assert_eq!(last("a; for ((;;)); do b; done"), (1, turns("a; for ((;;)); do b; done").len()));
        assert_eq!(last("a; f() { while b; do c; done; }"), (2, 4));
        assert_eq!(last("a; case x in x) while b; do c; done;; esac"), (3, 5));
        assert_eq!(last("while a; do b; done; c"), NO);
        assert_eq!(last("if a; then b; fi"), NO);
    }

    /// Which commands of the list are a function's body.
    #[test]
    fn where_a_function_ends() {
        let ends = |src: &str| {
            let list = parse(src.as_bytes()).unwrap();
            let of = |(i, c): (usize, &super::Command)| {
                (!c.func_name.is_empty()).then(|| list[i + 1..].len().min(c.body_end.wrapping_sub(i + 1)))
            };
            list.iter().enumerate().filter_map(of).collect::<Vec<_>>()
        };
        for src in
            ["f() { a; b; }; c; d", "f()\n\n{\na\nb\n}\nc", "function f { a; b; }; c", "function f () ( a; b ); c", "f() (a | b) && c; d"]
        {
            assert_eq!(ends(src), [2], "{src}");
        }
        // with what its loop goes over, and its redirections
        assert_eq!(ends("f() for x in 1; do a; done; b"), [2]);
        assert_eq!(ends("f() { a; } >x; b"), [2]);
        assert_eq!(ends("f() { g() { a; b; }; c; }; d; h() { e; }"), [4, 2, 1]);
        assert_eq!(ends("a; (f() { b; }; c); d"), [1]);
    }

    /// Which descriptor a redirection is for, and whether it is the command's standard input.
    #[test]
    fn the_descriptor_of_a_redirection() {
        let list = parse(b"a 3<<<b <c 2>d {e}<f 0<g 4\\\n<h <&3 <<'I'\nI\n").unwrap();
        let of = |r: &super::Redirect| format!("{}{}{}", String::from_utf8_lossy(&r.fd), r.op, if r.reads() { "!" } else { "" });
        assert_eq!(list[0].redirects.iter().map(of).collect::<Vec<_>>(), ["3<<<", "<!", "2>", "{e}<", "0<!", "4<", "<&", "<<!"]);
    }
}
