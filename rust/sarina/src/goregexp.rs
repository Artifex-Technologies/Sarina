//! Go's `regexp` syntax with Go's meaning, on Rust's regex crate (begun as Heimdall's port, `rust/heimdall/src/rules.rs`,
//! where the decision is written down: Go's `\b \w \d \s` are ASCII-only and Rust's are Unicode-aware, so they are
//! written out as Go's ASCII classes; `(?i)` folds case with Unicode's simple folding in both).
//!
//! `translate` reads a pattern the way Go's `regexp/syntax` parser does in Perl mode (what `regexp.Compile` uses) and
//! writes one the regex crate reads with that meaning. The two syntaxes share their operators (`| * + ? . ^ $ ( )`,
//! counted repetition, the flags i, m, s and U, leftmost-first matching in time linear in the text), so those pass
//! through; what Go reads differently is written out:
//!
//! - **Escapes.** `\d \w \s` and their negations are Go's ASCII sets (`\s` is `[\t\n\f\r ]`, without the vertical tab),
//!   `\b` and `\B` the ASCII word boundary. `\x41`, `\x{10FFFF}`, octal `\101` (`\0` to `\777`), `\a \f \n \r \t \v` and
//!   an escaped ASCII character that is no letter or digit are that character. `\Q...\E` is its text, character for
//!   character. `\A` and `\z` are the text's ends.
//! - **Classes** are parsed here and written again with every character as its code point, so nothing in one is read by
//!   the regex crate's own class syntax (nested brackets, `&&`, `--`, `~~`). Go's rules hold: `]` first is itself, `-`
//!   is itself where no range can be, `[` is itself, `[[:alpha:]]` and `[[:^alpha:]]` are the fourteen ASCII sets, and
//!   `\d \D \s \S \w \W \pL` may stand in a class (never as an end of a range).
//! - **Unicode classes**: `\pL`, `\p{Greek}`, `\PN`, `\p{^Lu}`: a general category (by its short name or its long one,
//!   `Letter`), a script by its name, `Any`, `ASCII`, `Assigned`; names are compared as Go 1.25 and later compare them
//!   (case, spaces, `_` and `-` do not count). A property that is neither (`Alphabetic`) is refused, as in Go.
//! - **Groups.** `(?P<name>...)` and `(?<name>...)` are capturing groups, counted as in Go; their names are not kept
//!   (Go takes names the regex crate refuses: a digit first, a name used twice), and nothing here asks for a group by
//!   name. Flags are Go's four, with the last word on a flag winning (`(?i-i)`).
//! - **A `{` that opens no repetition** (`fn main() {`, `a{,3}`, `a{02}`) is the character, as in Go.
//!
//! Refused, each with a reason the caller can act on, because Go refuses it or because no pattern of the regex crate
//! has the meaning: `\C` (one byte; Go's parser refuses it too), a backreference (`\1`), lookahead and lookbehind,
//! `(?x)` and other flags, `\Z \G \K \h \R \X \e \cA \N \u0041` (escapes of other dialects, which the regex crate would
//! read with a meaning of its own or not at all), a POSIX class that is none (`[[:foo:]]`), a class as an end of a
//! range (`[a-\d]`), a range written backwards, a Unicode class that is no category or script (a script's four-letter
//! code, `Grek`, is none in Go), a repetition of a repetition (`a**`, `a{2}{3}`, `a*??`), a count over 1,000.
//!
//! Where the two still differ, on purpose or by the tables they carry; none of it reads a pattern Go accepts with
//! another meaning:
//! - Go accepts flags that stand before a repetition (`a(?i)*`), and what writes nothing (`\Q\E`, `(?)`) between two
//!   repetitions (`a*\Q\E?`, the repetition of the repetition); both are refused here.
//! - Go lets groups nest 1,000 deep; the regex crate 250.
//! - Go also refuses counts that multiply to more than 1,000 through groups (`((a{100}){10}){2}`); here such a pattern
//!   is read, as long as what it compiles to is within the bound.
//! - The regex crate carries Unicode 16 and Go 1.27 Unicode 17: a code point assigned since is in no category but `Cn`
//!   here, and a script new in Unicode 17 is refused by name.
//! - A surrogate (`\x{D800}`), which no text holds, never matches here. Go 1.27 finds U+FFFD with one behind `^` or
//!   `\A` and nothing with one elsewhere.
//! - A pattern of more than 64 KiB, and one that compiles to more than the bound (`\pL{1000}`), is refused here; Go
//!   has bounds of its own, much further out.
//! - The error for a pattern neither reads is in this module's words or the regex crate's, not Go's.

use regex::Regex;

/// Go's `\s`, `\w` and `\d` as the inside of a class.
const SPACE: &str = r"\t\n\x0C\r ";
const WORD: &str = "0-9A-Za-z_";
const DIGIT: &str = "0-9";

/// What can never match: a character class with nothing in it.
const NOTHING: &str = r"[^\x{0}-\x{10FFFF}]";

/// Translates a pattern in Go's syntax to one Rust's regex reads with Go's meaning (see the module comment). A
/// construct that would be read with another meaning is refused by name, never passed on. The work is one pass over the
/// pattern and the result is at most a small multiple of its length.
pub fn translate(go: &str) -> Result<String, String> {
    let mut out = String::with_capacity(go.len() + 16);
    let mut t = go;
    // no `:]` is left in the pattern: looked for once, so that a pattern of many `[:` is still read in one pass
    let mut no_posix_end = false;
    // a repetition was the last thing read: Go refuses another one on it (`a**`, `a{2}*`, `a*??`)
    let mut repeated = false;
    while let Some(c) = t.chars().next() {
        let written = out.len();
        let after_repeat = std::mem::take(&mut repeated);
        match c {
            '\\' => t = escape(t, &mut out)?,
            '[' => t = class(t, &mut out, &mut no_posix_end)?,
            '(' if t.starts_with("(?") => t = group(t, &mut out)?,
            '*' | '+' | '?' | '{' => {
                let n = if c == '{' { repeat_len(t)? } else { 1 };
                if n == 0 {
                    // Go reads a brace that opens no repetition as the character; Rust refuses it
                    out.push_str(r"\{");
                    t = &t[1..];
                } else {
                    // the repetition and the ? that makes it lazy
                    let n = n + usize::from(t[n..].starts_with('?'));
                    if after_repeat {
                        return Err(format!(
                            "{} repeats a repetition, which RE2 refuses: put the first one in a group, (?:a*)*",
                            shown(&t[..n], 24)
                        ));
                    }
                    out.push_str(&t[..n]);
                    t = &t[n..];
                    repeated = true;
                }
            }
            '}' | ']' => {
                out.push('\\');
                out.push(c);
                t = &t[1..];
            }
            c => {
                out.push(c);
                t = &t[c.len_utf8()..];
            }
        }
        if out.len() == written {
            // what wrote nothing (`\Q\E`, `(?)`) stands between two repetitions in Go, which then reads the second as
            // a repetition of the first (`a*\Q\E?`); written here they would touch and read as one lazy repetition
            repeated = after_repeat;
        }
    }
    Ok(out)
}

/// A piece of the pattern for an error's text: at most `most` characters, and one that would not stay on the line or
/// would act on a terminal (a control character, a line separator, a character that reorders the line) as its escape.
fn shown(piece: &str, most: usize) -> String {
    let mut s = String::new();
    for c in piece.chars().take(most) {
        if c.is_control() || matches!(c, '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            s.push_str(&format!(r"\x{{{:x}}}", c as u32));
        } else {
            s.push(c);
        }
    }
    s
}

/// Go's largest count in a repetition (`a{1000}`).
const MAX_REPEAT: u32 = 1000;

/// The length of the counted repetition `t` starts with (`{2}`, `{2,}`, `{2,5}`), as Go's `parseRepeat` reads one: a
/// number is `0` or starts with another digit. 0 when it starts with none. A count over Go's 1,000 is refused, as in Go.
fn repeat_len(t: &str) -> Result<usize, String> {
    // the digits' length (0: no number) and whether the number is within Go's limit
    fn number(b: &[u8]) -> (usize, bool) {
        let n = b.iter().take_while(|c| c.is_ascii_digit()).count();
        if n >= 2 && b[0] == b'0' {
            return (0, true);
        }
        let v = b[..n].iter().fold(0u32, |v, d| v.saturating_mul(10).saturating_add(u32::from(d - b'0')));
        (n, v <= MAX_REPEAT)
    }
    let b = t.as_bytes();
    let mut i = 1;
    let (n, mut within) = number(&b[i..]);
    if n == 0 {
        return Ok(0);
    }
    i += n;
    if b.get(i) == Some(&b',') {
        i += 1;
        if b.get(i) != Some(&b'}') {
            let (n, ok) = number(&b[i..]);
            if n == 0 {
                return Ok(0);
            }
            within = within && ok;
            i += n;
        }
    }
    if b.get(i) != Some(&b'}') {
        return Ok(0);
    }
    if !within {
        return Err(format!("{} repeats more than 1000 times, which RE2 refuses", shown(&t[..=i], 24)));
    }
    Ok(i + 1)
}

/// An escape outside a class (`t` starts with the backslash): what it stands for is written to `out`; the rest of the
/// pattern is returned.
fn escape<'a>(t: &'a str, out: &mut String) -> Result<&'a str, String> {
    let Some(e) = t[1..].chars().next() else { return Err("the pattern ends with a lone backslash".into()) };
    let rest = &t[1 + e.len_utf8()..];
    match e {
        'A' | 'z' => {
            out.push('\\');
            out.push(e);
        }
        'b' => out.push_str(r"(?-u:\b)"),
        'B' => out.push_str(r"(?-u:\B)"),
        'C' => return Err(r"\C (one byte) is not supported: a pattern is matched against text, character by character".into()),
        'Q' => {
            let (text, rest) = rest.split_once(r"\E").unwrap_or((rest, ""));
            for c in text.chars() {
                literal(c as u32, out);
            }
            return Ok(rest);
        }
        'E' => return Err(r"\E without a \Q before it".into()),
        'p' | 'P' => return unicode_class(t, out),
        'd' | 'D' | 's' | 'S' | 'w' | 'W' => {
            let (set, negated) = perl_class(e);
            out.push_str(if negated { "[^" } else { "[" });
            out.push_str(set);
            out.push(']');
        }
        _ => {
            let (c, rest) = escaped_char(t)?;
            literal(c, out);
            return Ok(rest);
        }
    }
    Ok(rest)
}

/// Go's Perl classes: the set a letter stands for, and whether it is negated.
fn perl_class(letter: char) -> (&'static str, bool) {
    match letter.to_ascii_lowercase() {
        'd' => (DIGIT, letter == 'D'),
        's' => (SPACE, letter == 'S'),
        _ => (WORD, letter == 'W'),
    }
}

/// Go's `parseEscape`: the one character an escape stands for (`t` starts with the backslash), as a code point (Go
/// takes `\x{D800}`, which no text holds), and the rest of the pattern.
fn escaped_char(t: &str) -> Result<(u32, &str), String> {
    let Some(e) = t[1..].chars().next() else { return Err("the pattern ends with a lone backslash".into()) };
    let rest = &t[1 + e.len_utf8()..];
    let octal = |c: Option<u8>| c.filter(|c| (b'0'..=b'7').contains(c)).map(|c| u32::from(c - b'0'));
    match e {
        '0'..='7' => {
            if e != '0' && octal(rest.bytes().next()).is_none() {
                return Err(format!(r"\{e} is a backreference, which RE2 does not have (the character is \x0{e})"));
            }
            let (mut v, mut n) = (e as u32 - '0' as u32, 0);
            while n < 2 {
                let Some(d) = octal(rest.as_bytes().get(n).copied()) else { break };
                v = v * 8 + d;
                n += 1;
            }
            Ok((v, &rest[n..]))
        }
        'x' => {
            let bad = || r"\x needs two hexadecimal digits (\x41) or a code point in braces (\x{1F600})".to_owned();
            if let Some(braced) = rest.strip_prefix('{') {
                let (hex, after) = braced.split_once('}').ok_or_else(bad)?;
                if hex.is_empty() || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                    return Err(bad());
                }
                let v = u32::from_str_radix(hex.trim_start_matches('0'), 16).unwrap_or(if hex.bytes().all(|c| c == b'0') {
                    0
                } else {
                    u32::MAX
                });
                if v > 0x10_FFFF {
                    let shown: String = hex.chars().take(16).collect();
                    return Err(format!(r"\x{{{shown}}} is past the last code point (10FFFF)"));
                }
                return Ok((v, after));
            }
            let hex = rest.get(..2).filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit())).ok_or_else(bad)?;
            Ok((u32::from_str_radix(hex, 16).map_err(|_| bad())?, &rest[2..]))
        }
        'a' => Ok((7, rest)),
        'f' => Ok((12, rest)),
        'n' => Ok((10, rest)),
        'r' => Ok((13, rest)),
        't' => Ok((9, rest)),
        'v' => Ok((11, rest)),
        e if e.is_ascii() && !e.is_ascii_alphanumeric() => Ok((e as u32, rest)),
        e => Err(match e {
            'Z' => r"\Z is not RE2 (the end of the text is \z)".to_owned(),
            '8' | '9' => format!(r"\{e} is a backreference, which RE2 does not have"),
            'u' | 'U' => format!(r"\{e} is not RE2 (a code point is written \x{{1F600}})"),
            'e' => r"\e is not RE2 (the escape character is \x1b)".to_owned(),
            'h' => r"\h is not RE2 (a blank is [ \t])".to_owned(),
            e => format!(r"the escape \{} is not one RE2 has", shown(e.encode_utf8(&mut [0; 4]), 1)),
        }),
    }
}

/// One character as the regex crate reads it anywhere, in a class too: a letter, a digit or a character past ASCII as
/// itself, anything else by its code point. A surrogate (`\x{D800}`), which no text holds, is what never matches.
fn literal(c: u32, out: &mut String) {
    match char::from_u32(c) {
        None => out.push_str(NOTHING),
        Some(ch) if ch.is_ascii_alphanumeric() || !ch.is_ascii() => out.push(ch),
        Some(_) => out.push_str(&format!(r"\x{{{c:x}}}")),
    }
}

/// A group that starts with `(?` (`t` starts there): a named group or flags, as Go's `parsePerlFlags` reads them.
fn group<'a>(t: &'a str, out: &mut String) -> Result<&'a str, String> {
    if let Some(named) = t.strip_prefix("(?P<").or_else(|| t.strip_prefix("(?<")) {
        if named.starts_with(['=', '!']) {
            return Err("lookbehind is not supported (RE2 has no lookaround)".into());
        }
        let Some((name, rest)) = named.split_once('>') else { return Err("a named group's name is not closed with >".into()) };
        if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return Err("a group's name is made of letters, digits and _".into());
        }
        out.push('(');
        return Ok(rest);
    }
    // each flag's last word, in the order the flags first came
    let mut flags: Vec<(char, bool)> = Vec::new();
    let (mut on, mut said) = (true, false);
    for (i, c) in t[2..].char_indices() {
        match c {
            'i' | 'm' | 's' | 'U' => {
                flags.retain(|(f, _)| *f != c);
                flags.push((c, on));
                said = true;
            }
            '-' if on => {
                on = false;
                said = false;
            }
            ':' | ')' if on || said => {
                let rest = &t[2 + i + 1..];
                if c == ')' && flags.is_empty() {
                    // Go reads `(?)` as nothing at all
                    return Ok(rest);
                }
                let set = |want: bool| flags.iter().filter(|(_, v)| *v == want).map(|(f, _)| *f).collect::<String>();
                let (ons, offs) = (set(true), set(false));
                out.push_str("(?");
                out.push_str(&ons);
                if !offs.is_empty() {
                    out.push('-');
                    out.push_str(&offs);
                }
                out.push(c);
                return Ok(rest);
            }
            _ => {
                return Err(match c {
                    '=' | '!' => "lookahead is not supported (RE2 has no lookaround)".to_owned(),
                    '#' => "a comment group (?#...) is not RE2".to_owned(),
                    'P' | '\'' => {
                        "this group syntax is not RE2 (a named group is (?P<name>...), and there are no backreferences)".to_owned()
                    }
                    _ => {
                        let shown = shown(t, (i + 3).min(12));
                        format!("the group {shown} is not RE2: the flags are i, m, s and U, as (?i) or (?i:...)")
                    }
                })
            }
        }
    }
    Err("a group's flags are not closed".into())
}

/// The fourteen POSIX classes as Go has them (ASCII), each as the inside of a class.
const POSIX: [(&str, &str); 14] = [
    ("alnum", "0-9A-Za-z"),
    ("alpha", "A-Za-z"),
    ("ascii", r"\x00-\x7F"),
    ("blank", r"\t "),
    ("cntrl", r"\x00-\x1F\x7F"),
    ("digit", "0-9"),
    ("graph", "!-~"),
    ("lower", "a-z"),
    ("print", " -~"),
    ("punct", r"!-/:-@\[-`\{-~"),
    ("space", r"\t\n\x0B\x0C\r "),
    ("upper", "A-Z"),
    ("word", "0-9A-Za-z_"),
    ("xdigit", "0-9A-Fa-f"),
];

/// A set inside a class: as it is, or in brackets of its own when negated (the regex crate reads a class in a class).
fn push_set(set: &str, negated: bool, out: &mut String) {
    if negated {
        out.push_str("[^");
        out.push_str(set);
        out.push(']');
    } else {
        out.push_str(set);
    }
}

/// A character class (`t` starts with its `[`), as Go's `parseClass` reads one in Perl mode, written with every
/// character as its code point. `no_posix_end` is the caller's note that the rest of the pattern holds no `:]`.
fn class<'a>(t: &'a str, out: &mut String, no_posix_end: &mut bool) -> Result<&'a str, String> {
    let mut t = &t[1..];
    let negated = t.starts_with('^');
    if negated {
        t = &t[1..];
    }
    let mut body = String::new();
    let mut first = true; // a ] here is itself
    loop {
        let Some(c) = t.chars().next() else { return Err("a character class is not closed with ]".into()) };
        if c == ']' && !first {
            break;
        }
        first = false;
        if t.starts_with("[:") && !*no_posix_end {
            // the `:]` is looked for after the `[:`, as in Go: `[[:]]` is the class of `[` and `:`, then a `]`
            match t[2..].find(":]").map(|i| i + 2) {
                None => *no_posix_end = true,
                Some(end) => {
                    let name = &t[2..end];
                    let (name, not) = name.strip_prefix('^').map_or((name, false), |n| (n, true));
                    let Some((_, set)) = POSIX.iter().find(|(n, _)| *n == name) else {
                        return Err(format!(
                            "{} is no POSIX class (alnum, alpha, ascii, blank, cntrl, digit, graph, lower, print, punct, space, upper, word, xdigit)",
                            shown(&t[..end + 2], 24)
                        ));
                    };
                    push_set(set, not, &mut body);
                    t = &t[end + 2..];
                    continue;
                }
            }
        }
        if c == '\\' {
            match t[1..].chars().next() {
                Some('p' | 'P') => {
                    t = unicode_class(t, &mut body)?;
                    continue;
                }
                Some(e @ ('d' | 'D' | 's' | 'S' | 'w' | 'W')) => {
                    let (set, not) = perl_class(e);
                    push_set(set, not, &mut body);
                    t = &t[2..];
                    continue;
                }
                _ => {}
            }
        }
        let (lo, rest) = class_char(t)?;
        t = rest;
        let mut hi = lo;
        // [a-] is a and -, so a range needs something after the - that is not the ]
        if t.len() > 1 && t.starts_with('-') && !t[1..].starts_with(']') {
            let (h, rest) = class_char(&t[1..])?;
            if h < lo {
                return Err("a range in a character class is written backwards (the lower character comes first)".into());
            }
            hi = h;
            t = rest;
        }
        push_range(lo, hi, &mut body);
    }
    if body.is_empty() {
        // only surrogates were named: nothing a text holds
        out.push_str(if negated { r"[\x{0}-\x{10FFFF}]" } else { NOTHING });
    } else {
        out.push_str(if negated { "[^" } else { "[" });
        out.push_str(&body);
        out.push(']');
    }
    Ok(&t[1..])
}

/// Go's `parseClassChar`: one character of a class, written as itself or as an escape.
fn class_char(t: &str) -> Result<(u32, &str), String> {
    let Some(c) = t.chars().next() else { return Err("a character class is not closed with ]".into()) };
    if c != '\\' {
        return Ok((c as u32, &t[c.len_utf8()..]));
    }
    match t[1..].chars().next() {
        Some(e @ ('d' | 'D' | 's' | 'S' | 'w' | 'W' | 'p' | 'P')) => {
            Err(format!(r"\{e} is a set and cannot be the end of a range (write the - first or last in the class)"))
        }
        Some(e @ ('b' | 'B' | 'A' | 'z' | 'Q' | 'E' | 'C')) => Err(format!(r"\{e} has no meaning in a character class")),
        _ => escaped_char(t),
    }
}

/// The range lo-hi in a class, by code points. Surrogates, which no text holds, are left out.
fn push_range(lo: u32, hi: u32, out: &mut String) {
    const SURROGATES: std::ops::RangeInclusive<u32> = 0xD800..=0xDFFF;
    let lo = if SURROGATES.contains(&lo) { 0xE000 } else { lo };
    let hi = if SURROGATES.contains(&hi) { 0xD7FF } else { hi };
    if lo > hi {
        return;
    }
    out.push_str(&format!(r"\x{{{lo:x}}}"));
    if hi > lo {
        out.push_str(&format!(r"-\x{{{hi:x}}}"));
    }
}

/// The general categories by the names Unicode gives them (PropertyValueAliases.txt, as Go's `unicode.Categories` and
/// `unicode.CategoryAliases` hold them), lower case without `_`: the short name the regex crate is given.
#[rustfmt::skip]
const CATEGORIES: [(&str, &str); 80] = [
    ("c", "C"), ("other", "C"), ("cc", "Cc"), ("control", "Cc"), ("cntrl", "Cc"), ("cf", "Cf"), ("format", "Cf"),
    ("cn", "Cn"), ("unassigned", "Cn"), ("co", "Co"), ("privateuse", "Co"), ("cs", "Cs"), ("surrogate", "Cs"),
    ("l", "L"), ("letter", "L"), ("lc", "LC"), ("casedletter", "LC"), ("ll", "Ll"), ("lowercaseletter", "Ll"),
    ("lm", "Lm"), ("modifierletter", "Lm"), ("lo", "Lo"), ("otherletter", "Lo"), ("lt", "Lt"),
    ("titlecaseletter", "Lt"), ("lu", "Lu"), ("uppercaseletter", "Lu"),
    ("m", "M"), ("mark", "M"), ("combiningmark", "M"), ("mc", "Mc"), ("spacingmark", "Mc"), ("me", "Me"),
    ("enclosingmark", "Me"), ("mn", "Mn"), ("nonspacingmark", "Mn"),
    ("n", "N"), ("number", "N"), ("nd", "Nd"), ("decimalnumber", "Nd"), ("digit", "Nd"), ("nl", "Nl"),
    ("letternumber", "Nl"), ("no", "No"), ("othernumber", "No"),
    ("p", "P"), ("punctuation", "P"), ("punct", "P"), ("pc", "Pc"), ("connectorpunctuation", "Pc"), ("pd", "Pd"),
    ("dashpunctuation", "Pd"), ("pe", "Pe"), ("closepunctuation", "Pe"), ("pf", "Pf"), ("finalpunctuation", "Pf"),
    ("pi", "Pi"), ("initialpunctuation", "Pi"), ("po", "Po"), ("otherpunctuation", "Po"), ("ps", "Ps"),
    ("openpunctuation", "Ps"),
    ("s", "S"), ("symbol", "S"), ("sc", "Sc"), ("currencysymbol", "Sc"), ("sk", "Sk"), ("modifiersymbol", "Sk"),
    ("sm", "Sm"), ("mathsymbol", "Sm"), ("so", "So"), ("othersymbol", "So"),
    ("z", "Z"), ("separator", "Z"), ("zl", "Zl"), ("lineseparator", "Zl"), ("zp", "Zp"), ("paragraphseparator", "Zp"),
    ("zs", "Zs"), ("spaceseparator", "Zs"),
];

/// The scripts by their names (Scripts.txt), lower case without `_`, in order: those of Go 1.27's `unicode.Scripts`
/// (Unicode 17) that the regex crate's tables (Unicode 16) have. The four that are new in Unicode 17 are not here
/// (Beria_Erfe, Sidetic, Tai_Yo, Tolong_Siki).
#[rustfmt::skip]
const SCRIPTS: [&str; 170] = [
    "adlam", "ahom", "anatolianhieroglyphs", "arabic", "armenian", "avestan", "balinese", "bamum", "bassavah", "batak",
    "bengali", "bhaiksuki", "bopomofo", "brahmi", "braille", "buginese", "buhid", "canadianaboriginal", "carian",
    "caucasianalbanian", "chakma", "cham", "cherokee", "chorasmian", "common", "coptic", "cuneiform", "cypriot",
    "cyprominoan", "cyrillic", "deseret", "devanagari", "divesakuru", "dogra", "duployan", "egyptianhieroglyphs",
    "elbasan", "elymaic", "ethiopic", "garay", "georgian", "glagolitic", "gothic", "grantha", "greek", "gujarati",
    "gunjalagondi", "gurmukhi", "gurungkhema", "han", "hangul", "hanifirohingya", "hanunoo", "hatran", "hebrew",
    "hiragana", "imperialaramaic", "inherited", "inscriptionalpahlavi", "inscriptionalparthian", "javanese", "kaithi",
    "kannada", "katakana", "kawi", "kayahli", "kharoshthi", "khitansmallscript", "khmer", "khojki", "khudawadi",
    "kiratrai", "lao", "latin", "lepcha", "limbu", "lineara", "linearb", "lisu", "lycian", "lydian", "mahajani",
    "makasar", "malayalam", "mandaic", "manichaean", "marchen", "masaramgondi", "medefaidrin", "meeteimayek",
    "mendekikakui", "meroiticcursive", "meroitichieroglyphs", "miao", "modi", "mongolian", "mro", "multani", "myanmar",
    "nabataean", "nagmundari", "nandinagari", "newa", "newtailue", "nko", "nushu", "nyiakengpuachuehmong", "ogham",
    "olchiki", "oldhungarian", "olditalic", "oldnortharabian", "oldpermic", "oldpersian", "oldsogdian",
    "oldsoutharabian", "oldturkic", "olduyghur", "olonal", "oriya", "osage", "osmanya", "pahawhhmong", "palmyrene",
    "paucinhau", "phagspa", "phoenician", "psalterpahlavi", "rejang", "runic", "samaritan", "saurashtra", "sharada",
    "shavian", "siddham", "signwriting", "sinhala", "sogdian", "sorasompeng", "soyombo", "sundanese", "sunuwar",
    "sylotinagri", "syriac", "tagalog", "tagbanwa", "taile", "taitham", "taiviet", "takri", "tamil", "tangsa", "tangut",
    "telugu", "thaana", "thai", "tibetan", "tifinagh", "tirhuta", "todhri", "toto", "tulutigalari", "ugaritic", "vai",
    "vithkuqi", "wancho", "warangciti", "yezidi", "yi", "zanabazarsquare",
];

/// A Unicode class (`t` starts with `\p` or `\P`), written for the regex crate: a general category as `\p{gc=L}`, a
/// script as `\p{sc=Greek}`, so that a name is never read as a property Go does not have. Valid in and out of a class.
fn unicode_class<'a>(t: &'a str, out: &mut String) -> Result<&'a str, String> {
    let mut negated = t.as_bytes()[1] == b'P';
    let after = &t[2..];
    let (name, rest) = match after.strip_prefix('{') {
        Some(braced) => braced.split_once('}').ok_or_else(|| r"a Unicode class is not closed: \p{Greek}".to_owned())?,
        None => {
            let c = after.chars().next().ok_or_else(|| r"\p needs a class: \pL or \p{Greek}".to_owned())?;
            after.split_at(c.len_utf8())
        }
    };
    let name = match name.strip_prefix('^') {
        Some(n) => {
            negated = !negated;
            n
        }
        None => name,
    };
    let unknown = || {
        let shown = shown(name, 32);
        format!(r"\p{{{shown}}} is no Unicode general category (L, Lu, Nd, Letter, ...) or script (Greek, Han, ...) the tables here have")
    };
    if name.is_empty() || name.len() > 64 || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'_' | b'-')) {
        return Err(unknown());
    }
    // Go 1.25 and later: case, spaces, _ and - do not count
    let key: String = name.bytes().filter(u8::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase() as char).collect();
    let class = match key.as_str() {
        "any" => "Any".to_owned(),
        "ascii" => "ASCII".to_owned(),
        "assigned" => "Assigned".to_owned(),
        // surrogates: nothing a text holds
        "cs" | "surrogate" => {
            out.push_str(if negated { r"[\x{0}-\x{10FFFF}]" } else { NOTHING });
            return Ok(rest);
        }
        _ => match CATEGORIES.iter().find(|(n, _)| *n == key) {
            Some((_, short)) => format!("gc={short}"),
            // a script by its name, as in Go; the regex crate would take its four-letter code too (`Grek`)
            None if SCRIPTS.binary_search(&key.as_str()).is_ok() => format!("sc={key}"),
            None => return Err(unknown()),
        },
    };
    out.push_str(if negated { r"\P{" } else { r"\p{" });
    out.push_str(&class);
    out.push('}');
    Ok(rest)
}

/// The longest pattern `compile` reads, in bytes. The regex crate's parser takes some 350 bytes of memory for each byte
/// of a pattern before the bound on the compiled size is met (350 MB and three seconds for a megabyte of `a?`); the
/// longest pattern of the port's own is under 2,000 bytes.
const MAX_PATTERN: usize = 64 << 10;

/// Compiles a Go-syntax pattern with Go's meaning. The pattern's length, the compiled program and its lazy automaton
/// are bounded, so a pattern cannot take memory without end; a pattern that does not compile is refused with one line
/// that says why.
pub fn compile(go: &str) -> Result<Regex, String> {
    if go.len() > MAX_PATTERN {
        return Err(format!("the pattern is too long ({} bytes, over {MAX_PATTERN}); write a smaller pattern", go.len()));
    }
    let rust = translate(go)?;
    regex::RegexBuilder::new(&rust).size_limit(4 << 20).dfa_size_limit(1 << 20).build().map_err(|e| match e {
        // the crate's text shows the translated pattern with a marker under it; its last line says what is wrong
        regex::Error::Syntax(text) => {
            let why = text.lines().rev().find_map(|l| l.strip_prefix("error: ")).unwrap_or("it is not a regular expression");
            format!("does not compile: {why}")
        }
        regex::Error::CompiledTooBig(limit) => {
            format!("does not compile: it is too big (over {limit} bytes compiled); write a smaller pattern")
        }
        e => format!("does not compile: {e}"),
    })
}

#[cfg(test)]
mod tests {
    use super::{compile, translate};

    /// A pattern, and texts with what Go finds in each first (`FindStringIndex`: the match's start and end in bytes,
    /// None for no match). Every expectation here is the answer of Go 1.27.4's `regexp` to that pattern and text
    /// (docs/RUST_PORT.md, "grep_search's patterns", says how they were taken), never one worked out by hand.
    type Finds = (&'static str, &'static [(&'static str, Option<(usize, usize)>)]);

    #[rustfmt::skip]
    const GO_FINDS: &[Finds] = &[
        // POSIX classes, also negated, several in one class, under (?i); what looks like one and is none
        (r"[[:space:]]+fn", &[("\tfn main() {", Some((0, 3))), ("x \t\u{b}fn", Some((1, 6))), ("fn", None)]),
        (r"[[:alpha:]]+", &[("h\u{e9}llo w\u{f6}rld", Some((0, 1))), ("123", None)]),
        (r"[[:^alpha:]]+", &[("ab1 \u{e9}2cd", Some((2, 7))), ("abc", None)]),
        (r"[^[:space:]]+", &[(" \ta\u{a0}b\n", Some((2, 6)))]),
        (r"[[:digit:][:upper:]]+", &[("abC9D\u{e9}", Some((2, 5)))]),
        (r"[[:^digit:][:^upper:]]+", &[("12", Some((0, 2)))]),
        (r"[[:alnum:]]+", &[("-aZ09\u{e9}-", Some((1, 5)))]),
        (r"[[:ascii:]]+", &[("\u{e9}~\u{0}\u{7f}\u{fc}", Some((2, 5)))]),
        (r"[[:blank:]]+", &[("a \t\nb", Some((1, 3)))]),
        (r"[[:cntrl:]]+", &[("a\u{0}\u{1f}\u{7f}\u{80}b", Some((1, 4)))]),
        (r"[[:graph:]]+", &[(" !~ a", Some((1, 3)))]),
        (r"[[:lower:]]+", &[("ABcd\u{e9}E", Some((2, 4)))]),
        (r"[[:print:]]+", &[("\ta ~\u{7f}", Some((1, 4)))]),
        (r"[[:punct:]]+", &[("a!/:@[`{~b", Some((1, 9))), ("a\u{a7}b", None)]),
        (r"[[:upper:]]+", &[("abCD\u{c9}e", Some((2, 4)))]),
        (r"[[:word:]]+", &[("-na\u{ef}ve_x9-", Some((1, 3)))]),
        (r"[[:xdigit:]]+", &[("xx09afAFgG", Some((2, 8)))]),
        (r"(?i)[[:upper:]]+", &[("abc\u{17f}\u{212a}-", Some((0, 8)))]),
        (r"[[:alpha:]-z]+", &[("1a-Z2", Some((1, 4)))]),
        (r"[[:alpha]+", &[("x:[lahp]", Some((1, 7)))]),
        (r"[[=a=]]", &[("=]", Some((0, 2))), ("a]", Some((0, 2))), ("a", None)]),
        (r"[:alpha:]+", &[("xx:hpla:", Some((2, 8)))]),
        // named groups, in both spellings, with names the regex crate would refuse
        (r"(?P<year>\d{4})-(?P<month>\d{2})", &[("on 2026-12-09", Some((3, 10)))]),
        (r"(?<n>a)(?<n>b)", &[("xab", Some((1, 3)))]),
        (r"(?P<1>x)+", &[("axxb", Some((1, 3)))]),
        // characters by number: hexadecimal and octal
        (r"\x41", &[("aA", Some((1, 2)))]),
        (r"\x1b\[", &[("a\u{1b}[31m", Some((1, 3)))]),
        (r"\x{1F600}", &[("a\u{1f600}", Some((1, 5)))]),
        (r"\x{10FFFF}", &[("\u{10ffff}", Some((0, 4)))]),
        (r"\x{e9}+", &[("\u{e9}\u{e9}\u{c9}", Some((0, 4)))]),
        (r"\101", &[("aA", Some((1, 2)))]),
        (r"\0", &[("a\u{0}", Some((1, 2)))]),
        (r"\12", &[("a\nb", Some((1, 2)))]),
        (r"\1012", &[("A2", Some((0, 2))), ("A", None)]),
        (r"\141+", &[("baa", Some((1, 3)))]),
        (r"[\x41-\x5A]+", &[("abCDe", Some((2, 4)))]),
        (r"[\101-\132\x{e9}]+", &[("abCD\u{e9}e", Some((2, 6)))]),
        (r"\x{D800}", &[("a\u{fffd}", None)]),
        (r"[a\x{D800}-\x{DFFF}]", &[("\u{fffd}a", Some((3, 4)))]),
        // \Q...\E: the text itself, to \E or the pattern's end
        (r"\Qa.b\E+", &[("axb a.bbb", Some((4, 9)))]),
        (r"\Q[x]", &[("x[x]", Some((1, 4)))]),
        (r"(?i)\Qa*b\E", &[("AB A*B", Some((3, 6)))]),
        (r"a\Q\E*", &[("baaa", Some((0, 0)))]),
        (r"\Q*\E{2}", &[("a*** ", Some((1, 3)))]),
        (r"\Qa\\Eb", &[("xa\\b", Some((1, 4)))]),
        (r"x\Q{2}\E", &[("xx x{2}", Some((3, 7)))]),
        // Unicode classes: categories by short and long name, scripts, negations, loose names, in a class
        (r"\pL+", &[("12h\u{e9}llo w\u{f6}rld", Some((2, 8)))]),
        (r"\p{Greek}+", &[("abc \u{3b1}\u{3b2}\u{3b3} def", Some((4, 10)))]),
        (r"\PN+", &[("12ab\u{663}", Some((2, 4)))]),
        (r"\pN+", &[("ab12\u{663}x", Some((2, 6)))]),
        (r"\p{^Lu}+", &[("ABcdE", Some((2, 4)))]),
        (r"\P{^Lu}+", &[("abCDe", Some((2, 4)))]),
        (r"\p{Lu}\p{Ll}+", &[("the \u{c4}rger", Some((4, 10)))]),
        (r"\p{Letter}+", &[("1\u{e9}2", Some((1, 3)))]),
        (r"\p{ lu }+", &[("abCD", Some((2, 4)))]),
        (r"\p{greek}", &[("a\u{3b1}", Some((1, 3)))]),
        (r"\p{Lowercase_Letter}+", &[("ABcdE", Some((2, 4)))]),
        (r"\pZ+", &[("a \u{a0}\u{2028}b", Some((1, 7)))]),
        (r"\p{Any}+", &[("a\n\u{10ffff}", Some((0, 6)))]),
        (r"\p{ASCII}+", &[("\u{e9}abc\u{e9}", Some((2, 5)))]),
        (r"\p{Assigned}+", &[("\u{10ffff}a1", Some((4, 6)))]),
        (r"\p{Cn}", &[("a\u{10ffff}", Some((1, 5)))]),
        (r"\p{LC}+", &[("1aB\u{1c5}\u{6f22}", Some((1, 5)))]),
        (r"\p{Han}+", &[("kanji \u{6f22}\u{5b57} ok", Some((6, 12)))]),
        (r"\p{Latin}+", &[("\u{3b1}\u{3b2} abc", Some((5, 8)))]),
        (r"\p{Nd}+", &[("x\u{663}4", Some((1, 4)))]),
        (r"\p{digit}+", &[("x\u{663}4", Some((1, 4)))]),
        (r"\p{punct}+", &[("a.,!b", Some((1, 4)))]),
        (r"\p{Cs}", &[("a\u{fffd}", None)]),
        (r"\P{Cs}", &[("a", Some((0, 1)))]),
        (r"[\pL\d]+", &[("-\u{e9}9a-", Some((1, 5)))]),
        (r"[^\PL]+", &[("12ab3", Some((2, 4)))]),
        (r"[\p{^L}]+", &[("ab12c", Some((2, 4)))]),
        (r"[\p{Greek}\p{Han}]+", &[("a\u{3b1}\u{6f22}b", Some((1, 6)))]),
        (r"(?i)\p{Lu}+", &[("1abC2", Some((1, 4)))]),
        (r"(?i)\P{Lu}+", &[("ab12c", Some((2, 4)))]),
        // the Perl classes in a class, also negated and before a -
        (r"[\S\d]+", &[(" a1\u{e9} ", Some((1, 5)))]),
        (r"[^\S]+", &[("a \t\u{b}b", Some((1, 3)))]),
        (r"[\D]+", &[("12ab\u{663}3", Some((2, 6)))]),
        (r"[\W_]+", &[("ab_-\u{e9} c", Some((2, 7)))]),
        (r"[\w-.]+", &[("<a-b.c_d>", Some((1, 8)))]),
        (r"[\d-z]+", &[("a1-z9y", Some((1, 5)))]),
        (r"[\s\S]+", &[("a\nb", Some((0, 3)))]),
        (r"[^\d\s]+", &[("1 ab\u{663} 2", Some((2, 6)))]),
        // the flags: i, s, m, U, set and cleared, for a group or to the group's end
        (r"(?i)k+", &[("xkK\u{212a}", Some((1, 6)))]),
        ("(?i)stra\u{df}e", &[("STRASSE", None), ("STRA\u{1e9e}E", Some((0, 8)))]),
        ("(?i)\u{3c3}+", &[("\u{3a3}\u{3c3}\u{3c2}", Some((0, 6)))]),
        (r"(?s)a.b", &[("a\nb", Some((0, 3)))]),
        (r"a.b", &[("a\nb", None), ("a\rb", Some((0, 3)))]),
        (r"(?m)^b$", &[("a\nb\nc", Some((2, 3)))]),
        (r"^b$", &[("a\nb\nc", None), ("b", Some((0, 1)))]),
        (r"(?U)a+", &[("aaa", Some((0, 1)))]),
        (r"(?U)a+?", &[("aaa", Some((0, 3)))]),
        (r"(?U)<.+>", &[("<a><b>", Some((0, 3)))]),
        (r"(?i-i)A", &[("aA", Some((1, 2)))]),
        (r"(?i:a)B", &[("ab AB", Some((3, 5)))]),
        (r"(?im-s:^a.)", &[("x\nA\n\nAb", Some((5, 7)))]),
        (r"(?)a", &[("ba", Some((1, 2)))]),
        (r"x(?i)y(?-i)z", &[("xYZ xYz", Some((4, 7)))]),
        (r"(?i)[k-l]+", &[("K\u{212a}Lx", Some((0, 5)))]),
        (r"(?i)[^k]", &[("kK\u{212a}x", Some((5, 6)))]),
        // the ends of the text and of a line, and the ASCII word boundary
        (r"\Aab", &[("ab", Some((0, 2))), ("xab", None)]),
        (r"ab\z", &[("ab\n", None), ("xab", Some((1, 3)))]),
        (r"ab$", &[("ab\n", None), ("ab", Some((0, 2)))]),
        (r"(?m)ab$", &[("ab\nc", Some((0, 2)))]),
        (r"(?m)^", &[("\n\n", Some((0, 0)))]),
        (r"(?m)a$", &[("a\r\nb", None)]),
        (r"\b\w+\b", &[("h\u{e9}llo", Some((0, 1)))]),
        ("\\b\u{e9}", &[("\u{e9}", None), ("a\u{e9}", Some((1, 3)))]),
        ("\\B\u{e9}", &[("\u{e9}", Some((0, 2))), ("a\u{e9}", None)]),
        (r"a\B", &[("a\u{e9}", None), ("a1", Some((0, 1)))]),
        (r"\B", &[("\u{e9}", Some((0, 0))), ("a", None)]),
        (r"\b", &[("\u{e9}", None), (" a", Some((1, 1)))]),
        // Go's meaning where the regex crate's own differs: ASCII digits, word characters and space; no vertical tab in \s
        (r"\d+", &[("\u{663}4", Some((2, 3)))]),
        (r"\D+", &[("4\u{663}x5", Some((1, 4)))]),
        (r"\w+", &[("na\u{ef}ve", Some((0, 2)))]),
        (r"\W+", &[("a\u{ef}-b", Some((1, 4)))]),
        (r"\s+", &[("a\u{b}\u{a0}\u{2028} \t\r\n\u{c}b", Some((7, 12)))]),
        (r"\S+", &[(" \u{b}\u{a0} ", Some((1, 4)))]),
        (r"[\s]+", &[("\u{b} \u{b}", Some((1, 2)))]),
        (r"\v", &[("a\u{b}", Some((1, 2)))]),
        (r".+", &[("a\r\nb", Some((0, 2)))]),
        (r"[^a]+", &[("a\n\nb", Some((1, 4)))]),
        (r"\a\f\t\n\r\v", &[("\u{7}\u{c}\t\n\r\u{b}", Some((0, 6)))]),
        // a brace that opens no repetition is the character; a counted repetition is one
        (r"fn main\(\) {", &[("fn main() {", Some((0, 11)))]),
        (r"{", &[("a{", Some((1, 2)))]),
        (r"a{,3}", &[("aaa a{,3}", Some((4, 9)))]),
        (r"a{02}", &[("aa a{02}", Some((3, 8)))]),
        (r"a{2", &[("aa a{2", Some((3, 6)))]),
        (r"a{x}", &[("a{x}", Some((0, 4)))]),
        (r"a{2}", &[("a aaa", Some((2, 4)))]),
        (r"a{2,}", &[("a aaaa", Some((2, 6)))]),
        (r"x{2,3}?", &[("xxxx", Some((0, 2)))]),
        (r"a{0}b", &[("aab", Some((2, 3)))]),
        (r"}+", &[("a}}", Some((1, 3)))]),
        (r"\{2\}", &[("{2}", Some((0, 3)))]),
        // characters that only mean something to one of the two
        (r"[]a]+", &[("b]a]", Some((1, 4)))]),
        (r"[^]a]+", &[("]ab]", Some((2, 3)))]),
        (r"[a-]+", &[("b-a-", Some((1, 4)))]),
        (r"[-a]+", &[("b-a-", Some((1, 4)))]),
        (r"[a&&b]+", &[("xa&b", Some((1, 4)))]),
        (r"[a~~b]+", &[("x~a", Some((1, 3)))]),
        (r"[a||b]+", &[("x|a", Some((1, 3)))]),
        (r"[[a]]", &[("[]", Some((0, 2))), ("a]", Some((0, 2))), ("a", None)]),
        (r"[^[a]]", &[("[]x]", Some((2, 4)))]),
        (r"[a\]b]+", &[("x]ab", Some((1, 4)))]),
        (r"[\[\]]+", &[("a[]", Some((1, 3)))]),
        (r"[\^a]+", &[("b^a", Some((1, 3)))]),
        (r"[a^]+", &[("b^a", Some((1, 3)))]),
        (r"[\-a]+", &[("b-a", Some((1, 3)))]),
        (r"[+--]+", &[("*+,-.", Some((1, 4)))]),
        (r#"\_\ \<\>\/\-\""#, &[("_ <>/-\"", Some((0, 7)))]),
        (r"a]", &[("a]", Some((0, 2)))]),
        (r"#\s*x", &[("# x", Some((0, 3)))]),
        (r"a&&b", &[("a&&b", Some((0, 4)))]),
        (r"\x{D7FF}", &[("\u{d7ff}", Some((0, 3)))]),
        // a `[:` with no `:]` after it is two characters of the class
        (r"[[:]]", &[("[]", Some((0, 2))), (":]", Some((0, 2))), ("a]", None), ("a", None)]),
        (r"[[:]+", &[("a:[b", Some((1, 3)))]),
        (r"[a[:]b]", &[("[b]", Some((0, 3))), (":b]", Some((0, 3))), ("x", None)]),
        // a repetition, lazy with a ?, and what stands between a character and its repetition without writing anything
        (r"a*?", &[("aaa", Some((0, 0)))]),
        (r"a+?", &[("aaa", Some((0, 1)))]),
        (r"a??", &[("a", Some((0, 0)))]),
        (r"a{2}?", &[("aaa", Some((0, 2)))]),
        (r"a{2,}?b", &[("aaab", Some((0, 4)))]),
        (r"a{0,1000}?b", &[("aab", Some((0, 3)))]),
        (r"a\Q\E?", &[("ba", Some((0, 0)))]),
        (r"x(?)*", &[("yxx", Some((0, 0)))]),
        (r"a*\Q\Eb+", &[("aabb", Some((0, 4)))]),
        // scripts by their names, loosely written, also those of four letters
        (r"\p{old_italic}", &[("a\u{10300}", Some((1, 5)))]),
        (r"\p{OLD ITALIC}+", &[("a\u{10300}\u{10301}", Some((1, 9)))]),
        (r"\p{Thai}+", &[("ab\u{e01}\u{e02}", Some((2, 8)))]),
        (r"\p{Common}+", &[("a1 .b", Some((1, 4)))]),
        (r"\p{Inherited}", &[("e\u{301}", Some((1, 3)))]),
        (r"\P{Cham}", &[("a", Some((0, 1)))]),
        (r"[\p{Kawi}\p{Toto}a]+", &[("ba", Some((1, 2)))]),
    ];

    #[test]
    fn each_construct_finds_what_go_finds() {
        let mut texts = 0;
        for (pattern, cases) in GO_FINDS {
            let re = compile(pattern).unwrap_or_else(|e| panic!("{pattern:?} is refused: {e}"));
            for (text, want) in *cases {
                let got = re.find(text).map(|m| (m.start(), m.end()));
                assert_eq!(got, *want, "{pattern:?} on {text:?} (read as {:?})", translate(pattern));
                texts += 1;
            }
        }
        assert_eq!((GO_FINDS.len(), texts), (175, 201), "a case was lost");
        // the largest count Go takes
        let re = compile("a{1000}").unwrap();
        assert_eq!((re.is_match(&"a".repeat(1000)), re.is_match(&"a".repeat(999))), (true, false));
    }

    /// What Go refuses and is refused here: escapes and groups of other dialects, which the regex crate would read with
    /// a meaning of its own (`\Z`, `\h`, `\u0041`, `(?x)`, `\p{Alphabetic}`, `[[:foo:]]` as a class of five characters) or
    /// refuse in its own many lines. Each reason is one line the model can act on.
    #[test]
    fn what_go_refuses_is_refused_with_a_reason() {
        const REFUSED: &[(&str, &str)] = &[
            (r"\C", "one byte"),
            (r"a\Cb", "one byte"),
            (r"\1", "backreference"),
            (r"(a)\1", "backreference"),
            (r"\8", "backreference"),
            (r"(?=a)", "lookahead"),
            (r"(?!a)", "lookahead"),
            (r"(?<=a)b", "lookbehind"),
            (r"(?<!a)b", "lookbehind"),
            (r"(?x)a", "the flags are i, m, s and U"),
            (r"(?#c)a", "comment"),
            (r"(?P=n)", "no backreferences"),
            (r"(?'n'a)", "(?P<name>...)"),
            (r"(?P<a-b>x)", "letters, digits and _"),
            (r"(?P<>x)", "letters, digits and _"),
            (r"(?<n", "not closed"),
            (r"(?i", "not closed"),
            (r"(?i-)", "the flags are"),
            (r"(?--i)a", "the flags are"),
            (r"\Z", r"\z"),
            (r"\G", "not one RE2 has"),
            (r"\K", "not one RE2 has"),
            (r"\h", r"[ \t]"),
            (r"\R", "not one RE2 has"),
            (r"\X", "not one RE2 has"),
            (r"\e", r"\x1b"),
            (r"\cA", "not one RE2 has"),
            (r"\N", "not one RE2 has"),
            (r"\u0041", r"\x{1F600}"),
            (r"\U00000041", r"\x{1F600}"),
            (r"\o{101}", "not one RE2 has"),
            ("\\\u{e9}", "not one RE2 has"),
            (r"\E", r"without a \Q"),
            (r"\Q\\E\E", r"without a \Q"),
            (r"\x4", "two hexadecimal digits"),
            (r"\xg1", "two hexadecimal digits"),
            (r"\x{}", "two hexadecimal digits"),
            (r"\x{110000}", "past the last code point"),
            (r"\x{41", "two hexadecimal digits"),
            (r"[[:foo:]]", "[:foo:] is no POSIX class"),
            (r"[[:ALPHA:]]", "is no POSIX class"),
            (r"[[:x]y:]]", "is no POSIX class"),
            (r"[a-\d]", "cannot be the end of a range"),
            (r"[+-\w]", "cannot be the end of a range"),
            (r"[a-\pL]", "cannot be the end of a range"),
            (r"[a-[:alpha:]]", "backwards"),
            (r"[z-a]", "backwards"),
            (r"[a--b]", "backwards"),
            (r"[\b]", "no meaning in a character class"),
            (r"[\A]", "no meaning in a character class"),
            (r"[\z]", "no meaning in a character class"),
            (r"[\Q]", "no meaning in a character class"),
            (r"[\C]", "no meaning in a character class"),
            ("[\\\u{e9}]", "not one RE2 has"),
            (r"[a", "not closed with ]"),
            (r"[]", "not closed with ]"),
            (r"[^]", "not closed with ]"),
            (r"[a\]", "not closed with ]"),
            (r"\p{Alphabetic}", "no Unicode general category"),
            (r"\p{White_Space}", "no Unicode general category"),
            (r"\p{gc=L}", "no Unicode general category"),
            (r"\p{sc=Greek}", "no Unicode general category"),
            (r"\p{Script=Greek}", "no Unicode general category"),
            (r"\p{L&}", "no Unicode general category"),
            (r"\p{Zzzz}", "no Unicode general category"),
            (r"\p{}", "no Unicode general category"),
            (r"\p{Greek", "not closed"),
            (r"\p", "needs a class"),
            ("\\p\u{e9}", "no Unicode general category"),
            (r"[\p{Nope}]", r"\p{Nope} is no Unicode general category"),
            ("a\\", "lone backslash"),
            // a repetition of a repetition, which the regex crate would read as one, and a count over Go's 1,000
            ("a**", "* repeats a repetition"),
            ("a{2}{3}", "{3} repeats a repetition"),
            ("a*??", "? repeats a repetition"),
            ("a+*", "* repeats a repetition"),
            ("a*+", "+ repeats a repetition"),
            ("a{2}*", "* repeats a repetition"),
            ("a?{2}", "{2} repeats a repetition"),
            ("(a*)?*?", "*? repeats a repetition"),
            ("a{1001}", "{1001} repeats more than 1000 times"),
            ("a{2,1001}", "{2,1001} repeats more than 1000 times"),
            ("a{1001,}", "{1001,} repeats more than 1000 times"),
            ("a{99999999999999999999}", "repeats more than 1000 times"),
            ("{1001}", "repeats more than 1000 times"),
            // a script's four-letter code and other names the regex crate knows a script by
            (r"\p{Grek}", "no Unicode general category"),
            (r"\p{Latn}", "no Unicode general category"),
            (r"\p{Zyyy}", "no Unicode general category"),
            (r"\p{Qaai}", "no Unicode general category"),
            (r"\p{Hrkt}", "no Unicode general category"),
            (r"\p{Katakana_Or_Hiragana}", "no Unicode general category"),
            (r"\p{Unknown}", "no Unicode general category"),
            (r"[\p{Hani}]", "no Unicode general category"),
            // what could not stay on one line, or would act on a terminal, is shown as its escape
            ("(?\u{1b}[2J)", r"the group (?\x{1b} is not RE2"),
            ("(?\n)", r"the group (?\x{a} is not RE2"),
            ("[[:\u{202e}:]]", r"[:\x{202e}:] is no POSIX class"),
            ("\\p{\u{7}}", r"\p{\x{7}} is no Unicode general category"),
            ("\\\u{85}", r"the escape \\x{85} is not one RE2 has"),
            ("[[:a\u{2028}\r\n:]]", r"[:a\x{2028}\x{d}\x{a}:] is no POSIX class"),
            // these the regex crate refuses: its reason, on one line, without its picture of the translated pattern
            ("(", "does not compile: unclosed group"),
            ("a)", "does not compile: unopened group"),
            ("*", "does not compile: repetition operator missing expression"),
            ("+a", "does not compile: repetition operator missing expression"),
            ("(*)", "does not compile: repetition operator missing expression"),
            ("a{3,2}", "does not compile: invalid repetition count range"),
            ("{2}", "does not compile: repetition operator missing expression"),
        ];
        for (pattern, why) in REFUSED {
            let e = compile(pattern).err().unwrap_or_else(|| panic!("{pattern:?} is accepted (as {:?})", translate(pattern)));
            assert!(e.contains(why), "{pattern:?}: {e:?} does not say {why:?}");
            assert!(
                !e.contains(|c: char| c.is_control() || ('\u{2028}'..='\u{202e}').contains(&c)) && e.len() < 240,
                "{pattern:?}: not one short line: {e:?}"
            );
        }
    }

    /// Where Go and this module differ on purpose (the module comment): each side of it is held here, so that a change
    /// shows.
    #[test]
    fn the_differences_from_go_that_stay() {
        // Go reads flags before a repetition as nothing; the regex crate refuses them
        assert!(compile("a(?i)*").unwrap_err().starts_with("does not compile: "));
        // Go reads these as the repetition of the repetition (it finds all of "aaa"); written out they would be one lazy
        // repetition, which finds nothing of it, so they are refused
        for go_accepts in [r"a*\Q\E?", "a*(?)?", "a+(?)*", r"a{2}\Q\E\Q\E{2}"] {
            assert!(compile(go_accepts).unwrap_err().contains("repeats a repetition"), "{go_accepts}");
        }
        // Go lets groups nest 1,000 deep, the regex crate 250
        assert!(compile(&format!("{}a{}", "(".repeat(250), ")".repeat(250))).is_ok());
        assert!(compile(&format!("{}a{}", "(".repeat(251), ")".repeat(251))).unwrap_err().starts_with("does not compile: "));
        // Go refuses counts that multiply to more than 1,000 through groups
        assert!(compile("((a{100}){10}){2}").unwrap().is_match(&"a".repeat(2000)));
        // scripts new in Unicode 17, which Go 1.27 has
        assert!(compile(r"\p{Sidetic}").unwrap_err().contains("no Unicode general category"));
        // Go 1.27 finds U+FFFD with `^[\x{D800}]` and nothing with `\x{D800}`; here a surrogate never matches
        assert!(!compile(r"^[\x{D800}]").unwrap().is_match("\u{fffd}"));
    }

    /// The table of scripts is in order (it is searched as such), and each name is one the regex crate's tables have: a
    /// name is passed on only from this table.
    #[test]
    fn the_scripts_are_the_regex_crates_by_name() {
        assert!(super::SCRIPTS.windows(2).all(|w| w[0] < w[1]), "not in order");
        for name in super::SCRIPTS {
            assert!(regex::Regex::new(&format!(r"\p{{sc={name}}}")).is_ok(), "{name}");
            assert_eq!(translate(&format!(r"\p{{{name}}}")), Ok(format!(r"\p{{sc={name}}}")));
            assert!(!super::CATEGORIES.iter().any(|(n, _)| *n == name), "{name} is a category too");
        }
    }

    /// A named group is a group: counted in Go's order, whatever its name.
    #[test]
    fn named_groups_capture_by_number() {
        let re = compile(r"(?P<year>\d{4})-(?<month>\d{2})(?:-(?P<1>\d{2}))?(x)?").unwrap();
        assert_eq!(re.captures_len(), 5);
        let c = re.captures("on 2026-12-09").unwrap();
        assert_eq!((&c[0], &c[1], &c[2], &c[3], c.get(4)), ("2026-12-09", "2026", "12", "09", None));
        // a name used twice is two groups, as in Go
        let c = compile("(?<n>a)(?<n>b)").unwrap().captures("ab").map(|c| (c[1].to_owned(), c[2].to_owned()));
        assert_eq!(c, Some(("a".to_owned(), "b".to_owned())));
    }

    /// What is passed on is never read by the regex crate's own syntax: no set operation, no nested class but the ones
    /// written here, no Unicode-aware Perl class, no word-boundary assertion of its dialect.
    #[test]
    fn the_translation_is_written_out() {
        for (go, rust) in [
            (r"\d\D", "[0-9][^0-9]"),
            (r"\s\S", r"[\t\n\x0C\r ][^\t\n\x0C\r ]"),
            (r"\w\W", "[0-9A-Za-z_][^0-9A-Za-z_]"),
            (r"\b\B\A\z", r"(?-u:\b)(?-u:\B)\A\z"),
            (r"[a&&b~~c-]", r"[\x{61}\x{26}\x{26}\x{62}\x{7e}\x{7e}\x{63}\x{2d}]"),
            (r"[[a]]", r"[\x{5b}\x{61}]\]"),
            (r"[\w-.]", r"[0-9A-Za-z_\x{2d}\x{2e}]"),
            (r"[^\S\d]", r"[^[^\t\n\x0C\r ]0-9]"),
            (r"[[:alpha:][:^digit:]]", "[A-Za-z[^0-9]]"),
            (r"\<\>\.", r"\x{3c}\x{3e}\x{2e}"),
            (r"\pL\p{^greek}[\PN]", r"\p{gc=L}\P{sc=greek}[\P{gc=N}]"),
            (r"\Qa.b\E", r"a\x{2e}b"),
            (r"(?P<n>a)(?<m>b)(?:c)(?i-i:d)(?)", "(a)(b)(?:c)(?-i:d)"),
            (r"a{2}b{c{,3}d}", r"a{2}b\{c\{,3\}d\}"),
            (r"\x41\101\x{e9}\0", "AA\u{e9}\\x{0}"),
        ] {
            assert_eq!(translate(go).as_deref(), Ok(rust), "{go:?}");
            assert!(regex::Regex::new(rust).is_ok(), "{rust:?}");
        }
    }

    /// The bounds: a pattern is read in one pass and grows by a small factor at most; what it compiles to is bounded,
    /// and a pattern over the bound is refused in one line.
    #[test]
    fn the_work_and_the_compiled_size_are_bounded() {
        for unit in ["[[:alpha:]]", r"\Q.\E", r"[\x{10FFFF}-\x{10FFFF}]", "(?i-i)", r"\pL", r"\p{Greek}", r"[^\W\D\S]", "{"] {
            let go = unit.repeat(20_000);
            let rust = translate(&go).unwrap();
            assert!(rust.len() <= go.len() * 8, "{unit:?} grows {} times", rust.len() / go.len());
        }
        // a pattern of many `[:` with no `:]` after them is still one pass (each was once a search to the pattern's end)
        let started = std::time::Instant::now();
        assert!(translate(&format!("[{}x]", "[:".repeat(300_000))).is_ok());
        assert!(translate(&"[[:x]".repeat(200_000)).is_ok());
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
        // deep nesting and an unclosed class end at once
        assert!(compile(&"(".repeat(60_000)).is_err());
        assert!(translate(&format!("[{}", "a-".repeat(500_000))).is_err());
        // a pattern over 64 KiB is not read at all (a megabyte of `a?` took 350 MB in the regex crate's parser)
        let started = std::time::Instant::now();
        for long in ["a?".repeat(1 << 19), "(".repeat(1 << 20), "a".repeat((64 << 10) + 1)] {
            let e = compile(&long).unwrap_err();
            assert!(e.starts_with("the pattern is too long (") && e.len() < 100, "{e}");
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
        assert!(compile(&"a".repeat(64 << 10)).is_ok());
        let e = compile(r"((((\pL{100}){100}){100}){100})").unwrap_err();
        assert!(e.starts_with("does not compile: it is too big") && !e.contains('\n'), "{e}");
        let e = compile(&r"\pL".repeat(20_000)).unwrap_err();
        assert!(e.starts_with("does not compile: it is too big"), "{e}");
    }
}
