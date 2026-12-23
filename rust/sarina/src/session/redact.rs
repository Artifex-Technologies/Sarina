//! Go: `go/session/redact.go`: high-confidence credentials in tool output replaced with `[REDACTED:<kind>]`.
//!
//! Not in Go: what a rule recognised goes whole. Go left the rest of it, and the filter in front of an online model
//! (`tiers/guard.rs`) could not tell any more what that was: a private key without its first line
//! ([`hide_private_keys`]), a token's further parts ([`REST`]), the secret beside an AWS key's id ([`hide_aws_secrets`]).

use crate::goregexp;
use crate::trust::std_base64;
use regex::{Captures, Regex};
use std::sync::LazyLock;

/// A word's start (group 1, which stays): also after a line break or a tab written as an escape, as in JSON text, where
/// the `n` of `\nghp_...` and the token are one word.
pub const START: &str = r"(\\[nrt]|\b)";

/// What follows a token without a gap: a second one, a signed one's further parts, the rest of a password that began
/// like a token.
pub const REST: &str = r"(?:[.~+/=]*[A-Za-z0-9_\-]+)*";

/// The patterns in Go's order, each with its kind (none: the word after "sk-", which may stand anywhere in a word).
const RULES: &[(&str, &str)] = &[
    (r"sk-(ant|proj|or|live|test)-[A-Za-z0-9_\-]{8,}", ""),
    (r"(?:sk|rk|pk)_(?:live|test)_[A-Za-z0-9]{16,}", "stripe"),
    (r"ghp_[A-Za-z0-9]{20,}", "github"),
    (r"(?:AKIA[A-Z0-9]{16,}|ASIA[A-Z0-9]{16}\b)", "aws"),
    (r"xoxb-[A-Za-z0-9\-]{20,}", "slack"),
    (r"AIza[A-Za-z0-9_\-]{35}", "google"),
    (r"eyJ[A-Za-z0-9_\-]{5,}\.eyJ[A-Za-z0-9_\-]{5,}\.[A-Za-z0-9_\-]{5,}", "jwt"),
];

static TOKENS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    let compile = |(p, kind): &(&str, &'static str)| {
        let start = if kind.is_empty() { "" } else { START };
        (goregexp::compile(&format!("{start}{p}{REST}")).expect("redact pattern"), *kind)
    };
    RULES.iter().map(compile).collect()
});

/// Go's `Redact` (applied to tool results only).
pub fn redact(text: &str) -> String {
    redact_counted(text).0
}

/// [`redact`], and how many secrets it took out.
pub fn redact_counted(text: &str) -> (String, usize) {
    // the keys first: a token's pattern among a key's letters would cut the block in two
    let (mut text, mut n) = hide_private_keys(text);
    for (re, kind) in TOKENS.iter() {
        let hide = |c: &Captures| {
            n += 1;
            if kind.is_empty() {
                format!("[REDACTED:{}]", &c[1])
            } else {
                format!("{}[REDACTED:{kind}]", &c[1])
            }
        };
        text = re.replace_all(&text, hide).into_owned();
    }
    let (text, secrets) = hide_aws_secrets(&text);
    (text, n + secrets)
}

/// How far behind an AWS key's id its secret is looked for, in bytes.
const BESIDE: usize = 200;

/// The secret of an AWS key where nothing but its id says what it is: the line `ID,SECRET` of the file the console
/// hands out, `ID:SECRET` in s3fs's password file. Without the id the forty letters could be anything.
fn hide_aws_secrets(text: &str) -> (String, usize) {
    const ID: &str = "[REDACTED:aws]";
    static RUN: LazyLock<Regex> = LazyLock::new(|| goregexp::compile(r"[A-Za-z0-9+/=_\-]+").expect("run pattern"));
    let (mut out, mut at, mut n) = (String::with_capacity(text.len()), 0, 0);
    for (id, _) in text.match_indices(ID) {
        let from = id + ID.len();
        for run in RUN.find_iter(&text[from..]).take_while(|r| r.start() <= BESIDE) {
            if from + run.start() >= at && run.len() == 40 && both_cases(run.as_str()) {
                out.push_str(&text[at..from + run.start()]);
                out.push_str(ID);
                at = from + run.end();
                n += 1;
            }
        }
    }
    out.push_str(&text[at..]);
    (out, n)
}

fn both_cases(run: &str) -> bool {
    run.bytes().any(|b| b.is_ascii_uppercase()) && run.bytes().any(|b| b.is_ascii_lowercase())
}

// ---- private keys -----------------------------------------------------------------------------------------------------

/// What stands for a private key.
const KEY: &str = "[REDACTED:pem]";

/// The start of the note a tool leaves where it cut its output (`[... 5120 characters omitted ...]`).
const CUT: &str = "[...";

/// How far a line of a key may be from the one before, and from the block's first and last line, in bytes. Between them
/// stand an encrypted key's headers, a PGP block's comments, and what a search puts before a line (its file and number).
const REACH: usize = 400;

/// A block's first or last line (1) with its label (2), or a whole PEM file in base64 once more (3), as a kubeconfig has
/// it, or the mark of a key, after which a conversation saved before still holds the key's body.
static BLOCK_LINE: LazyLock<Regex> = LazyLock::new(|| {
    goregexp::compile(r"-----(BEGIN|END) ([A-Za-z0-9][A-Za-z0-9 .\-]{0,60}?)-----|(LS0tLS1CRUdJTi[A-Za-z0-9+/=]*)|\[REDACTED:pem\]")
        .expect("block line pattern")
});

/// What a key's body is made of: a line break, also written as an escape (1, with the PGP header it ends), or a tab, a
/// terminal's colour, a header of an encrypted key, or a run of base64's letters (2), which JSON may write as escapes too.
static PIECE: LazyLock<Regex> = LazyLock::new(|| {
    goregexp::compile(concat!(
        r"((?:\+?(?:Version|Comment):(?: [^\s\\]{0,39}){0,12})?(?:[\r\n]+|\\+[nr]))|",
        r"\\+t|\x1b\[[0-9;]*[mK]|\+?(?:Proc-Type|DEK-Info): [^\s\\]+|",
        r"((?:[A-Za-z0-9+/]|\\+(?:/|u002[bBfF]))+(?:=|\\+u003[dD]){0,2})"
    ))
    .expect("key body pattern")
});

/// What a search writes before a line: the file's name and the line's number.
static NUMBERED: LazyLock<Regex> = LazyLock::new(|| goregexp::compile(r"^[^\r\n\\]*[0-9][:\-] ?").expect("line number pattern"));

/// Behind the last letters of a line: the dots of a cut (1) or the end of the text (2), either of which may cut an escape in
/// two, or the line's end, a quote, a tag, a colour.
static LINE_END: LazyLock<Regex> = LazyLock::new(|| {
    goregexp::compile(r#"^(?:(?:\s|\\+[nrt])*(?:\\+(?:u[0-9a-fA-F]*)?\s*)?(?:(\[?\.\.\.)|($))|[ \t]*[\r\n]|\\|["'`<\x1b])"#)
        .expect("line end pattern")
});

/// Behind letters that are part of a name or a path.
static GOES_ON: LazyLock<Regex> = LazyLock::new(|| goregexp::compile(r"^(?:[:_@]|[.\-][A-Za-z0-9])").expect("name pattern"));

const QUOTES: [char; 3] = ['"', '\'', '`'];

/// Whether the letters look random: capitals, small letters and digits together. One line of a key in some thousands has no
/// digit, but capitals all through it, where a path has a few.
fn is_random(run: &str) -> bool {
    let capitals = run.bytes().filter(u8::is_ascii_uppercase).count();
    both_cases(run) && (run.bytes().any(|b| b.is_ascii_digit()) || (run.len() >= 40 && capitals * 5 >= run.len()))
}

/// Whether a block with this label holds a private key, as OpenSSL, OpenSSH, GnuPG and Nebula write them, or one of
/// OpenVPN's shared keys. A certificate, a public key and a signature are no secret.
fn is_private(label: &str) -> bool {
    let kind = label.strip_suffix(" BLOCK").unwrap_or(label);
    (kind.ends_with("PRIVATE KEY") && !kind.bytes().any(|b| b.is_ascii_lowercase())) || label.starts_with("OpenVPN ")
}

/// What a block line is to a private key.
#[derive(Clone, Copy, PartialEq)]
enum Line {
    First,
    Last,
    /// the mark that stands for a key already
    Mark,
    /// of a block that is no private key
    Other,
}

/// What the block line is, and whether its block is written in hexadecimal digits, as OpenVPN's shared key is.
fn block_line(c: &Captures) -> (Line, bool) {
    if let (Some(end), Some(label)) = (c.get(1), c.get(2)) {
        let line = match is_private(label.as_str()) {
            true if end.as_str() == "BEGIN" => Line::First,
            true => Line::Last,
            false => Line::Other,
        };
        return (line, label.as_str().starts_with("OpenVPN "));
    }
    let Some(coded) = c.get(3) else { return (Line::Mark, false) };
    let coded = coded.as_str().as_bytes();
    let file = std_base64(&coded[..coded.len() / 4 * 4]).unwrap_or_default();
    let file = String::from_utf8_lossy(&file);
    let key = BLOCK_LINE.captures_iter(&file).any(|c| c.get(2).is_some_and(|l| is_private(l.as_str())));
    (if key { Line::First } else { Line::Other }, false)
}

/// Every private key in `text` replaced whole, and how many. A key is its block from the first line to the last. Where the
/// text holds only one of the two (it was cut, or is a part of the file), or they do not belong together, the key is the
/// lines of random letters beside that one ([`key_lines`]): a text that ends inside a key holds nothing of it, and one that
/// only names a key's first line (a manual, source code) keeps everything else. The middle of a key with neither line is
/// not recognised: it could be any base64.
fn hide_private_keys(text: &str) -> (String, usize) {
    let (mut out, mut at, mut n) = (String::with_capacity(text.len()), 0, 0);
    let mut hide = |from: usize, to: usize| {
        out.push_str(&text[at..from]);
        out.push_str(KEY);
        (at, n) = (to, n + 1);
    };
    // the block line before, when a key's body may follow it: where it starts, what it is, whether in hexadecimal digits
    let mut open: Option<(usize, Line, bool)> = None;
    let mut from = 0;
    for next in BLOCK_LINE.captures_iter(text).map(Some).chain([None]) {
        let (start, end) = next.as_ref().and_then(|c| c.get(0)).map_or((text.len(), text.len()), |m| (m.start(), m.end()));
        let (kind, hex) = next.as_ref().map_or((Line::Other, false), block_line);
        if open.is_some() || kind == Line::Last {
            let part = &text[from..start];
            let lines = key_lines(part, open.map(|o| o.1), hex || open.is_some_and(|o| o.2), next.is_none());
            // whether the key's lines that end at `to` go on to what begins at `next`
            let joined = |to: usize, next: usize| next - to <= REACH && !part[to..next].contains(CUT);
            // whether they go on to its last line, which this is
            let near = |to: usize| kind == Line::Last && joined(to, part.len());
            let mut others = &lines[..];
            if let Some((first, line, _)) = open {
                let body = lines[0].1;
                let whole = (body > 0 && near(body)) || (line == Line::First && kind == Line::Last && is_body(part));
                if line == Line::First || body > 0 {
                    hide(first, if whole { end } else { from + body });
                }
                others = if whole { &[] } else { &lines[1..] };
            }
            if kind == Line::Last {
                // a short line may stand alone between the others and the last one: PGP's check sum, a line's `//` or time
                let to = others.iter().rev().fold(part.len(), |next, l| if joined(l.1, next) { l.0 } else { next });
                if to < part.len() {
                    hide(from + to, end);
                }
            }
        }
        open = matches!(kind, Line::First | Line::Mark).then_some((start, kind, hex));
        from = end;
    }
    out.push_str(&text[at..]);
    (out, n)
}

/// Whether what stands between a key's first and last line is its body, however it is written: nothing or a word on a line
/// of its own, as in an example, or 40 letters and more with capitals and digits as often as among random ones. A text that
/// names both lines has words between them, and source code a name behind the first one's quote.
fn is_body(part: &str) -> bool {
    static WORD: LazyLock<Regex> = LazyLock::new(|| {
        goregexp::compile(r"^(?:\.|\\+[nrt]|[\r\n]\s*)*[A-Za-z0-9+/]*(?:\.|\\+[nrt]|[\r\n]\s*)*$").expect("single word pattern")
    });
    let (mut letters, mut small, mut code) = (0, 0, None);
    for run in PIECE.captures_iter(part).filter_map(|c| c.get(2)) {
        code.get_or_insert_with(|| part[..run.start()].matches(QUOTES).count() % 2 == 1);
        // numbers are in tables, times and addresses too
        if !run.as_str().bytes().all(|b| b.is_ascii_digit()) {
            letters += run.len();
            small += run.as_str().bytes().filter(u8::is_ascii_lowercase).count();
        }
    }
    // letters of another alphabet are words
    let words = code == Some(true) || part.contains(CUT) || part.chars().any(|c| !c.is_ascii() && c.is_alphabetic());
    WORD.is_match(part) || (letters >= 40 && small * 5 <= letters * 3 && !words)
}

/// The lines of a key in `text`, the part between two block lines, as groups (start, end) of lines that follow one
/// another. `open` is the block line before it, when that is a key's first line or the mark of one: the first group goes on
/// from there, and is empty when none of the key's lines follow. `over`: nothing comes after `text`.
///
/// A key's line is a run of random letters: 16 at least where it is alone on its line or right behind the key's last one,
/// else 40. A shorter run counts where the key ends or was cut: behind a group, before one (or before the block's last
/// line), and right after the first line where the text ends.
fn key_lines(text: &str, open: Option<Line>, hex: bool, over: bool) -> Vec<(usize, usize)> {
    let mut groups: Vec<(usize, usize)> = open.iter().map(|_| (0, 0)).collect();
    // the short lines before a group: the rest of one that was cut, and the key's last where no other is left
    let mut short: Option<(usize, usize)> = None;
    // whether nothing but separators and numbers came since the key's last line (or the block line), and since the
    // line's start
    let (mut clean, mut fresh) = (open.is_some(), open.is_none());
    let number = |at: usize| NUMBERED.find(&text[at..]).map_or(at, |m| at + m.as_str().find("DEK-Info: ").unwrap_or(m.end()));
    let mut at = if fresh { number(0) } else { 0 };
    while let Some(c) = PIECE.captures_at(text, at) {
        let Some(piece) = c.get(0) else { break };
        at = piece.end();
        if c.get(1).is_some() {
            (fresh, at) = (true, number(at));
        }
        // a small number is a line's, and the signs of a diff and of a comment are letters of base64
        let small = |r: &&str| r.len() < 7 && r.bytes().all(|b| b.is_ascii_digit() || b"+/".contains(&b));
        let Some(run) = c.get(2).map(|r| r.as_str()).filter(|r| !small(r)) else { continue };
        let behind = LINE_END.captures(&text[at..]);
        // a name that is set to the text in quotes behind it (`FOOTER="`)
        let name = run.ends_with('=') && !both_cases(run) && text[at..].trim_start_matches('\\').starts_with(QUOTES);
        let alone = fresh && behind.is_some() && !name;
        let random = is_random(run) && !GOES_ON.is_match(&text[at..]);
        // behind other words, one that begins as all of SSH's public keys do is one
        let long = if clean || alone { run.len() >= 16 } else { run.len() >= 40 && (open.is_none() || !run.starts_with("AAAA")) };
        let digits = run.trim_start_matches('+').as_bytes();
        let line = (random && long) || (hex && digits.len() == 32 && digits.iter().all(u8::is_ascii_hexdigit));
        let first = open == Some(Line::First);
        let follows = |end: usize| piece.start() - end <= REACH && !text[end..piece.start()].contains(CUT) && (clean || end > 0 || first);
        let ends = |body: usize| match &behind {
            Some(_) if body > 0 => clean,
            Some(b) => clean && first && (b.get(1).is_some() || (b.get(2).is_some() && fresh && over)),
            None => false,
        };
        match groups.last_mut().filter(|g| follows(g.1)) {
            Some(g) if line || ends(g.1) => (g.1, short) = (at, None),
            _ if line => groups.push((short.take().map_or(piece.start(), |s| s.0), at)),
            _ => short = alone.then(|| (short.filter(|s| at - s.0 <= 80).map_or(piece.start(), |s| s.0), at)),
        }
        (clean, fresh) = (line, false);
    }
    groups.extend(short);
    groups
}
