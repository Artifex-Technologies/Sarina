//! No Go file: what Go's `regexp` did for the tarot program. Its patterns were all word alternations between `\b`, so
//! they are matched here as whole words and phrases, with Go's meaning of `\b` (a word character is an ASCII letter, a
//! digit or `_`). Callers lower the text first with [`lower`], which stands in for `(?i)` (ASCII letters only: what was
//! said comes from speech recognition or a keyboard). The tests compare every matcher with its Go pattern, compiled by
//! the `sarina` library's `goregexp`.

/// The text with ASCII capitals lowered.
pub fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Go's `\b` at byte `i` of `s`.
pub fn boundary(s: &[u8], i: usize) -> bool {
    let before = i > 0 && is_word(s[i - 1]);
    let after = i < s.len() && is_word(s[i]);
    before != after
}

/// Whether `phrase` stands at byte `at` of `s` with `\b` after it.
pub fn at(s: &str, at: usize, phrase: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= at && b[at..].starts_with(phrase.as_bytes()) && boundary(b, at + phrase.len())
}

/// Where `\bphrase\b` first matches at or after byte `from`.
pub fn find(s: &str, phrase: &str, from: usize) -> Option<usize> {
    let (b, p) = (s.as_bytes(), phrase.as_bytes());
    if p.is_empty() || b.len() < p.len() {
        return None;
    }
    (from..=b.len() - p.len()).find(|&i| b[i..].starts_with(p) && boundary(b, i) && boundary(b, i + p.len()))
}

/// Whether any of the phrases matches as `\bphrase\b`.
pub fn has(s: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| find(s, p, 0).is_some())
}

/// Every match of `\b(a|b|...)\b` replaced by one space (Go's `ReplaceAllString`), and whether there was one. The
/// alternatives are tried in the order given at each place, as Go tries them.
pub fn replace(s: &str, phrases: &[&str]) -> (String, bool) {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut kept, mut found) = (0, 0, false);
    while i < b.len() {
        let hit = if boundary(b, i) { phrases.iter().find(|p| at(s, i, p)) } else { None };
        match hit {
            Some(p) => {
                out.push_str(&s[kept..i]);
                out.push(' ');
                i += p.len();
                kept = i;
                found = true;
            }
            None => i += 1,
        }
    }
    out.push_str(&s[kept..]);
    (out, found)
}

/// Go's `\s` at byte `i`.
pub fn is_space(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

/// The index after any run of `\s` from `i`.
pub fn skip_spaces(s: &str, mut i: usize) -> usize {
    let b = s.as_bytes();
    while i < b.len() && is_space(b[i]) {
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_whole_words() {
        assert!(has("a tarot card", &["tarot"]));
        assert!(!has("tarots", &["tarot"]) && !has("atarot", &["tarot"]) && !has("tarot_x", &["tarot"]));
        assert!(has("tarot-card", &["tarot"]), "a hyphen ends a word");
        assert!(has("caf\u{e9} tarot\u{e9}", &["tarot"]), "a letter past ASCII is not a word character for Go's \\b");
        assert_eq!(find("card cards card", "card", 1), Some(11));
        assert_eq!(find("", "card", 0), None);
        assert_eq!(find("card", "card", 9), None);
        assert!(at("stop now", 0, "stop") && !at("stopped", 0, "stop") && !at("stop", 9, "stop"));
    }

    #[test]
    fn replacing_takes_the_first_alternative_that_fits() {
        assert_eq!(replace("the tower reversed", &["reversed", "reverse"]), ("the tower  ".to_owned(), true));
        assert_eq!(replace("reverse it", &["reversed", "reverse"]), ("  it".to_owned(), true));
        assert_eq!(replace("reverses", &["reversed", "reverse"]), ("reverses".to_owned(), false));
        assert_eq!(replace("upside down upsidedown", &["upside down", "upsidedown"]).0, "   ");
    }
}
