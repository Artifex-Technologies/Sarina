//! Go: `go/chymaera/internal/pyfmt`. The few Python rendering and truthiness rules the Chymaera ports keep, so report text
//! stays byte-compatible with the original Python (str(True) is "True", repr of a string uses single quotes, ...). A float64
//! is written as Go writes it (`1`, not Python's `1.0`): the Go code does that, and the port follows the Go code.

use crate::goany::{Any, Style};
use crate::gotext::{float_v, parse_float};

/// Python's bool(v) for JSON-decoded values.
pub fn truthy(v: &Any) -> bool {
    match v {
        Any::Null => false,
        Any::Bool(b) => *b,
        Any::String(s) => !s.is_empty(),
        // Go: json.Number.Float64 failing (out of range) counts as true
        Any::Num(n) => !parse_float(n).is_ok_and(|f| f == 0.0),
        Any::Number(f) => *f != 0.0,
        Any::Int(i) => *i != 0,
        Any::Array(a) => !a.is_empty(),
        Any::Object(m) => !m.is_empty(),
    }
}

/// Python's str(v).
pub fn str(v: &Any) -> String {
    match v {
        Any::String(s) => s.clone(),
        _ => repr(v),
    }
}

/// Python's repr(v) for JSON-decoded values.
pub fn repr(v: &Any) -> String {
    v.write_nested(&REPR)
}

fn repr_leaf(out: &mut String, v: &Any) {
    match v {
        Any::Null => out.push_str("None"),
        Any::Bool(true) => out.push_str("True"),
        Any::Bool(false) => out.push_str("False"),
        Any::String(s) => out.push_str(&repr_string(s)),
        Any::Num(n) => out.push_str(n),
        Any::Number(f) => out.push_str(&float_v(*f)),
        Any::Int(i) => out.push_str(&i.to_string()), // Go: fmt.Sprint
        Any::Array(_) | Any::Object(_) => {}         // written part by part (`REPR`)
    }
}

static REPR: Style = Style {
    list: ("[", "]"),
    map: ("{", "}"),
    between: ", ",
    key: |out, k| {
        out.push_str(&repr_string(k));
        out.push_str(": ");
    },
    leaf: repr_leaf,
};

/// Python's type(v).__name__ for JSON-decoded values. A float64 is "object", as the Go code has no case for it.
pub fn type_name(v: &Any) -> &'static str {
    match v {
        Any::Null => "NoneType",
        Any::Bool(_) => "bool",
        Any::String(_) => "str",
        Any::Num(n) if n.contains(['.', 'e', 'E']) => "float",
        Any::Num(_) => "int",
        Any::Array(_) => "list",
        Any::Object(_) => "dict",
        Any::Number(_) | Any::Int(_) => "object",
    }
}

/// Python's repr(s) for a string: single quotes unless the text holds one and no double quote.
pub fn repr_string(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut b = String::with_capacity(s.len() + 2);
    b.push(quote);
    for r in s.chars() {
        match r {
            '\\' => b.push_str("\\\\"),
            c if c == quote => {
                b.push('\\');
                b.push(c);
            }
            '\n' => b.push_str("\\n"),
            '\r' => b.push_str("\\r"),
            '\t' => b.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => b.push_str(&format!("\\x{:02x}", c as u32)),
            c => b.push(c),
        }
    }
    b.push(quote);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As deep as the JSON reader lets a document be, on a thread with a small stack.
    #[test]
    fn a_value_of_any_depth_is_written_without_a_deep_stack() {
        let run = || {
            let text = format!("{}{}", "[1,{\"a'b\":".repeat(4_999), "[]".to_string() + &"},null]".repeat(4_999));
            let (v, e) = crate::gojson::unmarshal_any(text.as_bytes());
            assert!(e.is_none(), "{e:?}");
            let got = repr(&v);
            assert!(
                got.starts_with("[1, {\"a'b\": [1, {") && got.ends_with("}, None], }, None]".replace("], }", "]}").as_str()),
                "{}",
                &got[got.len() - 40..]
            );
            assert_eq!(got.matches("[]").count(), 1);
        };
        std::thread::Builder::new().stack_size(256 << 10).spawn(run).unwrap().join().unwrap();
        let (v, _) = crate::gojson::unmarshal_any(br#"{"b":[],"a":{},"c":[true,"x",[1.5]],"d":[[],[]]}"#);
        assert_eq!(repr(&v), "{'a': {}, 'b': [], 'c': [True, 'x', [1.5]], 'd': [[], []]}");
    }
}
