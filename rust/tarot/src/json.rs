//! No Go file: what Go's `encoding/json` did by reflection for the tarot program's structs. Reading is by member name from
//! a `gojson::Value` (the last of duplicate names wins, a member of the wrong type is left out, as Go leaves the field at
//! its zero value); writing goes through `gojson::Obj`, member by member in the Go struct's order.

use sarina::gojson::{self, Obj, Value};

/// The members of an object (none for anything else).
pub fn members(v: &Value) -> &[(String, Value)] {
    match v {
        Value::Object(m) => m,
        _ => &[],
    }
}

/// One member of an object by name.
pub fn member<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    members(v).iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// One member of an object by name, `null` when it is not there.
pub fn member_or_null<'a>(v: &'a Value, key: &str) -> &'a Value {
    static NULL: Value = Value::Null;
    member(v, key).unwrap_or(&NULL)
}

/// A string member.
pub fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    match member(v, key) {
        Some(Value::String(s)) => Some(s),
        _ => None,
    }
}

/// A string member, "" when it is not there.
pub fn text_or_empty(v: &Value, key: &str) -> String {
    text(v, key).unwrap_or_default().to_owned()
}

/// A whole-number member (a fraction or an exponent is not one, as Go refuses them for an int field).
pub fn int(v: &Value, key: &str) -> Option<i64> {
    match member(v, key) {
        Some(Value::Number(n)) => n.parse().ok(),
        _ => None,
    }
}

/// A true or false member.
pub fn flag(v: &Value, key: &str) -> Option<bool> {
    match member(v, key) {
        Some(Value::Bool(b)) => Some(*b),
        _ => None,
    }
}

/// The elements of a list member (none when it is missing, null or not a list).
pub fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    match member(v, key) {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

/// A document as compact JSON again, numbers with their own text (an MCP request's id goes back as it came).
pub fn write_value(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(n),
        Value::String(s) => gojson::write_str(out, s, true),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Object(m) => {
            out.push('{');
            for (i, (k, item)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                gojson::write_str(out, k, true);
                out.push(':');
                write_value(out, item);
            }
            out.push('}');
        }
    }
}

/// A JSON list of values already written as JSON.
pub fn array<I: IntoIterator<Item = String>>(items: I) -> String {
    let mut out = String::from("[");
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&item);
    }
    out.push(']');
    out
}

/// A JSON list of strings.
pub fn strings<S: AsRef<str>>(items: &[S]) -> String {
    array(items.iter().map(|s| quoted(s.as_ref())))
}

/// One string as JSON, as Go's `Marshal` writes it.
pub fn quoted(s: &str) -> String {
    let mut out = String::new();
    gojson::write_str(&mut out, s, true);
    out
}

/// A new object writer with Go's `Marshal` escaping.
pub fn obj() -> Obj {
    Obj::new(true)
}

/// The finished object. `Obj` can only fail on a float it cannot write, and nothing here writes floats.
pub fn end(o: Obj) -> String {
    o.end().unwrap_or_else(|_| "{}".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_are_read_by_name_and_type() {
        let v = gojson::parse(br#"{"a":"x","n":7,"n":8,"f":1.5,"b":true,"l":[1,2],"a2":3}"#).unwrap();
        assert_eq!(text(&v, "a"), Some("x"));
        assert_eq!(text(&v, "n"), None);
        assert_eq!(int(&v, "n"), Some(8), "the last of two members with one name wins");
        assert_eq!(int(&v, "f"), None, "a fraction is not a whole number");
        assert_eq!(flag(&v, "b"), Some(true));
        assert_eq!(list(&v, "l").len(), 2);
        assert!(list(&v, "a").is_empty() && list(&v, "missing").is_empty());
        assert!(members(&Value::Null).is_empty());
    }

    #[test]
    fn a_document_is_written_back_as_it_came() {
        for doc in [r#"{"id":12345678901234567890,"x":[1,"a\"b",null,true,{"y":-0.5e3}]}"#, "\"abc\"", "17", "null"] {
            let mut out = String::new();
            write_value(&mut out, &gojson::parse(doc.as_bytes()).unwrap());
            assert_eq!(out, doc);
        }
        assert_eq!(strings(&["a", "b<c"]), r#"["a","b\u003cc"]"#, "as Go's Marshal escapes it");
        assert_eq!(array(Vec::new()), "[]");
        assert_eq!(end(obj().str("k", "v").int("n", 2)), r#"{"k":"v","n":2}"#);
    }
}
