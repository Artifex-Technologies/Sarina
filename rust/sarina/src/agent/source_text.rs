//! Not in Go: where a text is a program's source code. There a credential's name with no quote behind it is set to an
//! expression or a type (`token = parser.next_token()`, `password: String`), not to a secret, and hiding it in what a
//! model is sent would leave code it can neither read nor edit. Only what says so counts: the file's name, the name a
//! search or a diff writes before the lines, a fence with the language's name, a compiler's numbered line. Everything
//! else is read as a settings file is, and so is a comment, a text in quotes and a number in code.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use super::code_parts::code_parts;
use crate::goany::Any;
use crate::goregexp;

/// Endings of source files. No shell script: there a value needs no quotes.
const ENDINGS: &str = "rs|py|pyi|js|mjs|cjs|jsx|ts|tsx|go|c|h|cc|cpp|cxx|hpp|java|kt|swift|cs|rb|php|lua|zig|hs|scala|dart|vala|qml|pl";

/// The names a fence has for them, where that is not the ending.
const LANGUAGES: &[&str] =
    &["rust", "python", "python3", "javascript", "typescript", "golang", "c++", "csharp", "c#", "kotlin", "ruby", "haskell", "perl"];

static FILE: LazyLock<Regex> = LazyLock::new(|| goregexp::compile(&format!(r"\.(?:{ENDINGS})$")).expect("source file pattern"));

/// What stands before a line of code: a search's `src/a.rs:12:`, a compiler's `12 |`.
static BEFORE_LINE: LazyLock<Regex> =
    LazyLock::new(|| goregexp::compile(&format!(r"^(?:[^\s:]+\.(?:{ENDINGS})[:\-][0-9]+[:\-]|\s*[0-9]+ \|)")).expect("code line pattern"));

/// The line a diff names the new file on (1), or begins the next file with.
static DIFF: LazyLock<Regex> = LazyLock::new(|| goregexp::compile(r"(?m)^(?:\+\+\+ (\S+)|diff --git .*)").expect("diff pattern"));

/// A number's type (`max_tokens: i64`), the one type with digits in its name.
static NUMBER_TYPE: LazyLock<Regex> =
    LazyLock::new(|| goregexp::compile(r"^(?:[iuf]|int|uint|float)(?:8|16|32|64|128)(?:$|[^A-Za-z0-9_\-])").expect("number type pattern"));

/// What is left of a path in code behind the `:` taken for a setting's (`agent::secrets::Known`): names without a digit.
static PATH_REST: LazyLock<Regex> = LazyLock::new(|| goregexp::compile(r"^:[A-Za-z_]+(?:$|[^A-Za-z0-9_\-])").expect("path pattern"));

/// How far into a line of code a name is looked at, in bytes.
const MAX_LINE: usize = 2000;

/// Whether a path is a source file's.
pub fn is_source(path: &str) -> bool {
    FILE.is_match(path)
}

/// Whether a call's arguments name a source file.
pub fn names_source(args: &BTreeMap<String, Any>) -> bool {
    matches!(args.get("path"), Some(Any::String(p)) if is_source(p))
}

enum Within {
    Code,
    Comment,
    Quotes,
}

/// What the end of `line`, the start of a line of code, is in.
fn within(line: &str) -> Within {
    if line.trim_start().starts_with('*') {
        return Within::Comment;
    }
    let mut quote = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(_), '\\') => drop(chars.next()),
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '#') => return Within::Comment,
            (None, '/') if matches!(chars.peek(), Some('/' | '*')) => return Within::Comment,
            _ => {}
        }
    }
    if quote.is_some() {
        Within::Quotes
    } else {
        Within::Code
    }
}

/// The parts of one text that are source code.
pub struct Source {
    /// whether code counts at all
    counts: bool,
    whole: bool,
    parts: Vec<Range<usize>>,
}

impl Source {
    /// Nothing counts as code: what leaves the computer is hidden whenever it may be a secret.
    pub fn none() -> Source {
        Source { counts: false, whole: false, parts: Vec::new() }
    }

    /// The code in `text`; `whole`: the text is a source file's.
    pub fn of(text: &str, whole: bool) -> Source {
        let mut parts = Vec::new();
        if !whole && (text.contains("```") || text.contains("~~~")) {
            let fenced = |p: &Range<usize>| {
                let info = text[p.clone()].trim_start_matches(['`', '~', ' ', '{', '.']);
                let word = info.split(|c: char| c.is_whitespace() || matches!(c, ',' | '}' | '=')).next().unwrap_or("").to_lowercase();
                LANGUAGES.contains(&word.as_str()) || is_source(&format!(".{word}"))
            };
            let blocks = code_parts(text).into_iter().map(|p| p.whole);
            parts.extend(blocks.filter(|p| text[p.clone()].starts_with("```") || text[p.clone()].starts_with("~~~")).filter(fenced));
        }
        if !whole && text.contains("+++ ") {
            let mut open: Option<usize> = None;
            for c in DIFF.captures_iter(text) {
                let Some(line) = c.get(0) else { continue };
                parts.extend(open.take().map(|from| from..line.start()));
                open = c.get(1).filter(|f| is_source(f.as_str())).map(|_| line.end());
            }
            parts.extend(open.map(|from| from..text.len()));
        }
        Source { counts: true, whole, parts }
    }

    /// Whether the value `found` at `value`, set to the name that starts at `name`, is code and no secret itself.
    pub fn is_code(&self, text: &str, name: usize, value: usize, found: &str) -> bool {
        if !self.counts {
            return false;
        }
        // a compiler's message and a backtrace have it too
        if text[..value].ends_with(':') && PATH_REST.is_match(found) {
            return true;
        }
        // (a line longer than anyone writes is not read from its start for each name in it)
        let from = name.saturating_sub(MAX_LINE);
        let line = match text.as_bytes()[from..name].iter().rposition(|b| *b == b'\n') {
            Some(at) => from + at + 1,
            None if from == 0 => 0,
            None => return false,
        };
        let before = &text[line..name];
        let numbered = BEFORE_LINE.find(before).map_or(0, |m| m.end());
        if !(self.whole || numbered > 0 || self.parts.iter().any(|p| p.contains(&name))) {
            return false;
        }
        if text[..value].ends_with(['"', '\'', '`']) || found.starts_with(|c: char| c.is_ascii_digit()) {
            return false;
        }
        // letters and digits in one word may be a password in a text over several lines
        if found.bytes().any(|b| b.is_ascii_digit())
            && !NUMBER_TYPE.is_match(found)
            && !found.contains(['(', '[', '<', '.', '&', '{'])
            && !found.contains("::")
        {
            return false;
        }
        match within(&before[numbered..]) {
            Within::Code => true,
            Within::Comment => false,
            // only a place to be filled in is code there
            Within::Quotes => found.starts_with(['{', '$', '%', '<']),
        }
    }
}
