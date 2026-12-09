//! What Go's `encoding/json` puts in an `any`: nil, bool, float64, string, `[]any`, `map[string]any`. Tool arguments and
//! schemas travel in this form.

use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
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
