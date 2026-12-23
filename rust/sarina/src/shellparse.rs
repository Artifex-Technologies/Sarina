//! Go: `go/tools/shellparse`. Splits a POSIX-shell command line into the simple commands it would run, so a safety check can
//! look at real program names and arguments instead of pattern-matching the raw string.
//!
//! It is a conservative reader, not an executor. It understands command separators (`; & && || | |&` newline), subshells and
//! brace groups, command substitution (`$(...)` and backticks), process substitution, quoting (single, double, backslash,
//! `$'...'`), here-documents and redirections. Every command it finds is returned in one flat list, including those nested
//! inside substitutions, so a caller cannot miss `echo $(rm x)` or `( rm x )`.
//!
//! Anything whose value is only known at run time (a variable, a substitution, a glob) is marked with [`DYN`] in
//! [`Word::text`] so callers can refuse to guess at it.
//!
//! Texts are bytes, as in Go: `$'\xff'` makes a word that is not UTF-8, and the guards must see exactly those bytes.

/// Replaces any part of a word that is only known at run time.
pub const DYN: u8 = 0;

/// One shell word with quoting removed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Word {
    /// unquoted text; run-time parts are [`DYN`]
    pub text: Vec<u8>,
    /// some part was quoted or escaped
    pub quoted: bool,
    /// contains a `<(...)` or `>(...)` process substitution
    pub proc_sub: bool,
    /// Not in Go. The run-time parts that are a parameter: where the [`DYN`] is in `text`, and the expansion as it is
    /// written, without the `$` and the braces (`HOME`, `x:-y`). A guard that knows a value can put it there.
    pub vars: Vec<(usize, Vec<u8>)>,
}

impl Word {
    /// Whether any part of the word is unknown until run time.
    pub fn dynamic(&self) -> bool {
        self.text.contains(&DYN)
    }
}

/// One redirection on a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redirect {
    /// `>`, `>>`, `>|`, `&>`, `&>>`, `<>`, `>&`, `<`, `<&`, `<<`, `<<-`, `<<<`
    pub op: String,
    pub target: Word,
}

impl Redirect {
    /// Whether the redirection can create or truncate a file.
    pub fn writes(&self) -> bool {
        match self.op.as_str() {
            ">" | ">>" | ">|" | "&>" | "&>>" | "<>" => true,
            // ">&2" and ">&-" duplicate or close a descriptor; ">&file" writes one.
            ">&" => {
                let t = &self.target.text;
                t != b"-" && crate::gotext::atoi(t).is_none()
            }
            _ => false,
        }
    }
}

/// One simple command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Command {
    /// leading NAME=value words
    pub assigns: Vec<Word>,
    /// program and arguments
    pub words: Vec<Word>,
    pub redirects: Vec<Redirect>,
    /// bodies of here-documents attached to it
    pub heredocs: Vec<Vec<u8>>,
    /// non-zero: commands sharing an id form one pipeline, in order
    pub pipe_id: usize,
    /// set when this command is a function definition header
    pub func_name: Vec<u8>,
    /// a for/case word list: the words are data, not a command
    pub data: bool,
    /// Not in Go. The variable a `for` or `select` sets to each of the words.
    pub loop_var: Vec<u8>,
    /// Not in Go. Non-zero for a command inside a subshell or a substitution (`( ... )`, `$( ... )`, backticks, a process
    /// substitution): the index in the list just past the innermost one's last command. Those commands run in a shell of
    /// their own, so what one of them changes (the folder) holds for the commands after it up to this index, and for none
    /// outside.
    pub subshell_end: usize,
    /// Not in Go. Non-zero when the command's standard input is a pipe whose writer is a command of the list: that
    /// command's index plus one. It is set for the pipeline's next member and, when that member is a subshell or a
    /// compound command (`{ }`, `if`, `while`, `until`, `for`, `select`, `case`), for the commands inside it, which read
    /// what it reads (`echo x | { a; sh; }`, `echo x | a $(sh)`); a pipeline inside it has its own writers. Where the
    /// writer is itself a subshell or a compound command (`(a; b) | c`), it is the index just past its last command.
    pub reads: usize,
    /// Not in Go. With `reads`: the index of the writer's first command. One less than `reads` for a simple command; for
    /// a subshell or a compound command every command from here up to `reads` is inside it.
    pub reads_from: usize,
    /// Not in Go. How the command follows the one before it in the list, where that says where the shell is.
    pub after: After,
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

/// Parses `src`. It fails on unterminated quotes and substitutions, which a shell would reject too. The commands come in
/// source order, nested ones included.
pub fn parse(src: &[u8]) -> Result<Vec<Command>, String> {
    let mut shared = Shared::default();
    let mut cmds = Vec::new();
    let mut p = Parser {
        src,
        pos: 0,
        out: &mut cmds,
        shared: &mut shared,
        depth: 0,
        braces: 0,
        subs: 0,
        nest: 0,
        reads: Vec::new(),
        reads_floor: 0,
        link: None,
        here: Vec::new(),
        stash: Vec::new(),
        vars: Vec::new(),
    };
    p.parse_seq(0)?;
    if shared.brace_command {
        return Err("${ command; } runs a command where a parameter is expected".into());
    }
    if shared.case_in_sub {
        return Err("a case inside $(...) or <(...) cannot be checked".into());
    }
    Ok(cmds)
}

const MAX_DEPTH: usize = 40;

/// A here-document waiting for its body. Go holds a pointer to the command; the port names it by index once it is in `out`,
/// and by the serial of the command still being read before that.
struct Pending {
    cmd: Target,
    delim: Vec<u8>,
    strip: bool,
    raw: bool,
}

/// Where a here-document's body goes: a command already in `out`, or the one still being read.
#[derive(Clone, Copy)]
enum Target {
    Out(usize),
    Current(u64),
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
}

struct Parser<'a, 'o> {
    src: &'a [u8],
    pos: usize,
    out: &'o mut Vec<Command>,
    shared: &'o mut Shared,
    depth: usize,
    /// how many `${...}` are being read inside one another (through the quoted strings they hold)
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
    here: Vec<Pending>,
    /// bodies read for a command not finished yet (an outer frame's), by its serial, in reading order
    stash: Vec<(u64, Vec<u8>)>,
    /// the parameters of the word being read ([`Word::vars`])
    vars: Vec<(usize, Vec<u8>)>,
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
    /// one word followed it: the coprocess's name if a compound command comes next, else the program
    Named,
}

/// The words that start a compound command after `coproc NAME` (a subshell's `(` is not a word).
fn compound_opener(t: &[u8]) -> bool {
    matches!(t, b"{" | b"if" | b"while" | b"until" | b"for" | b"select" | b"case" | b"[[")
}

fn is_assign(w: &Word) -> bool {
    let t = &w.text;
    let Some(i) = t.iter().position(|&c| c == b'=') else { return false };
    if i == 0 {
        return false;
    }
    let name = t[..i].strip_suffix(b"+").unwrap_or(&t[..i]);
    if name.is_empty() {
        return false;
    }
    // Go ranges over runes; every allowed character is ASCII, so any other byte fails either way
    name.iter().enumerate().all(|(j, &r)| r == b'_' || r.is_ascii_alphabetic() || j > 0 && r.is_ascii_digit())
}

fn is_meta(c: u8) -> bool {
    b" \t\r\n;&|()<>".contains(&c)
}

/// The command being read in `parse_seq`, with a serial so a here-document pending on it can find it after it is finished.
struct Current {
    cmd: Command,
    serial: u64,
}

impl Parser<'_, '_> {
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

    fn peek(&self) -> u8 {
        if self.eof() {
            0
        } else {
            self.src[self.pos]
        }
    }

    fn peek_at(&self, n: usize) -> u8 {
        if self.pos + n >= self.src.len() {
            0
        } else {
            self.src[self.pos + n]
        }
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

    /// A subshell whose text is part of a word: `$(...)`, `<(...)`, `>(...)`.
    fn substitution(&mut self) -> Result<(), String> {
        self.subs += 1;
        let r = self.subshell();
        self.subs -= 1;
        r
    }

    fn mark_subshell(&mut self, start: usize) {
        let end = self.out.len();
        for c in &mut self.out[start..] {
            if c.subshell_end == 0 {
                c.subshell_end = end;
            }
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
    fn finish(&mut self, cur: &mut Current, pipe: &mut usize, sep: u8, from: usize) {
        let cmd = std::mem::take(&mut cur.cmd);
        let mut pushed = None;
        let link = self.link.take();
        if !cmd.words.is_empty() || !cmd.assigns.is_empty() || !cmd.redirects.is_empty() || !cmd.func_name.is_empty() {
            if sep == b'|' && *pipe == 0 {
                *pipe = self.next_pipe();
            }
            let mut cmd = cmd;
            if !cmd.func_name.is_empty() {
                self.shared.compound = true;
            }
            cmd.pipe_id = *pipe;
            if let Some(r) = self.reads.last() {
                (cmd.reads, cmd.reads_from) = (r.1, r.2);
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
    }

    fn parse_seq_inner(&mut self, term: u8) -> Result<(), String> {
        if self.depth > MAX_DEPTH {
            return Err("command nesting is too deep".into());
        }
        let serial = self.next_serial();
        let mut cur = Current { cmd: Command::default(), serial };
        let mut pipe = 0usize;
        let mut skip_next = 0; // words to ignore after for/select (the loop variable)
        let mut is_case = false;
        let mut after_time = AfterTime::No;
        let mut coproc = Coproc::No;
        let nest_floor = self.nest; // a closing word with nothing open in this frame closes nothing
                                    // where the pipeline's member being read began in the list, for each compound command open in this frame
        let mut starts = vec![self.out.len()];

        macro_rules! finish {
            ($sep:expr) => {{
                let open = self.nest - nest_floor;
                starts.resize(open + 1, self.out.len());
                self.finish(&mut cur, &mut pipe, $sep, starts[open]);
                starts[open] = self.out.len();
                skip_next = 0;
                is_case = false;
                after_time = AfterTime::No;
                coproc = Coproc::No;
            }};
        }
        let at_start = |c: &Command| c.words.is_empty() && c.assigns.is_empty();

        loop {
            // blanks and line continuations
            while !self.eof() {
                let c = self.peek();
                if c == b' ' || c == b'\t' || c == b'\r' {
                    self.pos += 1;
                } else if c == b'\\' && self.peek_at(1) == b'\n' {
                    self.pos += 2;
                } else {
                    break;
                }
            }
            if self.eof() {
                self.finish(&mut cur, &mut pipe, 0, 0);
                if term != 0 {
                    return Err("unterminated '(' in command".into());
                }
                return Ok(());
            }
            let c = self.peek();
            match c {
                b'#' => {
                    while !self.eof() && self.peek() != b'\n' {
                        self.pos += 1;
                    }
                }
                b'\n' => {
                    self.pos += 1;
                    // "a |\n b" is still one pipeline
                    if !(at_start(&cur.cmd) && pipe != 0 && cur.cmd.redirects.is_empty()) {
                        finish!(0);
                    }
                    self.read_heredocs()?;
                }
                b';' => {
                    self.pos += 1;
                    while self.peek() == b';' || self.peek() == b'&' {
                        self.pos += 1;
                    }
                    finish!(0);
                }
                b'&' => {
                    if self.peek_at(1) == b'>' {
                        // &> and &>>
                        self.pos += 1;
                        self.read_redirect(&mut cur, "&")?;
                        continue;
                    }
                    self.pos += 1;
                    if self.peek() == b'&' {
                        self.pos += 1;
                        finish!(b'&');
                    } else {
                        finish!(0);
                    }
                }
                b'|' => {
                    self.pos += 1;
                    if self.peek() == b'|' {
                        self.pos += 1;
                        finish!(0);
                    } else {
                        if self.peek() == b'&' {
                            self.pos += 1;
                        }
                        finish!(b'|');
                    }
                }
                b')' => {
                    self.pos += 1;
                    finish!(0);
                    if term == b')' {
                        return Ok(());
                    }
                    // A stray ')' (a case pattern terminator) just ends a command.
                }
                b'(' => {
                    if coproc == Coproc::Named {
                        // "coproc NAME ( ... )": NAME names the coprocess, it is not a program
                        cur.cmd.words.clear();
                        coproc = Coproc::No;
                    }
                    if cur.cmd.words.len() == 1 && cur.cmd.assigns.is_empty() && self.peek_at(1) == b')' && !cur.cmd.words[0].dynamic() {
                        // name() function definition
                        self.pos += 2;
                        let w = cur.cmd.words.remove(0);
                        cur.cmd.func_name = w.text;
                        finish!(0);
                        continue;
                    }
                    self.pos += 1;
                    self.subshell()?;
                }
                b'<' | b'>' if self.peek_at(1) != b'(' => {
                    self.read_redirect(&mut cur, "")?;
                }
                _ => {
                    // "2>file" style descriptor prefix
                    if c.is_ascii_digit() {
                        let mut j = self.pos;
                        while j < self.src.len() && self.src[j].is_ascii_digit() {
                            j += 1;
                        }
                        if j < self.src.len()
                            && (self.src[j] == b'<' || self.src[j] == b'>')
                            && (j + 1 >= self.src.len() || self.src[j + 1] != b'(')
                        {
                            self.pos = j;
                            continue;
                        }
                    }
                    let w = self.read_word()?;
                    if skip_next > 0 {
                        skip_next -= 1;
                        cur.cmd.loop_var = w.text;
                        continue;
                    }
                    if coproc == Coproc::Named {
                        // "coproc NAME compound-command": the word after `coproc` named the coprocess, and the compound
                        // command's first word is read as the start of a command (bash takes NAME only before one)
                        if !w.quoted && compound_opener(&w.text) {
                            cur.cmd.words.clear();
                        }
                        coproc = Coproc::No;
                    }
                    if at_start(&cur.cmd) && after_time != AfterTime::No {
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
                    if at_start(&cur.cmd) && !w.quoted && reserved(&w.text) {
                        coproc = Coproc::No;
                        self.shared.compound |= w.text != b"time";
                        match w.text.as_slice() {
                            b"time" => after_time = AfterTime::Time,
                            b"coproc" => coproc = Coproc::Word,
                            b"{" | b"if" | b"while" | b"until" => {
                                self.nest += 1;
                                starts.resize(self.nest - nest_floor + 1, self.out.len());
                            }
                            b"}" | b"fi" | b"done" | b"esac" if self.nest > nest_floor => self.nest -= 1,
                            _ => {}
                        }
                        continue;
                    }
                    if coproc == Coproc::Word {
                        let name = at_start(&cur.cmd) && !is_assign(&w) && !(!w.quoted && compound_opener(&w.text));
                        coproc = if name { Coproc::Named } else { Coproc::No };
                    }
                    if at_start(&cur.cmd) && !w.quoted {
                        self.shared.compound |= matches!(w.text.as_slice(), b"for" | b"select" | b"case" | b"function" | b"[[");
                        match w.text.as_slice() {
                            b"for" | b"select" => {
                                skip_next = 1;
                                cur.cmd.data = true;
                                self.nest += 1;
                                starts.resize(self.nest - nest_floor + 1, self.out.len());
                                continue;
                            }
                            b"case" => {
                                self.shared.case_in_sub |= self.subs > 0;
                                cur.cmd.data = true;
                                is_case = true;
                                self.nest += 1;
                                starts.resize(self.nest - nest_floor + 1, self.out.len());
                                continue;
                            }
                            b"function" => {
                                // "function name": the next word names it
                                let nw = self.read_word_if_any()?;
                                cur.cmd.func_name = nw.text;
                                finish!(0);
                                if self.peek() == b'(' && self.peek_at(1) == b')' {
                                    self.pos += 2;
                                }
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if cur.cmd.data && !w.quoted && w.text == b"in" {
                        if is_case {
                            finish!(0);
                        }
                        continue;
                    }
                    if !cur.cmd.data && cur.cmd.words.is_empty() && is_assign(&w) {
                        cur.cmd.assigns.push(w);
                        continue;
                    }
                    cur.cmd.words.push(w);
                }
            }
        }
    }

    fn read_word_if_any(&mut self) -> Result<Word, String> {
        while !self.eof() && (self.peek() == b' ' || self.peek() == b'\t') {
            self.pos += 1;
        }
        if self.eof() || b";&|()<>\n".contains(&self.peek()) {
            return Ok(Word::default());
        }
        self.read_word()
    }

    /// read_word reads one word starting at the current position.
    fn read_word(&mut self) -> Result<Word, String> {
        // a word inside a substitution of this one keeps its own list
        let outer = std::mem::take(&mut self.vars);
        let mut b: Vec<u8> = Vec::new();
        let mut w = Word::default();
        while !self.eof() {
            let c = self.peek();
            if (c == b'<' || c == b'>') && self.peek_at(1) == b'(' {
                self.proc_sub()?;
                b.push(DYN);
                w.proc_sub = true;
                continue;
            }
            if is_meta(c) {
                break;
            }
            match c {
                b'\\' => {
                    if self.peek_at(1) == b'\n' {
                        self.pos += 2;
                        continue;
                    }
                    w.quoted = true;
                    if self.pos + 1 < self.src.len() {
                        let size = rune_len(&self.src[self.pos + 1..]);
                        b.extend_from_slice(&self.src[self.pos + 1..self.pos + 1 + size]);
                        self.pos += 1 + size;
                    } else {
                        self.pos += 1;
                    }
                }
                b'\'' => {
                    w.quoted = true;
                    let Some(end) = self.src[self.pos + 1..].iter().position(|&x| x == b'\'') else {
                        return Err("unterminated single quote".into());
                    };
                    b.extend_from_slice(&self.src[self.pos + 1..self.pos + 1 + end]);
                    self.pos += end + 2;
                }
                b'"' => {
                    w.quoted = true;
                    self.pos += 1;
                    self.read_double(&mut b)?;
                }
                b'`' => {
                    self.backtick()?;
                    b.push(DYN);
                }
                b'$' => {
                    self.read_dollar(&mut b, &mut w, false)?;
                }
                // glob characters stay visible; callers decide
                _ => {
                    b.push(c);
                    self.pos += 1;
                }
            }
        }
        w.text = b;
        w.vars = std::mem::replace(&mut self.vars, outer);
        Ok(w)
    }

    /// read_dollar handles $ outside of single quotes. `in_double`: inside double quotes or a here-document's body, where a
    /// `${...}` reads quotes its own way.
    fn read_dollar(&mut self, b: &mut Vec<u8>, w: &mut Word, in_double: bool) -> Result<(), String> {
        let next = self.peek_at(1);
        match next {
            b'\'' => {
                // $'...' ANSI-C quoting
                w.quoted = true;
                self.pos += 2;
                loop {
                    if self.eof() {
                        return Err("unterminated $'...' quote".into());
                    }
                    let c = self.peek();
                    if c == b'\'' {
                        self.pos += 1;
                        return Ok(());
                    }
                    if c == b'\\' {
                        self.pos += 1;
                        self.ansi_escape(b);
                        continue;
                    }
                    b.push(c);
                    self.pos += 1;
                }
            }
            b'"' => {
                w.quoted = true;
                self.pos += 2;
                return self.read_double(b);
            }
            b'(' => {
                self.pos += 2;
                self.substitution()?;
                b.push(DYN);
                return Ok(());
            }
            b'{' => {
                self.pos += 2;
                self.brace_command();
                let start = self.pos;
                self.skip_brace_param(in_double)?;
                self.vars.push((b.len(), self.src[start..self.pos - 1].to_vec()));
                b.push(DYN);
                return Ok(());
            }
            c if c == b'_' || c.is_ascii_alphabetic() => {
                self.pos += 1;
                let start = self.pos;
                while !self.eof() {
                    let c = self.peek();
                    if c == b'_' || c.is_ascii_alphanumeric() {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                self.vars.push((b.len(), self.src[start..self.pos].to_vec()));
                b.push(DYN);
                return Ok(());
            }
            c if c.is_ascii_digit() || b"@*#?-$!".contains(&c) => {
                self.pos += 2;
                b.push(DYN);
                return Ok(());
            }
            _ => {}
        }
        b.push(b'$');
        self.pos += 1;
        Ok(())
    }

    /// ansi_escape decodes one backslash escape inside $'...'. The backslash is consumed.
    fn ansi_escape(&mut self, b: &mut Vec<u8>) {
        if self.eof() {
            return;
        }
        let c = self.peek();
        self.pos += 1;
        match c {
            b'n' => b.push(b'\n'),
            b't' => b.push(b'\t'),
            b'r' => b.push(b'\r'),
            b'a' => b.push(7),
            b'b' => b.push(8),
            b'e' | b'E' => b.push(27),
            b'f' => b.push(12),
            b'v' => b.push(11),
            b'x' | b'u' | b'U' => {
                let max = match c {
                    b'x' => 2,
                    b'u' => 4,
                    _ => 8,
                };
                let (mut n, mut digits) = (0u64, 0);
                while digits < max && !self.eof() {
                    let Some(d) = hex_val(self.peek()) else { break };
                    n = n * 16 + d;
                    digits += 1;
                    self.pos += 1;
                }
                if c == b'x' {
                    b.push(n as u8);
                } else {
                    // Go's rune(n) is n's low 32 bits as a signed value; WriteRune writes U+FFFD for anything that is not a
                    // valid character (negative, a surrogate, above U+10FFFF)
                    let r = char::from_u32(n as u32).unwrap_or('\u{FFFD}');
                    let mut tmp = [0u8; 4];
                    b.extend_from_slice(r.encode_utf8(&mut tmp).as_bytes());
                }
            }
            b'0'..=b'7' => {
                let mut n = u32::from(c - b'0');
                let mut i = 0;
                while i < 2 && !self.eof() && (b'0'..=b'7').contains(&self.peek()) {
                    n = n * 8 + u32::from(self.peek() - b'0');
                    self.pos += 1;
                    i += 1;
                }
                b.push(n as u8);
            }
            _ => b.push(c),
        }
    }

    /// read_double reads the inside of "..." (the opening quote is consumed) and consumes the closing quote.
    fn read_double(&mut self, b: &mut Vec<u8>) -> Result<(), String> {
        loop {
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
                    let n = self.peek_at(1);
                    if n == b'\n' {
                        self.pos += 2;
                    } else if n == b'$' || n == b'`' || n == b'"' || n == b'\\' {
                        b.push(n);
                        self.pos += 2;
                    } else {
                        b.push(b'\\');
                        self.pos += 1;
                    }
                }
                b'`' => {
                    self.backtick()?;
                    b.push(DYN);
                }
                b'$' => {
                    let next = self.peek_at(1);
                    if next == b'\'' || next == b'"' {
                        // not special inside double quotes
                        b.push(b'$');
                        self.pos += 1;
                        continue;
                    }
                    let mut w = Word::default();
                    self.read_dollar(b, &mut w, true)?;
                }
                _ => {
                    b.push(c);
                    self.pos += 1;
                }
            }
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
        let known = self.vars.len();
        let r = self.skip_brace_param_inner(in_double);
        // what a quoted string inside it holds is no part of the word
        self.vars.truncate(known);
        self.braces -= 1;
        r
    }

    /// brace_command notes a `${ command; }` or `${| command; }`, which bash 5.3 runs in the shell itself: after
    /// `${`, a blank, a newline or a `|` starts a command list, not a parameter name. Its end is a `}` where a
    /// command may start, which this skipping reader does not find, so [`parse`] refuses the line.
    fn brace_command(&mut self) {
        let mut at = self.pos;
        while self.src[at.min(self.src.len())..].starts_with(b"\\\n") {
            at += 2;
        }
        if let Some(b' ' | b'\t' | b'\n' | b'|') = self.src.get(at) {
            self.shared.brace_command = true;
        }
    }

    fn skip_brace_param_inner(&mut self, in_double: bool) -> Result<(), String> {
        let mut depth = 1;
        let mut sink = Vec::new();
        while !self.eof() {
            let c = self.peek();
            match c {
                b'\\' => {
                    self.pos += 2;
                    continue;
                }
                b'$' if self.peek_at(1) == b'(' => {
                    self.pos += 2;
                    self.substitution()?;
                    continue;
                }
                b'$' if self.peek_at(1) == b'{' => {
                    depth += 1;
                    self.pos += 2;
                    self.brace_command();
                    continue;
                }
                b'$' if self.peek_at(1) == b'\'' && !in_double => {
                    // $'...': a backslash escapes the next character, a quote too
                    self.pos += 2;
                    loop {
                        match self.peek() {
                            _ if self.eof() => return Err("unterminated $'...' quote".into()),
                            b'\'' => break,
                            b'\\' => self.pos += 2,
                            _ => self.pos += 1,
                        }
                    }
                    self.pos += 1;
                    continue;
                }
                b'`' => {
                    self.backtick()?;
                    continue;
                }
                b'<' | b'>' if self.peek_at(1) == b'(' && !in_double => {
                    // bash runs a process substitution in the word of an unquoted expansion
                    self.proc_sub()?;
                    continue;
                }
                b'"' => {
                    self.pos += 1;
                    self.read_double(&mut sink)?;
                    sink.clear();
                    continue;
                }
                b'\'' => {
                    let Some(len) = self.src[self.pos + 1..].iter().position(|&x| x == b'\'') else {
                        return Err("unterminated single quote in ${...}".into());
                    };
                    let inside = &self.src[self.pos + 1..self.pos + 1 + len];
                    if in_double && inside.iter().any(|x| b"{}$`\"\\".contains(x)) {
                        return Err("a single quote inside a double-quoted ${...} is read differently by bash and sh".into());
                    }
                    self.pos += len + 2;
                    continue;
                }
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        self.pos += 1;
                        return Ok(());
                    }
                }
                _ => {}
            }
            self.pos += 1;
        }
        Err("unterminated ${...}".into())
    }

    /// backtick parses `...` (the opening backtick is at pos).
    fn backtick(&mut self) -> Result<(), String> {
        self.pos += 1;
        let mut inner = Vec::new();
        loop {
            if self.eof() {
                return Err("unterminated backtick substitution".into());
            }
            let c = self.peek();
            if c == b'\\' && self.pos + 1 < self.src.len() {
                let n = self.src[self.pos + 1];
                if n == b'`' || n == b'\\' || n == b'$' {
                    inner.push(n);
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
        self.sub(&inner)
    }

    /// sub parses text as its own script, adding its commands to the output.
    fn sub(&mut self, text: &[u8]) -> Result<(), String> {
        if self.depth >= MAX_DEPTH {
            return Err("command nesting is too deep".into());
        }
        let mut q = Parser {
            src: text,
            pos: 0,
            out: &mut *self.out,
            shared: &mut *self.shared,
            depth: self.depth,
            braces: self.braces,
            subs: self.subs,
            nest: self.nest + 1,
            reads: self.reads.last().copied().into_iter().collect(),
            reads_floor: 0,
            link: None,
            here: Vec::new(),
            stash: Vec::new(),
            vars: Vec::new(),
        };
        // Go's sub-parser collects into its own list and appends it only on success; an error discards the whole parse, so
        // appending as it goes is the same
        let start = q.out.len();
        let r = q.parse_seq(0);
        self.mark_subshell(start);
        r
    }

    /// proc_sub parses <(...) or >(...).
    fn proc_sub(&mut self) -> Result<(), String> {
        self.pos += 2;
        self.substitution()
    }

    /// read_redirect reads a redirection operator and its target. prefix "&" means the leading '&' of &> or &>> was already
    /// consumed.
    fn read_redirect(&mut self, cur: &mut Current, prefix: &str) -> Result<(), String> {
        let mut op = prefix.to_owned();
        let c = self.peek();
        self.pos += 1;
        op.push(c as char);
        let n = self.peek();
        if c == b'>' && (n == b'>' || n == b'|') {
            op.push(n as char);
            self.pos += 1;
        } else if n == b'&' && (c == b'>' && prefix.is_empty() || c == b'<') {
            op.push('&');
            self.pos += 1;
        } else if c == b'<' && n == b'>' {
            op.push('>');
            self.pos += 1;
        } else if c == b'<' && n == b'<' {
            op.push('<');
            self.pos += 1;
            if self.peek() == b'<' {
                op.push('<');
                self.pos += 1;
            } else if self.peek() == b'-' {
                op.push('-');
                self.pos += 1;
            }
        }
        while !self.eof() && (self.peek() == b' ' || self.peek() == b'\t') {
            self.pos += 1;
        }
        if self.eof() || b";&|()\n".contains(&self.peek()) && self.peek() != b'&' {
            return Err(format!("redirection {op} has no target"));
        }
        let target = self.read_word()?;
        if op == "<<" || op == "<<-" {
            self.here.push(Pending {
                cmd: Target::Current(cur.serial),
                delim: target.text.clone(),
                strip: op == "<<-",
                raw: target.quoted,
            });
        }
        cur.cmd.redirects.push(Redirect { op, target });
        Ok(())
    }

    /// read_heredocs consumes the bodies of pending here-documents, which start on the line after the operator. For an
    /// unquoted delimiter the shell expands substitutions in the body, so those are parsed as commands too.
    fn read_heredocs(&mut self) -> Result<(), String> {
        let here = std::mem::take(&mut self.here);
        for h in here {
            let mut body = Vec::new();
            while !self.eof() {
                let rest = &self.src[self.pos..];
                let line = match rest.iter().position(|&x| x == b'\n') {
                    None => {
                        self.pos = self.src.len();
                        rest
                    }
                    Some(end) => {
                        self.pos += end + 1;
                        &rest[..end]
                    }
                };
                let mut cmp = line.strip_suffix(b"\r").unwrap_or(line);
                if h.strip {
                    while let Some(r) = cmp.strip_prefix(b"\t") {
                        cmp = r;
                    }
                }
                if cmp == h.delim.as_slice() {
                    break;
                }
                body.extend_from_slice(line);
                body.push(b'\n');
            }
            match h.cmd {
                Target::Out(i) => self.out[i].heredocs.push(body.clone()),
                // a command of an outer frame, still being read: its bodies join it when it is finished
                Target::Current(s) => self.stash.push((s, body.clone())),
            }
            if !h.raw {
                self.expansions_in(&body)?;
            }
        }
        Ok(())
    }

    /// expansions_in parses the substitutions inside text that the shell would expand.
    fn expansions_in(&mut self, text: &[u8]) -> Result<(), String> {
        let mut q = Parser {
            src: text,
            pos: 0,
            out: &mut *self.out,
            shared: &mut *self.shared,
            depth: self.depth,
            braces: self.braces,
            subs: self.subs,
            nest: self.nest,
            reads: self.reads.last().copied().into_iter().collect(),
            reads_floor: 0,
            link: None,
            here: Vec::new(),
            stash: Vec::new(),
            vars: Vec::new(),
        };
        let mut sink = Vec::new();
        while !q.eof() {
            match q.peek() {
                b'\\' => q.pos += 2,
                b'`' => q.backtick()?,
                b'$' => {
                    if q.peek_at(1) == b'(' || q.peek_at(1) == b'{' {
                        let mut w = Word::default();
                        q.read_dollar(&mut sink, &mut w, true)?;
                    } else {
                        q.pos += 1;
                    }
                }
                _ => q.pos += 1,
            }
        }
        Ok(())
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

fn hex_val(c: u8) -> Option<u64> {
    (c as char).to_digit(16).map(u64::from)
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
        // a process substitution runs inside an unquoted expansion, and is text inside a quoted one
        assert_eq!(words("echo ${x:-<(a)} ${x:->(b; c)} d"), ["a", "b", "c", "echo ? ? d"]);
        assert_eq!(words("echo \"${x:-<(a)}\" b"), ["echo ? b"]);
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
        ] {
            assert_eq!(parse(src.as_bytes()), why, "{src}");
        }
        assert_eq!(words("echo ${x} ${x:- a} ${x:-|} '${ a; }' \\${ a\ncat <<'E'\n${ a; }\nE"), ["echo ? ? ? ${ a; } ${ a", "cat"]);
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
        assert_eq!(after("case x in fi) a && b;; esac; c && d"), [Unknown, Unknown, Unknown, Unknown, Unknown]);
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
        // closing words with nothing open, and words that only look like them
        assert_eq!(reads("a | b }; c | d fi; e"), [0, 1, 0, 3, 0]);
        assert_eq!(reads("}; a | { b; }; }; c"), [0, 1, 0]);
    }

    /// A run-time part that is a parameter keeps how it is written, at its place in the word it is in; a loop keeps the
    /// variable it sets.
    #[test]
    fn the_variables_of_a_word() {
        let vars = |src: &str| -> Vec<Vec<(usize, String)>> {
            let list = parse(src.as_bytes()).unwrap();
            list.iter()
                .flat_map(|c| &c.words)
                .map(|w| w.vars.iter().map(|(i, v)| (*i, String::from_utf8_lossy(v).into_owned())).collect())
                .collect()
        };
        let v = |i: usize, name: &str| (i, name.to_owned());
        assert_eq!(vars("cat a$x/\"${HOME}\"b '$y'"), [vec![], vec![v(1, "x"), v(3, "HOME")], vec![]]);
        assert_eq!(vars("cat ${x:-\"$HOME/y\"}$z"), [vec![], vec![v(0, "x:-\"$HOME/y\""), v(1, "z")]]);
        // a word inside a substitution has its own; what is no name is not kept
        assert_eq!(vars("a $(b $c)$d$1$@"), [vec![], vec![v(0, "c")], vec![], vec![v(1, "d")]]);
        let list = parse(b"for f in a $b; do c; done").unwrap();
        assert_eq!((list[0].data, &list[0].loop_var[..], list[0].words[1].vars.len()), (true, &b"f"[..], 1));
        assert!(list[1].loop_var.is_empty());
    }
}
