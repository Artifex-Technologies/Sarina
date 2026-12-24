//! Not in Go: bash's patterns (`*`, `?`, `[!x]`, `[[:alpha:]]`) held against a name, and its brace expansions, for the guard
//! that compares paths ([`super::access`]). A part that is only known at run time ([`DYN`]) can be anything.

use super::{cat, contains};
use crate::shellparse::DYN;

/// How many forms a command or a word may have (a variable with several values, a brace expansion); with more, the part
/// counts as made at run time.
pub(super) const MAX_FORMS: usize = 16;

/// Whether nothing is known of a text.
pub(super) fn unknown(part: &[u8]) -> bool {
    part.iter().all(|&c| c == DYN)
}

/// Whether a text can come to more than one name.
pub(super) fn wild(part: &[u8]) -> bool {
    part.iter().any(|c| [DYN, b'*', b'?', b'['].contains(c))
}

/// Whether a part of a path, a bash pattern perhaps, can be this name.
pub(super) fn fits(pattern: &[u8], name: &[u8]) -> bool {
    // a pattern shows no hidden name; a run-time part can hold one
    if name.starts_with(b".") && matches!(pattern.first(), Some(b'*' | b'?' | b'[')) {
        return false;
    }
    let (mut i, mut j) = (0, 0);
    let mut star = None;
    loop {
        if matches!(pattern.get(i), Some(&(b'*' | DYN))) {
            i += 1;
            star = Some((i, j));
        } else if j == name.len() {
            return i == pattern.len();
        } else if let Some(n) = stands_for(&pattern[i..], name[j]) {
            i += n;
            j += 1;
        } else if let Some((after, from)) = star {
            star = Some((after, from + 1));
            (i, j) = (after, from + 1);
        } else {
            return false;
        }
    }
}

/// How many bytes at the start of a pattern stand for the character `c`, when they do.
fn stands_for(pattern: &[u8], c: u8) -> Option<usize> {
    if *pattern.first()? != b'[' {
        return (pattern[0] == b'?' || pattern[0] == c).then_some(1);
    }
    let not = matches!(pattern.get(1), Some(b'!' | b'^'));
    let first = 1 + usize::from(not);
    let (mut i, mut hit) = (first, false);
    while i == first || *pattern.get(i)? != b']' {
        let class = pattern[i..].strip_prefix(b"[:").and_then(|t| Some(&t[..t.windows(2).position(|w| w == b":]")?]));
        if let Some(class) = class {
            hit |= match class {
                b"digit" => c.is_ascii_digit(),
                b"upper" => c.is_ascii_uppercase(),
                b"punct" => c.is_ascii_punctuation(),
                b"space" | b"blank" | b"cntrl" => false,
                _ => c.is_ascii_alphabetic(),
            };
            i += class.len() + 4;
        } else if let Some(&[b'-', high]) = pattern.get(i + 1..i + 3).filter(|range| range[1] != b']') {
            hit |= (pattern[i]..=high).contains(&c);
            i += 3;
        } else {
            hit |= *pattern.get(i)? == c;
            i += 1;
        }
    }
    (hit != not).then_some(i + 1)
}

/// What a word's braces (`{a,b}`) come to. With more than [`MAX_FORMS`], and from a range (`{1..3}`) on, it is not known.
pub(super) fn braces(text: &[u8]) -> Vec<Vec<u8>> {
    let (mut out, mut todo) = (Vec::new(), vec![text.to_vec()]);
    while let Some(t) = todo.pop() {
        let Some((open, close)) = brace(&t) else {
            out.push(t);
            continue;
        };
        let inside: Vec<&[u8]> = t[open + 1..close].split(|&c| c == b',').collect();
        if inside.len() > 1 && out.len() + todo.len() + inside.len() <= MAX_FORMS {
            todo.extend(inside.iter().map(|part| cat(&[&t[..open], part, &t[close + 1..]])));
        } else {
            let last = t.iter().rposition(|&c| c == b'}').unwrap_or(close);
            todo.push(cat(&[&t[..open], &[DYN], &t[last + 1..]]));
        }
    }
    out
}

/// The first brace expansion of a word that holds no other: where it opens and closes.
fn brace(t: &[u8]) -> Option<(usize, usize)> {
    let mut open = None;
    for (i, c) in t.iter().enumerate() {
        match (c, open) {
            (b'{', _) => open = Some(i),
            (b'}', Some(at)) if t[at..i].contains(&b',') || contains(&t[at..i], b"..") => return Some((at, i)),
            (b'}', _) => open = None,
            _ => {}
        }
    }
    None
}
