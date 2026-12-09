//! Go: `trachtenberg`: the Trachtenberg speed system worked exactly, step by step (the single-number rules for 3-9, 11
//! and 12, the two-finger method for any other), every result checked against the true product before it is shown; the
//! `trachtenberg` tool (SARINA_MATH=on, or auto: [`auto_decisions`]), offered per question after every other tool.
//! Proved by the CLI differential's math cases.

use crate::gotext::{quote, trim_space};
use crate::tools::registry::{Output, Tool};
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

/// One move of a worked example.
#[derive(Clone, Debug, Default)]
pub struct Step {
    pub position: i64,
    pub text: String,
    pub value: i64,
    pub write: i64,
    pub carry: i64,
}

/// A worked multiplication.
#[derive(Clone, Debug, Default)]
pub struct Work {
    pub a: String,
    pub b: String,
    pub rule: String,
    pub steps: Vec<Step>,
    pub result: String,
}

/// Go's `Rules`.
fn rule(m: i64) -> Option<&'static str> {
    Some(match m {
        11 => "Add each digit to its neighbour.",
        12 => "Double each digit and add its neighbour.",
        6 => "Add to each digit half its neighbour; add 5 more if the digit is odd.",
        7 => "Double each digit and add half its neighbour; add 5 more if the digit is odd.",
        5 => "Take half the neighbour; add 5 if the digit is odd.",
        9 => "Rightmost digit: subtract it from 10. Middle digits: subtract from 9 and add the neighbour. Leftmost (the zero in front): the neighbour minus 1.",
        8 => "Rightmost digit: subtract it from 10 and double. Middle digits: subtract from 9, double, and add the neighbour. Leftmost (the zero in front): the neighbour minus 2.",
        4 => "Rightmost digit: subtract it from 10, add 5 if it is odd. Middle digits: subtract from 9, add half the neighbour, add 5 if odd. Leftmost (the zero in front): half the neighbour minus 1.",
        3 => "Rightmost digit: subtract it from 10 and double, add 5 if it is odd. Middle digits: subtract from 9, double, add half the neighbour, add 5 if odd. Leftmost (the zero in front): half the neighbour minus 2.",
        _ => return None,
    })
}

/// Go's replacer of ",", "_" and " ".
fn strip(s: &str) -> String {
    s.chars().filter(|&c| c != ',' && c != '_' && c != ' ').collect()
}

fn digits(s: &str) -> Result<Vec<i64>, String> {
    let s = strip(trim_space(s));
    if s.is_empty() || s.len() > 40 {
        return Err("give a whole number of 1 to 40 digits".into());
    }
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        if !c.is_ascii_digit() {
            return Err(format!("{} is not a whole number", quote(&s)));
        }
        out.push((c as u8 - b'0') as i64);
    }
    Ok(out)
}

fn clean(s: &str) -> String {
    strip(trim_space(s)).trim_start_matches('0').to_string()
}

fn odd(x: i64) -> bool {
    x % 2 == 1
}

/// Go's integer division and remainder (towards zero), as Rust's `/` and `%` on i64.
fn half(n: i64) -> i64 {
    n / 2
}

/// Go's `ByRule`: a times one of the rule numbers, digit by digit.
pub fn by_rule(a: &str, m: i64) -> Result<Work, String> {
    let Some(r) = rule(m) else {
        return Err(format!("there is no single rule for {m} (rules: 3 4 5 6 7 8 9 11 12); use the general method"));
    };
    let d = digits(a)?;
    let mut dd = vec![0];
    dd.extend(d);
    let mut w = Work { a: clean(a), b: m.to_string(), rule: r.into(), ..Work::default() };
    let mut carry = 0i64;
    let mut out: Vec<i64> = Vec::new();
    let last = dd.len() - 1;
    for k in (0..=last).rev() {
        let x = dd[k];
        let n = if k < last { dd[k + 1] } else { 0 };
        let mut v;
        let mut how;
        match m {
            11 => {
                v = x + n;
                how = format!("{x} + neighbour {n}");
            }
            12 => {
                v = 2 * x + n;
                how = format!("double {x} = {}, + neighbour {n}", 2 * x);
            }
            5..=7 => {
                let mut base = x;
                how = x.to_string();
                if m == 7 {
                    base = 2 * x;
                    how = format!("double {x} = {}", 2 * x);
                }
                if m == 5 {
                    base = 0;
                    how = String::new();
                }
                v = base + half(n);
                if how.is_empty() {
                    how = format!("half of neighbour {n} = {}", half(n));
                } else {
                    how += &format!(", + half of neighbour {n} = {}", half(n));
                }
                if odd(x) {
                    v += 5;
                    how += &format!(", + 5 because {x} is odd");
                }
            }
            _ => {
                // 9, 8, 4, 3
                let double = m == 8 || m == 3;
                let halves = m == 4 || m == 3;
                if k == last {
                    v = 10 - x;
                    how = format!("10 - {x} = {}", 10 - x);
                } else if k == 0 {
                    let sub = match m {
                        9 | 4 => 1,
                        _ => 2,
                    };
                    if halves {
                        v = half(n) - sub;
                        how = format!("half of neighbour {n} = {}, - {sub}", half(n));
                    } else {
                        v = n - sub;
                        how = format!("neighbour {n} - {sub}");
                    }
                } else {
                    v = 9 - x;
                    how = format!("9 - {x} = {}", 9 - x);
                }
                if k != 0 {
                    if double {
                        v *= 2;
                        how += &format!(", doubled = {v}");
                    }
                    if k != last {
                        if halves {
                            v += half(n);
                            how += &format!(", + half of neighbour {n} = {}", half(n));
                        } else {
                            v += n;
                            how += &format!(", + neighbour {n}");
                        }
                    }
                    if (m == 4 || m == 3) && odd(x) {
                        v += 5;
                        how += &format!(", + 5 because {x} is odd");
                    }
                }
            }
        }
        let total = v + carry;
        if carry != 0 {
            how += &format!(", + carry {carry}");
        }
        let write = ((total % 10) + 10) % 10;
        let next = (total - write) / 10;
        let what = if k == 0 { "the zero in front".to_string() } else { format!("digit {x}") };
        let shown = if how.ends_with(&format!("= {total}")) { how.clone() } else { format!("{how} = {total}") };
        w.steps.push(Step {
            position: (last - k + 1) as i64,
            text: format!("{what}: {shown}: write {write}, carry {next}"),
            value: total,
            write,
            carry: next,
        });
        out.insert(0, write);
        carry = next;
    }
    while carry > 0 {
        out.insert(0, carry % 10);
        w.steps.push(Step {
            position: out.len() as i64,
            text: format!("the carry {} left over: write it in front", carry % 10),
            write: carry % 10,
            ..Step::default()
        });
        carry /= 10;
    }
    w.result = join(&out);
    check(&w)?;
    Ok(w)
}

/// Go's `General`: the two-finger method for any two numbers.
pub fn general(a: &str, b: &str) -> Result<Work, String> {
    let x = digits(a)?;
    let y = digits(b)?;
    let ax: Vec<i64> = x.into_iter().rev().collect();
    let by: Vec<i64> = y.into_iter().rev().collect();
    let mut w = Work { a: clean(a), b: clean(b), rule: "Each digit of the answer is the units digits of the pairs that land on that place, plus the tens digits of the pairs that land one place to the right, plus the carry.".into(), ..Work::default() };
    let pairs = |p: i64| -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for i in 0..ax.len() {
            let j = p - i as i64;
            if j >= 0 && (j as usize) < by.len() {
                out.push((i, j as usize));
            }
        }
        out
    };
    let mut carry = 0i64;
    let mut out: Vec<i64> = Vec::new();
    for p in 0..(ax.len() + by.len()) as i64 {
        let mut parts = Vec::new();
        let mut v = 0;
        for (i, j) in pairs(p) {
            let prod = ax[i] * by[j];
            v += prod % 10;
            parts.push(format!("units of {}×{} = {}", ax[i], by[j], prod % 10));
        }
        for (i, j) in pairs(p - 1) {
            let prod = ax[i] * by[j];
            v += prod / 10;
            parts.push(format!("tens of {}×{} = {}", ax[i], by[j], prod / 10));
        }
        if parts.is_empty() && carry == 0 {
            continue;
        }
        if carry != 0 {
            parts.push(format!("carry {carry}"));
        }
        let total = v + carry;
        w.steps.push(Step {
            position: p + 1,
            text: format!("place {}: {} = {total}: write {}, carry {}", p + 1, parts.join(" + "), total % 10, total / 10),
            value: total,
            write: total % 10,
            carry: total / 10,
        });
        out.insert(0, total % 10);
        carry = total / 10;
    }
    while carry > 0 {
        out.insert(0, carry % 10);
        carry /= 10;
    }
    w.result = join(&out);
    check(&w)?;
    Ok(w)
}

fn join(d: &[i64]) -> String {
    let s: String = d.iter().map(|&v| (b'0'.wrapping_add(v as u8)) as char).collect();
    let s = s.trim_start_matches('0');
    if s.is_empty() {
        "0".into()
    } else {
        s.into()
    }
}

/// The product of two decimal numbers (Go's `big.Int` Mul), as decimal text without leading zeros.
fn product(a: &str, b: &str) -> String {
    let a: Vec<u32> = a.bytes().rev().map(|c| (c - b'0') as u32).collect();
    let b: Vec<u32> = b.bytes().rev().map(|c| (c - b'0') as u32).collect();
    let mut r = vec![0u32; a.len() + b.len() + 1];
    for (i, &x) in a.iter().enumerate() {
        let mut carry = 0;
        for (j, &y) in b.iter().enumerate() {
            let t = r[i + j] + x * y + carry;
            r[i + j] = t % 10;
            carry = t / 10;
        }
        let mut k = i + b.len();
        while carry > 0 {
            let t = r[k] + carry;
            r[k] = t % 10;
            carry = t / 10;
            k += 1;
        }
    }
    let s: String = r.iter().rev().map(|&d| (b'0' + d as u8) as char).collect();
    let s = s.trim_start_matches('0');
    if s.is_empty() {
        "0".into()
    } else {
        s.into()
    }
}

fn or_zero(s: &str) -> &str {
    if s.is_empty() {
        "0"
    } else {
        s
    }
}

/// Go's `check`: a worked example whose answer is not the true product is refused.
fn check(w: &Work) -> Result<(), String> {
    let want = product(or_zero(&w.a), or_zero(&w.b));
    if want != w.result {
        return Err(format!("internal check failed: {} × {} worked out as {}, the true product is {want}", w.a, w.b, w.result));
    }
    Ok(())
}

/// Go's `DigitSum`: down to one digit, 9 as 0; -1 for what is not a number.
pub fn digit_sum(s: &str) -> i64 {
    let Ok(d) = digits(s) else { return -1 };
    let mut t: i64 = d.iter().sum();
    while t > 9 {
        let mut n = 0;
        while t > 0 {
            n += t % 10;
            t /= 10;
        }
        t = n;
    }
    if t == 9 {
        0
    } else {
        t
    }
}

/// Go's `Grade`: a learner's answer against the true product.
pub fn grade(w: &Work, answer: &str) -> String {
    let mut got = clean(answer);
    if got.is_empty() {
        got = "0".into();
    }
    if got == w.result {
        return format!("The answer {got} is right.");
    }
    let (g, r) = (got.as_bytes(), w.result.as_bytes());
    let mut place = 0;
    for i in 1..=g.len().max(r.len()) {
        let gc = if i <= g.len() { g[g.len() - i] } else { b'0' };
        let rc = if i <= r.len() { r[r.len() - i] } else { b'0' };
        if gc != rc {
            place = i;
            break;
        }
    }
    let mut nines = String::new();
    let (ca, cb, cg) = (digit_sum(&w.a), digit_sum(&w.b), digit_sum(&got));
    if ca >= 0 && cb >= 0 && cg >= 0 {
        let want = (ca * cb) % 9;
        nines = if want == cg {
            format!(" The nines check would not have caught it (digit sums {ca} × {cb} → {want}, and the answer's digit sum is also {cg}): it misses some slips, such as swapped digits.")
        } else {
            format!(" The nines check shows it too: digit sums {ca} × {cb} → {want}, but the answer's digit sum is {cg}.")
        };
    }
    format!("The answer {got} is not right: it is {}. The first wrong digit is place {place} from the right (the step for place {place}).{nines}", w.result)
}

/// Go's `Report`: the rule, each step, the answer, the nines check.
pub fn report(w: &Work) -> String {
    let mut b = format!("{} × {} by the Trachtenberg method.\nRule: {}\n", w.a, w.b, w.rule);
    if rule(atoi(&w.b)).is_some() && w.b.len() <= 2 {
        b += &format!(
            "Write {} with a zero in front (0{}) and work from right to left; the neighbour is the digit to the right.\n",
            w.a, w.a
        );
    }
    for (i, s) in w.steps.iter().enumerate() {
        b += &format!("Step {} ({})\n", i + 1, s.text);
    }
    let (ca, cb, cr) = (digit_sum(&w.a), digit_sum(&w.b), digit_sum(&w.result));
    b += &format!(
        "Answer: {}.\nNines check (add the digits until one is left; 9 counts as 0): {ca} × {cb} = {} → {}; the answer's digit sum is {cr}: it agrees.",
        w.result,
        ca * cb,
        (ca * cb) % 9
    );
    b
}

/// Go's `atoi`: a short whole number (-1 for anything else, and for more than nine digits, which would wrap around the
/// int and could read as a rule number: fixed in Go too).
fn atoi(s: &str) -> i64 {
    if s.len() > 9 {
        return -1;
    }
    let mut n: i64 = 0;
    for c in s.chars() {
        if !c.is_ascii_digit() {
            return -1;
        }
        n = n * 10 + (c as u8 - b'0') as i64;
    }
    n
}

/// Go's `WorkOut`: the single rule when b (or a) is a rule number, else the general method.
pub fn work_out(a: &str, b: &str) -> Result<Work, String> {
    let m = atoi(&clean(b));
    if m >= 0 && rule(m).is_some() {
        return by_rule(a, m);
    }
    let m = atoi(&clean(a));
    if m >= 0 && rule(m).is_some() {
        return by_rule(b, m);
    }
    general(a, b)
}

/// Go's `command`: `sarina trachtenberg A B [ANSWER-TO-CHECK]`.
pub fn command(env: &mut crate::cli::Env, args: &[String]) -> i32 {
    if args.len() < 2 {
        env.eprintln("usage: sarina trachtenberg A B [ANSWER-TO-CHECK]");
        return 2;
    }
    let w = match work_out(&args[0], &args[1]) {
        Ok(w) => w,
        Err(e) => {
            env.eprintln(&format!("sarina trachtenberg: {e}"));
            return 1;
        }
    };
    env.println(&report(&w));
    if args.len() > 2 {
        env.println(&grade(&w, &args[2]));
    }
    0
}

/// Go's `Tools`: the trachtenberg tool when SARINA_MATH=on (read when the registry is built).
pub fn tools() -> Vec<Tool> {
    if std::env::var("SARINA_MATH").unwrap_or_default() != "on" {
        return Vec::new();
    }
    vec![crate::tools::defs::tool(
        "trachtenberg",
        Arc::new(|args, _| {
            let s = |k: &str| match args.get(k) {
                Some(crate::goany::Any::String(v)) => v.clone(),
                _ => String::new(),
            };
            let w = match work_out(&s("a"), &s("b")) {
                Ok(w) => w,
                Err(e) => return crate::tools::files::fail(e),
            };
            let mut out = report(&w);
            let ans = s("answer");
            if !trim_space(&ans).is_empty() {
                out += &format!("\n{}", grade(&w, trim_space(&ans)));
            }
            out += "\n[Computed exactly. Teach from these steps; do not do the arithmetic yourself.]";
            let md = BTreeMap::from([("action".to_string(), crate::goany::Any::String("trachtenberg".into()))]);
            Output { content: out, metadata: md, error: None }
        }),
    )]
}

static MATH_ASK_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    crate::goregexp::compile(r"(?i)\btrachtenberg\b|\b(mental|speed) (math|arithmetic|multiplication)\b|\bmultipl(y|ying|ication)\b|\b\d[\d,]*\s*(x|×|\*|times)\s*\d").expect("mathAskRE")
});

static CRYPTO_ASK_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    crate::goregexp::compile(concat!(
        r"(?i)\b(base ?64|base ?32|hex(adecimal)?|hash(es|ed)?|sha-?\d+|md5|bcrypt|argon2|hmac|cipher(text)?|caesar|vigen[eè]re|rot ?13|xor|",
        r"encrypt\w*|decrypt\w*|encod\w*|decod\w*|crypto\w*|jwt|tokens?|certificate|x\.?509|pem|pgp|gpg|ssh key|public key|private key|",
        r"steg\w*|hidden (message|data|text|characters?)|lsb|exif|metadata|watermark\w*|invisible (characters?|text|marks?)|homoglyphs?|zero[- ]width|smuggl\w*)\b|[A-Za-z0-9+]{24,}={0,2}|\b[0-9a-fA-F]{32,}\b"
    ))
    .expect("cryptoAskRE")
});

/// The tools of the two sets, as the conversation registers them ([`crate::cli::chat::per_prompt`]: `cryptotools` and
/// `stego` with SARINA_CRYPTO=on, [`tools`] with SARINA_MATH=on). `tests/lazy_start.rs` holds the lists against what a
/// run offers.
const CRYPTO_TOOLS: [&str; 7] =
    ["crypto_identify", "crypto_decode", "crypto_classic", "crypto_hash", "crypto_modern", "stego_clean", "stego_inspect"];
const MATH_TOOLS: [&str; 1] = ["trachtenberg"];

/// What the process's environment should hold for SARINA_CRYPTO=auto and SARINA_MATH=auto (None: left as it is): "on" when
/// the question asks for the set or the resumed conversation already used it, else "off". The caller sets it before
/// anything else runs, as Go's `cli.Main` does with `os.Setenv`, so the commands' children see it too.
///
/// The question is what was said when the voice program names it (SARINA_SAID, not empty): its positional argument also
/// carries notes it looked up, which are not the question. Else, for `chat`, `resume`, `skill run` and `memory-review`,
/// it is the words those commands take as positional ([`crate::cli::chat::question_words`]: never a flag's value, such as
/// the tool list or the persona, and never a session id), and for every other command each argument after the command.
/// Of those words, the ones that start with neither "-" nor "/" count, as in Go. Go judged every argument of every
/// command, so a `--tools` value naming crypto_identify or a 32-hex session id switched the crypto set on.
///
/// Not Go's either: a follow-up seldom names the subject again ("and the next one?"), so for `resume` a set the question
/// leaves off is on when the session's stored history holds a call of one of its tools
/// ([`crate::cli::chat::resumed_session`]: one bounded read, and only when the question left a set off; a session that
/// cannot be read is no history). This only ever switches a set on, whatever was said.
pub fn auto_decisions(getenv: &dyn Fn(&str) -> String, args: &[String]) -> Vec<(&'static str, &'static str)> {
    let sets: [(&'static str, &LazyLock<regex::Regex>, &[&str]); 2] =
        [("SARINA_CRYPTO", &CRYPTO_ASK_RE, &CRYPTO_TOOLS), ("SARINA_MATH", &MATH_ASK_RE, &MATH_TOOLS)];
    if !sets.iter().any(|(k, ..)| getenv(k) == "auto") {
        return Vec::new();
    }
    let prompt = question(getenv, args);
    let mut decided: Vec<(&'static str, &[&str], bool)> =
        sets.into_iter().filter(|(k, ..)| getenv(k) == "auto").map(|(k, re, tools)| (k, tools, re.is_match(&prompt))).collect();
    if decided.iter().any(|(.., on)| !on) {
        let stored = args.first().and_then(|command| crate::cli::chat::resumed_session(getenv, command, args.get(1..).unwrap_or_default()));
        if let Some(stored) = stored {
            // the names in the file are untrusted text: compared with the sets' own, nothing else
            let called =
                |tools: &[&str]| stored.messages.iter().flat_map(|m| &m.tool_calls).any(|c| tools.contains(&c.function.name.as_str()));
            for (_, tools, on) in &mut decided {
                *on = *on || called(tools);
            }
        }
    }
    decided.into_iter().map(|(k, _, on)| (k, if on { "on" } else { "off" })).collect()
}

/// The text `auto` is judged on (see [`auto_decisions`]).
fn question(getenv: &dyn Fn(&str) -> String, args: &[String]) -> String {
    let said = getenv("SARINA_SAID");
    if !said.is_empty() {
        return said;
    }
    let rest = args.get(1..).unwrap_or_default();
    let words = args.first().and_then(|command| crate::cli::chat::question_words(getenv, command, rest)).unwrap_or_else(|| rest.to_vec());
    let words: Vec<&str> = words.iter().filter(|a| !a.starts_with('-') && !a.starts_with('/')).map(String::as_str).collect();
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The decisions for a command line, with both switches on `auto` and `more` in the environment.
    fn auto(more: &[(&str, &str)], line: &[&str]) -> Vec<(&'static str, &'static str)> {
        let getenv = |k: &str| match more.iter().find(|(n, _)| *n == k) {
            Some((_, v)) => v.to_string(),
            None if k == "SARINA_CRYPTO" || k == "SARINA_MATH" => "auto".to_string(),
            None => String::new(),
        };
        let line: Vec<String> = line.iter().map(|a| a.to_string()).collect();
        auto_decisions(&getenv, &line)
    }

    const BOTH_OFF: [(&str, &str); 2] = [("SARINA_CRYPTO", "off"), ("SARINA_MATH", "off")];
    const CRYPTO_ON: [(&str, &str); 2] = [("SARINA_CRYPTO", "on"), ("SARINA_MATH", "off")];
    const MATH_ON: [(&str, &str); 2] = [("SARINA_CRYPTO", "off"), ("SARINA_MATH", "on")];
    const SID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn auto_is_judged_on_the_question_only() {
        // the question itself still decides
        assert_eq!(auto(&[], &["chat", "decode this base64"]), CRYPTO_ON);
        assert_eq!(auto(&[], &["chat", "decode", "--max-turns", "3", "this", "base64"]), CRYPTO_ON);
        assert_eq!(auto(&[], &["chat", "what is 23 x 45"]), MATH_ON);
        assert_eq!(auto(&[], &["chat", "hello there"]), BOTH_OFF);
        // a flag's value is not the question: the tool list (it names crypto_identify), the persona, a path
        assert_eq!(auto(&[], &["chat", "--tools", "read_file,crypto_identify,crypto_decode", "hello"]), BOTH_OFF);
        assert_eq!(auto(&[], &["chat", "--tools=crypto_identify", "hello"]), BOTH_OFF);
        assert_eq!(auto(&[], &["chat", "hello", "--append-system-prompt", "You decode hashes and multiply 3 x 4."]), BOTH_OFF);
        assert_eq!(auto(&[], &["chat", "--session-dir", "sessions/0123456789abcdef0123456789abcdef", "hello"]), BOTH_OFF);
        assert_eq!(auto(&[], &["chat", "--tools", "read_file", "what does this hash say"]), CRYPTO_ON);
        // resume: the session id (32 hex characters, which the crypto pattern matches) is not the question
        assert_eq!(auto(&[], &["resume", SID, "hello"]), BOTH_OFF);
        assert_eq!(auto(&[], &["resume", "--tools", "crypto_identify", SID]), BOTH_OFF);
        assert_eq!(auto(&[], &["resume", SID, "--revise-plan", "decode it first", "carry on"]), BOTH_OFF);
        assert_eq!(auto(&[], &["resume", SID, "decode", "this", "base64"]), CRYPTO_ON);
        assert_eq!(auto(&[], &["resume", "r1", "what", "is", "7x8"]), MATH_ON);
        // a skill's name is part of the question; a flag's value before it is not
        assert_eq!(auto(&[], &["skill", "run", "cryptography", "look at this"]), CRYPTO_ON);
        assert_eq!(auto(&[], &["skill", "run", "greet", "12 x 4"]), MATH_ON);
        assert_eq!(auto(&[], &["skill", "run", "--tools", "crypto_identify", "greet", "hello"]), BOTH_OFF);
        // memory-review takes a session id and nothing else
        assert_eq!(auto(&[], &["memory-review", SID]), BOTH_OFF);
        assert_eq!(auto(&[], &["memory-review", "--cwd", "base64", SID]), BOTH_OFF);
        // words that look like a flag or a path never counted, and still do not
        assert_eq!(auto(&[], &["chat", "--", "-base64", "/base64", "hello"]), BOTH_OFF);
    }

    #[test]
    fn what_was_said_wins_over_the_arguments() {
        // the voice program's positional argument carries looked-up notes before the question
        let noted = "Status: build id 0123456789abcdef0123456789abcdef, token refreshed.\n\nWhat they said: how is the weather";
        assert_eq!(auto(&[], &["chat", noted]), CRYPTO_ON);
        assert_eq!(auto(&[("SARINA_SAID", "how is the weather")], &["chat", noted]), BOTH_OFF);
        assert_eq!(auto(&[("SARINA_SAID", "how is the weather")], &["resume", SID, "decode this base64"]), BOTH_OFF);
        assert_eq!(auto(&[("SARINA_SAID", "decode this base64")], &["chat", "hello"]), CRYPTO_ON);
        assert_eq!(auto(&[("SARINA_SAID", "what is 12 times 3")], &["resume", SID, "hello"]), MATH_ON);
        // it is the text alone: no argument is added to it, for any command
        assert_eq!(auto(&[("SARINA_SAID", "hello")], &["skill", "run", "cryptography"]), BOTH_OFF);
        assert_eq!(auto(&[("SARINA_SAID", "hello")], &["version", "decode this base64"]), BOTH_OFF);
        // empty is not set
        assert_eq!(auto(&[("SARINA_SAID", "")], &["chat", "decode this base64"]), CRYPTO_ON);
    }

    #[test]
    fn other_commands_and_refused_lines_keep_the_old_rule() {
        // every argument that starts with neither "-" nor "/", as Go judged it
        assert_eq!(auto(&[], &["version", "decode this base64"]), CRYPTO_ON);
        assert_eq!(auto(&[], &["trachtenberg", "12", "34"]), BOTH_OFF);
        assert_eq!(auto(&[], &["note", "--path", "/base64", "multiply 3 x 4"]), MATH_ON);
        assert_eq!(auto(&[], &["skill", "list", "base64"]), CRYPTO_ON);
        assert_eq!(auto(&[], &["skill"]), BOTH_OFF);
        // a line the command refuses (an unknown flag, a missing value, help): nothing is asked, the old rule stands
        assert_eq!(auto(&[], &["chat", "--bogus", "base64"]), CRYPTO_ON);
        assert_eq!(auto(&[], &["chat", "hello", "--tools"]), BOTH_OFF);
        assert_eq!(auto(&[], &["resume", "-h", SID]), CRYPTO_ON);
        // only a switch on auto is decided
        let on = |k: &str| if k == "SARINA_CRYPTO" { "on".to_string() } else { String::new() };
        assert_eq!(auto_decisions(&on, &["chat".to_string(), "decode 3 x 4".to_string()]), Vec::new());
        let math = |k: &str| if k == "SARINA_MATH" { "auto".to_string() } else { String::new() };
        assert_eq!(auto_decisions(&math, &["chat".to_string(), "decode 3 x 4".to_string()]), [("SARINA_MATH", "on")]);
        assert_eq!(auto(&[], &[]), BOTH_OFF);
    }

    /// A made-up folder (emptied first) under the temporary folder, as text.
    fn folder(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("sarina-auto-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    }

    /// A session with what a session file must hold (a model, a workspace) and no history.
    fn blank(id: &str) -> crate::session::Session {
        let mut s = crate::session::Session { id: id.into(), ..Default::default() };
        s.model.model = "made-up-model".into();
        s.runtime.cwd = "/made-up/workspace".into();
        s
    }

    /// A session file as text: a question, then one call (with its result) of each tool named.
    fn history(id: &str, tools: &[&str]) -> String {
        use crate::llm::types::{FunctionCall, WireToolCall};
        use crate::session::message::Message;
        let mut s = blank(id);
        s.append(Message { role: "user".into(), content: "what does crypto_identify say about 12 x 4".into(), ..Default::default() });
        for (i, name) in tools.iter().enumerate() {
            let call = WireToolCall {
                id: format!("call_{i}"),
                kind: "function".into(),
                function: FunctionCall { name: name.to_string(), arguments: "{}".into() },
            };
            s.append(Message { role: "assistant".into(), tool_calls: vec![call], ..Default::default() });
            s.append(Message {
                role: "tool".into(),
                name: name.to_string(),
                tool_call_id: format!("call_{i}"),
                content: "{}".into(),
                ..Default::default()
            });
        }
        s.marshal().unwrap()
    }

    /// The session `id` in `dir`, its history calling `tools`.
    fn store(dir: &str, id: &str, tools: &[&str]) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(format!("{dir}/{id}.json"), history(id, tools)).unwrap();
    }

    const CRYPTO_OFF: [(&str, &str); 1] = [("SARINA_CRYPTO", "off")];
    const BOTH_ON: [(&str, &str); 2] = [("SARINA_CRYPTO", "on"), ("SARINA_MATH", "on")];

    #[test]
    fn a_resumed_conversation_keeps_the_set_it_already_used() {
        let dir = folder("used");
        store(&dir, "talk", &["read_file", "crypto_identify"]);
        store(&dir, SID, &["stego_inspect"]);
        store(&dir, "sums", &["trachtenberg"]);
        store(&dir, "both", &["trachtenberg", "read_file", "crypto_hash"]);
        store(&dir, "plain", &["read_file", "bash"]);
        // the follow-up names no cipher and no sum: the history decides
        assert_eq!(auto(&[], &["resume", "--session-dir", &dir, "talk", "and", "the", "next", "one"]), CRYPTO_ON);
        assert_eq!(auto(&[], &["resume", &format!("--session-dir={dir}"), SID, "and the next one"]), CRYPTO_ON);
        assert_eq!(auto(&[], &["resume", "sums", "and the next one", "--session-dir", &dir]), MATH_ON);
        assert_eq!(auto(&[], &["resume", "--session-dir", &dir, "both"]), BOTH_ON);
        // every tool of the two sets counts, and no other
        for tool in CRYPTO_TOOLS {
            store(&dir, "one", &[tool]);
            assert_eq!(auto(&[], &["resume", "--session-dir", &dir, "one", "go on"]), CRYPTO_ON, "{tool}");
        }
        assert_eq!(auto(&[], &["resume", "--session-dir", &dir, "plain", "and the next one"]), BOTH_OFF);
        // the question rule is as it was, and the history only adds to it
        assert_eq!(auto(&[], &["resume", "--session-dir", &dir, "plain", "decode this base64"]), CRYPTO_ON);
        assert_eq!(auto(&[], &["resume", "--session-dir", &dir, "talk", "what is 7 x 8"]), BOTH_ON);
        assert_eq!(auto(&[], &["resume", "--session-dir", &dir, "sums", "decode this base64"]), BOTH_ON);
        // what was said does not take a used set away
        assert_eq!(auto(&[("SARINA_SAID", "how is the weather")], &["resume", "--session-dir", &dir, "talk", "notes"]), CRYPTO_ON);
        assert_eq!(auto(&[("SARINA_SAID", "and the next one")], &["resume", "--session-dir", &dir, "sums"]), MATH_ON);
        assert_eq!(auto(&[("SARINA_SAID", "what is 12 times 3")], &["resume", "--session-dir", &dir, "talk"]), BOTH_ON);
        // a switch that is on or off is not decided, whatever the history holds
        assert_eq!(auto(&[("SARINA_CRYPTO", "off")], &["resume", "--session-dir", &dir, "both"]), [("SARINA_MATH", "on")]);
        assert_eq!(auto(&[("SARINA_CRYPTO", "on"), ("SARINA_MATH", "off")], &["resume", "--session-dir", &dir, "both"]), Vec::new());
        assert_eq!(auto(&[("SARINA_MATH", "on")], &["resume", "--session-dir", &dir, "sums"]), CRYPTO_OFF);
        // only `resume` continues a session: the same words after another command are judged as before
        assert_eq!(auto(&[], &["memory-review", "--session-dir", &dir, "talk"]), BOTH_OFF);
        assert_eq!(auto(&[], &["chat", "--session-dir", &dir, "talk", "and the next one"]), BOTH_OFF);
        assert_eq!(auto(&[], &["session-migrate", "--session-dir", &dir, "talk"]), BOTH_OFF);
        // a line `resume` refuses reads nothing
        assert_eq!(auto(&[], &["resume", "--bogus", "--session-dir", &dir, "talk"]), BOTH_OFF);
        assert_eq!(auto(&[], &["resume", "-h", "--session-dir", &dir, "talk"]), BOTH_OFF);
        assert_eq!(auto(&[], &["resume", "--session-dir", &dir]), BOTH_OFF);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_session_folder_is_the_one_resume_reads() {
        // without --session-dir: the default folder of the --cwd workspace
        let ws = folder("ws");
        store(&format!("{ws}/.port_sessions/agent"), "talk", &["crypto_decode"]);
        assert_eq!(auto(&[], &["resume", "--cwd", &ws, "talk", "and the next one"]), CRYPTO_ON);
        assert_eq!(auto(&[], &["resume", "talk", &format!("--cwd={ws}"), "and the next one"]), CRYPTO_ON);
        // --session-dir wins over --cwd, as in the command
        let other = folder("other");
        store(&other, "talk", &["trachtenberg"]);
        assert_eq!(auto(&[], &["resume", "--cwd", &ws, "--session-dir", &other, "talk"]), MATH_ON);
        // a session of another folder is not this one
        assert_eq!(auto(&[], &["resume", "--cwd", &other, "talk", "and the next one"]), BOTH_OFF);
        assert_eq!(auto(&[], &["resume", "--session-dir", &ws, "talk", "and the next one"]), BOTH_OFF);
        for d in [ws, other] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn a_session_that_cannot_be_read_is_no_history() {
        let top = folder("hostile");
        let dir = format!("{top}/sessions");
        std::fs::create_dir_all(&dir).unwrap();
        let resume = |id: &str| auto(&[], &["resume", "--session-dir", &dir, id, "and the next one"]);
        // an id that cannot name a file in the folder, though a session with crypto calls lies where it points
        store(&top, "x", &["crypto_identify"]);
        store(&dir, "sub", &["crypto_identify"]);
        assert_eq!(auto(&[], &["resume", "--session-dir", &top, "x", "and the next one"]), CRYPTO_ON);
        for id in ["../x", "./sub", "sub/../sub", &format!("{top}/x"), ".", "..", ""] {
            assert_eq!(resume(id), BOTH_OFF, "{id:?}");
        }
        // no file, a folder, a named pipe (not waited on) under the name
        assert_eq!(resume("missing"), BOTH_OFF);
        assert_eq!(auto(&[], &["resume", "--session-dir", &format!("{top}/nowhere"), "x", "and the next one"]), BOTH_OFF);
        std::fs::create_dir_all(format!("{dir}/folder.json")).unwrap();
        assert_eq!(resume("folder"), BOTH_OFF);
        let pipe = std::ffi::CString::new(format!("{dir}/pipe.json")).unwrap();
        // SAFETY: a NUL-terminated path of this test's own folder.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        assert_eq!(resume("pipe"), BOTH_OFF);
        // not JSON, not an object, cut off in the middle, 10 MB that are no session
        let good = history("cut", &["crypto_identify", "trachtenberg"]);
        for (id, content) in [
            ("text", "crypto_identify trachtenberg".to_string()),
            ("list", r#"[{"tool_calls":[{"function":{"name":"crypto_identify"}}]}]"#.to_string()),
            ("empty", String::new()),
            ("cut", good[..good.len() / 2].to_string()),
            ("big", "crypto_identify ".repeat(10 * (1 << 20) / 16)),
        ] {
            std::fs::write(format!("{dir}/{id}.json"), content).unwrap();
            assert_eq!(resume(id), BOTH_OFF, "{id}");
        }
        // names that only look like a set's tools, and a set's tool named anywhere but in a call
        store(&dir, "near", &["crypto_identify ", "CRYPTO_IDENTIFY", "crypto_", "xstego_inspect", "trachtenberg\n", "crypto_identify\0"]);
        assert_eq!(resume("near"), BOTH_OFF);
        let mut told = blank("told");
        for role in ["user", "assistant", "tool", "system"] {
            let m = crate::session::message::Message {
                role: role.into(),
                name: "trachtenberg".into(),
                content: "crypto_identify".into(),
                ..Default::default()
            };
            told.append(m);
        }
        std::fs::write(format!("{dir}/told.json"), told.marshal().unwrap()).unwrap();
        assert_eq!(resume("told"), BOTH_OFF);
        let _ = std::fs::remove_dir_all(&top);
    }

    #[test]
    fn a_session_of_another_account_is_no_history() {
        let top = folder("foreign");
        let dir = format!("{top}/sessions");
        store(&dir, "talk", &["crypto_identify"]);
        store(&top, "linked", &["trachtenberg"]);
        std::os::unix::fs::symlink(format!("{top}/linked.json"), format!("{dir}/linked.json")).unwrap();
        // a name for another session's file (the id inside is not the name) is no session: `resume` refuses it too
        std::os::unix::fs::symlink(format!("{dir}/talk.json"), format!("{dir}/alias.json")).unwrap();
        let line = |id: &str| -> Vec<String> { ["--session-dir", &dir, id, "and the next one"].map(str::to_owned).to_vec() };
        let read = |id: &str, me: u32| crate::cli::chat::resumed_session_of(&|_: &str| String::new(), "resume", &line(id), me).is_some();
        // SAFETY: geteuid has no preconditions.
        let me = unsafe { libc::geteuid() };
        // this account's file is read, and a link is followed as `resume` follows it
        assert!(read("talk", me));
        assert!(read("linked", me));
        assert!(!read("alias", me));
        assert_eq!(auto(&[], &["resume", "--session-dir", &dir, "linked", "and the next one"]), MATH_ON);
        // the same files seen from another account are not opened: the owner is that of the file a link points at
        for other in [me.wrapping_add(1), 0, u32::MAX].into_iter().filter(|uid| *uid != me) {
            assert!(!read("talk", other), "{other}");
            assert!(!read("linked", other), "{other}");
        }
        let _ = std::fs::remove_dir_all(&top);
    }

    #[test]
    fn a_session_past_the_loaders_bound_is_not_read() {
        let dir = folder("bound");
        let good = history("long", &["crypto_identify", "trachtenberg"]);
        let resume = || auto(&[], &["resume", "--session-dir", &dir, "long", "and the next one"]);
        let padded =
            |len: u64| std::fs::write(format!("{dir}/long.json"), format!("{good}{}", " ".repeat(len as usize - good.len()))).unwrap();
        // white space after the session is still the session: at the session loader's bound it is read
        padded(crate::session::readfile::MAX_FILE_BYTES);
        assert_eq!(resume(), BOTH_ON);
        // one byte more: refused before it is read
        padded(crate::session::readfile::MAX_FILE_BYTES + 1);
        assert_eq!(resume(), BOTH_OFF);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn products_are_exact() {
        assert_eq!(product("0", "0"), "0");
        assert_eq!(product("123", "456"), "56088");
        assert_eq!(product(&"9".repeat(40), &"9".repeat(40)), format!("{}8{}1", "9".repeat(39), "0".repeat(39)));
    }

    #[test]
    fn long_numbers_are_no_rule() {
        assert_eq!(atoi("1844674407370955161600000000000000000009"), -1);
        assert_eq!(atoi("123456789"), 123456789);
        assert_eq!(atoi("12"), 12);
        assert_eq!(atoi("1a"), -1);
        let w = work_out("12", "1844674407370955161600000000000000000009").unwrap();
        assert_eq!(w.result, "22136092888451461939200000000000000000108");
    }
}
