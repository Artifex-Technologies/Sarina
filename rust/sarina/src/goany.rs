//! What Go's `encoding/json` puts in an `any`: nil, bool, float64, string, `[]any`, `map[string]any`. Tool arguments and
//! schemas travel in this form.

use std::collections::BTreeMap;

#[derive(Debug)]
pub enum Any {
    Null,
    Bool(bool),
    Number(f64),
    /// an `int` that Go code put in a map (a message's revision count): never decoded, written as a decimal
    Int(i64),
    /// a `json.Number`: the number's own text, from a decoder with UseNumber (the Chymaera ports read JSON that way)
    Num(String),
    String(String),
    Array(Vec<Any>),
    /// Go's map: one value per key, read in sorted order where Go's order would be random
    Object(BTreeMap<String, Any>),
}

impl Drop for Any {
    /// Without recursion: a value decoded from a document 10,000 levels deep (Go's limit) would need megabytes of stack to
    /// drop part by part.
    fn drop(&mut self) {
        let mut parts = match self {
            Any::Array(items) => std::mem::take(items),
            Any::Object(m) => std::mem::take(m).into_values().collect(),
            _ => return,
        };
        while let Some(mut v) = parts.pop() {
            match &mut v {
                Any::Array(items) => parts.append(items),
                Any::Object(m) => parts.extend(std::mem::take(m).into_values()),
                _ => {}
            }
        }
    }
}

/// How `Any::write_nested` writes a value: the brackets of a list and of a map, what stands between two parts, a key with
/// what follows it, and every other value.
pub(crate) struct Style {
    pub list: (&'static str, &'static str),
    pub map: (&'static str, &'static str),
    pub between: &'static str,
    pub key: fn(&mut String, &str),
    pub leaf: fn(&mut String, &Any),
}

impl Any {
    /// The value as text in the given style, without recursion: a model's tool arguments may be 10,000 levels deep.
    pub(crate) fn write_nested(&self, style: &Style) -> String {
        enum Rest<'a> {
            List(std::slice::Iter<'a, Any>),
            Map(std::collections::btree_map::Iter<'a, String, Any>),
        }
        let mut out = String::new();
        // the lists and maps that are open, each with its parts still to write
        let mut open: Vec<Rest> = Vec::new();
        let mut next = Some(self);
        while let Some(v) = next {
            // whether the part to come is its list's or map's first
            let mut first = match v {
                Any::Array(a) => {
                    out.push_str(style.list.0);
                    open.push(Rest::List(a.iter()));
                    true
                }
                Any::Object(m) => {
                    out.push_str(style.map.0);
                    open.push(Rest::Map(m.iter()));
                    true
                }
                _ => {
                    (style.leaf)(&mut out, v);
                    false
                }
            };
            next = loop {
                let Some(top) = open.last_mut() else { break None };
                let (key, part, end) = match top {
                    Rest::List(parts) => (None, parts.next(), style.list.1),
                    Rest::Map(parts) => match parts.next() {
                        Some((k, x)) => (Some(k), Some(x), style.map.1),
                        None => (None, None, style.map.1),
                    },
                };
                if part.is_some() {
                    if !first {
                        out.push_str(style.between);
                    }
                    if let Some(k) = key {
                        (style.key)(&mut out, k);
                    }
                    break part;
                }
                out.push_str(end);
                open.pop();
                first = false;
            };
        }
        out
    }
}

impl PartialEq for Any {
    /// Without recursion, as the drop and the copy: two values decoded from documents 10,000 levels deep are compared
    /// pair by pair from a list of the pairs still to look at.
    fn eq(&self, other: &Any) -> bool {
        let mut pairs = vec![(self, other)];
        while let Some(pair) = pairs.pop() {
            match pair {
                (Any::Null, Any::Null) => {}
                (Any::Bool(a), Any::Bool(b)) if a == b => {}
                (Any::Number(a), Any::Number(b)) if a == b => {}
                (Any::Int(a), Any::Int(b)) if a == b => {}
                (Any::Num(a), Any::Num(b)) | (Any::String(a), Any::String(b)) if a == b => {}
                (Any::Array(a), Any::Array(b)) if a.len() == b.len() => pairs.extend(a.iter().zip(b)),
                (Any::Object(a), Any::Object(b)) if a.len() == b.len() => {
                    for ((ka, va), (kb, vb)) in a.iter().zip(b) {
                        if ka != kb {
                            return false;
                        }
                        pairs.push((va, vb));
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

impl Clone for Any {
    /// Without recursion, as the drop: a file's JSON may be 10,000 levels deep, and a copy part by part would need
    /// megabytes of stack on whatever thread read it.
    fn clone(&self) -> Any {
        self.map_leaves(|v| match v {
            Any::Bool(b) => Any::Bool(*b),
            Any::Number(f) => Any::Number(*f),
            Any::Int(i) => Any::Int(*i),
            Any::Num(n) => Any::Num(n.clone()),
            Any::String(s) => Any::String(s.clone()),
            // a list or a map never comes here
            Any::Null | Any::Array(_) | Any::Object(_) => Any::Null,
        })
    }
}

/// A list or a map being copied by [`Any::map_leaves`]: what is left of it, the copy so far, a map's key in hand.
enum Copying<'a> {
    Array(std::slice::Iter<'a, Any>, Vec<Any>),
    Object(std::collections::btree_map::Iter<'a, String, Any>, BTreeMap<String, Any>, Option<&'a String>),
}

impl Any {
    /// A copy with the same lists and maps, in which every other value is what `leaf` makes of it. Without recursion
    /// (a loop over a stack of its own), so the depth of the value costs no thread's stack.
    pub fn map_leaves(&self, leaf: impl Fn(&Any) -> Any) -> Any {
        let mut stack: Vec<Copying> = Vec::new();
        // a value to copy next, and a finished copy for the list or map on top of the stack
        let mut next = Some(self);
        let mut done: Option<Any> = None;
        loop {
            if let Some(v) = next.take() {
                match v {
                    Any::Array(items) => stack.push(Copying::Array(items.iter(), Vec::with_capacity(items.len()))),
                    Any::Object(m) => stack.push(Copying::Object(m.iter(), BTreeMap::new(), None)),
                    other => done = Some(leaf(other)),
                }
            }
            match stack.last_mut() {
                None => return done.unwrap_or(Any::Null),
                Some(Copying::Array(rest, out)) => {
                    out.extend(done.take());
                    match rest.next() {
                        Some(item) => next = Some(item),
                        None => {
                            let out = std::mem::take(out);
                            stack.pop();
                            done = Some(Any::Array(out));
                        }
                    }
                }
                Some(Copying::Object(rest, out, key)) => {
                    if let (Some(k), Some(v)) = (key.take(), done.take()) {
                        out.insert(k.clone(), v);
                    }
                    match rest.next() {
                        Some((k, v)) => {
                            *key = Some(k);
                            next = Some(v);
                        }
                        None => {
                            let out = std::mem::take(out);
                            stack.pop();
                            done = Some(Any::Object(out));
                        }
                    }
                }
            }
        }
    }

    /// The map inside, taken out (a pattern cannot move out of a type with its own Drop), or the value back.
    pub fn into_object(mut self) -> Result<BTreeMap<String, Any>, Any> {
        match &mut self {
            Any::Object(m) => Ok(std::mem::take(m)),
            _ => Err(self),
        }
    }

    /// The list inside, taken out, or the value back.
    pub fn into_array(mut self) -> Result<Vec<Any>, Any> {
        match &mut self {
            Any::Array(items) => Ok(std::mem::take(items)),
            _ => Err(self),
        }
    }

    /// The string inside, taken out, or the value back.
    pub fn into_string(mut self) -> Result<String, Any> {
        match &mut self {
            Any::String(s) => Ok(std::mem::take(s)),
            _ => Err(self),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `levels` lists or maps one inside the other around a string, built and dropped without recursion.
    pub(crate) fn nested(levels: usize, maps: bool) -> Any {
        let mut v = Any::String("deep".into());
        for _ in 0..levels {
            v = if maps { Any::Object(BTreeMap::from([("a".to_owned(), v)])) } else { Any::Array(vec![v]) };
        }
        v
    }

    /// How many lists and maps deep the first leaf is, and the leaf.
    pub(crate) fn depth(v: &Any) -> (usize, &Any) {
        let (mut n, mut v) = (0, v);
        loop {
            v = match v {
                Any::Array(items) if !items.is_empty() => &items[0],
                Any::Object(m) if !m.is_empty() => m.values().next().unwrap_or(v),
                leaf => return (n, leaf),
            };
            n += 1;
        }
    }

    /// Runs `f` on a thread with a 256 KiB stack: a walk that recursed through 9,990 levels would overflow it and end
    /// the whole test process.
    pub(crate) fn on_a_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new().stack_size(256 << 10).spawn(f).unwrap().join().unwrap()
    }

    #[test]
    fn a_copy_is_the_same_value() {
        let text = r#"{"a":[1,2.5,"x",null,true,{"b":[]},{}],"c":{"d":{"e":[[],[[3]]]}},"f":"g","h":null}"#;
        let (v, err) = crate::gojson::unmarshal_any(text.as_bytes());
        assert!(err.is_none());
        let mut with_ints = v.clone().into_object().unwrap();
        with_ints.insert("i".into(), Any::Int(7));
        with_ints.insert("n".into(), Any::Num("1e400".into()));
        let v = Any::Object(with_ints);
        assert_eq!(v.clone(), v);
        for leaf in [Any::Null, Any::Bool(true), Any::Number(1.5), Any::Int(-3), Any::Num("12".into()), Any::String("s".into())] {
            assert_eq!(leaf.clone(), leaf);
        }
        assert_eq!(Any::Array(Vec::new()).clone(), Any::Array(Vec::new()));
        assert_eq!(Any::Object(BTreeMap::new()).clone(), Any::Object(BTreeMap::new()));
    }

    #[test]
    fn equal_is_what_the_derived_comparison_was() {
        let v = |text: &str| crate::gojson::unmarshal_any(text.as_bytes()).0;
        let a = r#"{"a":[1,2.5,"x",null,true,{"b":[]},{}],"c":{"d":[[],[[3]]]}}"#;
        assert!(v(a) == v(a));
        for other in [
            r#"{"a":[1,2.5,"x",null,true,{"b":[]},{}],"c":{"d":[[],[[4]]]}}"#,
            r#"{"a":[1,2.5,"x",null,true,{"b":[]}],"c":{"d":[[],[[3]]]}}"#,
            r#"{"a":[1,2.5,"x",null,true,{"b":[]},{}],"e":{"d":[[],[[3]]]}}"#,
            r#"{"a":[1,2.5,"x",null,false,{"b":[]},{}],"c":{"d":[[],[[3]]]}}"#,
            r#"{"a":[1,2.5,"x",null,true,{"b":[]},{}],"c":{"d":[[],[[3]]]},"z":1}"#,
            r#"{"a":[1,2.5,"x",0,true,{"b":[]},{}],"c":{"d":[[],[[3]]]}}"#,
            r#"[]"#,
        ] {
            assert!(v(a) != v(other), "{other}");
        }
        // one kind is never another, whatever it holds
        let kinds = [
            Any::Null,
            Any::Bool(false),
            Any::Number(0.0),
            Any::Int(0),
            Any::Num("0".into()),
            Any::String("0".into()),
            Any::Array(Vec::new()),
            Any::Object(BTreeMap::new()),
        ];
        for (i, a) in kinds.iter().enumerate() {
            for (j, b) in kinds.iter().enumerate() {
                assert_eq!(a == b, i == j, "{a:?} and {b:?}");
            }
        }
        assert!(Any::Number(f64::NAN) != Any::Number(f64::NAN));
        assert!(Any::Num("1.0".into()) != Any::Num("1".into()));
    }

    /// What `#[derive(PartialEq)]` compared before the comparison was written by hand: part by part, down the value.
    fn derived(a: &Any, b: &Any) -> bool {
        match (a, b) {
            (Any::Null, Any::Null) => true,
            (Any::Bool(x), Any::Bool(y)) => x == y,
            (Any::Number(x), Any::Number(y)) => x == y,
            (Any::Int(x), Any::Int(y)) => x == y,
            (Any::Num(x), Any::Num(y)) | (Any::String(x), Any::String(y)) => x == y,
            (Any::Array(x), Any::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| derived(p, q)),
            (Any::Object(x), Any::Object(y)) => x.len() == y.len() && x.iter().zip(y).all(|((k, p), (l, q))| k == l && derived(p, q)),
            _ => false,
        }
    }

    /// A made-up value from few leaves, so that two of them are often alike: zero and minus zero, not-a-number, the same
    /// digits as an int, a float, a `json.Number` and a text, empty lists and maps, keys that differ in case only.
    fn made_up(next: &mut impl FnMut() -> usize, depth: usize) -> Any {
        let texts = ["", "0", "1.0", "a"];
        match next() % if depth == 0 { 6 } else { 9 } {
            0 => Any::Null,
            1 => Any::Bool(next() & 1 == 0),
            2 => Any::Number([0.0, -0.0, 1.0, f64::NAN, f64::INFINITY][next() % 5]),
            3 => Any::Int([0, 1, -1][next() % 3]),
            4 => Any::Num(texts[next() % 4].into()),
            5 => Any::String(texts[next() % 4].into()),
            6 => Any::Array((0..next() % 4).map(|_| made_up(next, depth - 1)).collect()),
            _ => Any::Object((0..next() % 4).map(|_| (["", "a", "A", "b"][next() % 4].to_owned(), made_up(next, depth - 1))).collect()),
        }
    }

    /// One part of the value, picked by chance, replaced by another made-up value.
    fn changed(v: &mut Any, next: &mut impl FnMut() -> usize) {
        match v {
            Any::Array(items) if !items.is_empty() && next() & 3 != 0 => {
                let at = next() % items.len();
                changed(&mut items[at], next)
            }
            Any::Object(m) if !m.is_empty() && next() & 3 != 0 => {
                let at = next() % m.len();
                changed(m.values_mut().nth(at).unwrap(), next)
            }
            _ => *v = made_up(next, 1),
        }
    }

    #[test]
    fn equal_agrees_with_the_derived_comparison_on_made_up_values() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as usize
        };
        let (mut same, mut differ) = (0, 0);
        for round in 0..30_000 {
            let a = made_up(&mut next, 3);
            let b = match round % 3 {
                0 => a.clone(),
                1 => {
                    let mut b = a.clone();
                    changed(&mut b, &mut next);
                    b
                }
                _ => made_up(&mut next, 3),
            };
            let want = derived(&a, &b);
            assert_eq!(a == b, want, "{a:?} and {b:?}");
            assert_eq!(b == a, want, "{b:?} and {a:?}");
            // a value is itself unless it holds what is equal to nothing, as before
            assert_eq!(a == a.clone(), derived(&a, &a), "{a:?}");
            if want {
                same += 1;
            } else {
                differ += 1;
            }
        }
        assert!(same > 3_000 && differ > 3_000, "{same} pairs alike, {differ} not: the values made up do not test both");
        assert!(Any::Number(0.0) == Any::Number(-0.0));
        assert!(Any::Array(vec![Any::Number(f64::NAN)]) != Any::Array(vec![Any::Number(f64::NAN)]));
        assert!(Any::Object(BTreeMap::new()) != Any::Array(Vec::new()));
    }

    #[test]
    fn two_deep_values_are_compared_without_the_stack() {
        for maps in [false, true] {
            let (same, other) = on_a_small_stack(move || {
                let (a, b) = (nested(9_990, maps), nested(9_990, maps));
                (a == b, a == nested(9_989, maps) || a == nested(9_990, !maps))
            });
            assert!(same && !other);
        }
    }

    #[test]
    fn a_copy_of_a_deep_value_needs_no_stack() {
        for maps in [false, true] {
            let (levels, leaf) = on_a_small_stack(move || {
                let copy = nested(9_990, maps).clone();
                let (n, leaf) = depth(&copy);
                (n, leaf.clone())
            });
            assert_eq!((levels, leaf), (9_990, Any::String("deep".into())));
        }
    }
}
