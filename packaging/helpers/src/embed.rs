//! Text embeddings (Python's `embeddings.py`): a sentence-embedding model's ONNX export (`model.onnx` and `tokenizer.json`
//! in one folder, what `optimum-cli export onnx` writes) run on the processor, its token vectors mean-pooled over the real
//! tokens and L2-normalised. No model is ever downloaded; the operator gives the folder.
//!
//! The arithmetic is the Python's, step for step, so the same ONNX Runtime gives the same bits: the token vectors are
//! widened to f64 and summed row after row as NumPy's `sum(axis=0)` does, then divided by the token count; norms, dot
//! products and cosines add up with Python 3.12's `sum()` (Neumaier's compensated sum), not a plain loop.
//!
//! Not the Python's: the texts go through the model `BATCH` at a time, and only each text's pooled vector is kept (the
//! Python ran every text in one batch, so memory grew with the number of texts: thousands of saved sessions asked for tens of
//! gigabytes). Up to `BATCH` texts the result is the same bits. Beyond that each batch is padded to its own longest text
//! where one batch padded to the longest of all: with a model that takes an attention mask the vectors differ in the last
//! bits at most; a model without one attends to the padding, so its vectors depend on the padding, as they always did.

use crate::ortrt;
use crate::pyjson::PStr;
use ort::session::{Session, SessionInputValue};
use ort::value::{Tensor, TensorElementType, ValueType};
use std::borrow::Cow;
use std::path::Path;
use tokenizers::{PaddingParams, Tokenizer, TruncationParams};

/// The tokenizer's truncation, as the Python set it.
pub const MAX_LENGTH: usize = 256;

/// The most texts run through the model at once. 32 texts of 256 tokens are about 13 MB of token vectors for a 384-wide
/// model and about 100 MB for one layer's attention of 12 heads, whatever the number of texts asked for; and every recorded
/// run (at most 14 sessions, a handful of texts for serve and classify) still is one batch, so its answers are the same bits.
pub const BATCH: usize = 32;

/// `run` over `texts`, at most `size` at a time, the vectors in the texts' order. An error ends it.
pub fn in_batches<T>(
    texts: &[T],
    size: usize,
    mut run: impl FnMut(&[T]) -> Result<Vec<Vec<f64>>, String>,
) -> Result<Vec<Vec<f64>>, String> {
    let mut out = Vec::with_capacity(texts.len());
    for batch in texts.chunks(size.max(1)) {
        let vectors = run(batch)?;
        if vectors.len() != batch.len() {
            return Err(format!("{} vectors for {} texts", vectors.len(), batch.len()));
        }
        out.extend(vectors);
    }
    Ok(out)
}

/// The model's token vectors as it gave them: read one number at a time, widened as it is added up (f32 to f64 is exact),
/// so no second copy of the whole output is made.
enum Tokens<'a> {
    F32(&'a [f32]),
    F64(&'a [f64]),
}

impl Tokens<'_> {
    fn at(&self, i: usize) -> f64 {
        match self {
            Tokens::F32(d) => d[i] as f64,
            Tokens::F64(d) => d[i],
        }
    }
}

/// Python's `str(Path(p))`: separators collapsed (a leading "//" kept), "." parts and a trailing "/" dropped, "" is ".".
pub fn pathlib_str(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let root = if p.starts_with("//") && !p.starts_with("///") {
        "//"
    } else if p.starts_with('/') {
        "/"
    } else {
        ""
    };
    let parts: Vec<&str> = p.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    let out = format!("{root}{}", parts.join("/"));
    if out.is_empty() {
        ".".into()
    } else {
        out
    }
}

/// `Path(dir) / name`, as str()
pub fn path_join(dir: &str, name: &str) -> String {
    let d = pathlib_str(dir);
    if d == "." {
        name.to_string()
    } else if d.ends_with('/') {
        format!("{d}{name}")
    } else {
        format!("{d}/{name}")
    }
}

/// Python 3.12's `sum()` of floats: starts from the int 0 (so the first item is `0 + x`), then Neumaier's compensated sum.
pub fn py_sum(it: impl IntoIterator<Item = f64>) -> f64 {
    let mut it = it.into_iter();
    let Some(first) = it.next() else { return 0.0 };
    let mut f = 0.0 + first;
    let mut c = 0.0f64;
    for x in it {
        let t = f + x;
        if f.abs() >= x.abs() {
            c += (f - t) + x;
        } else {
            c += (x - t) + f;
        }
        f = t;
    }
    if c != 0.0 && c.is_finite() {
        f += c;
    }
    f
}

pub fn normalize(v: Vec<f64>) -> Vec<f64> {
    let norm = py_sum(v.iter().map(|x| x * x)).sqrt();
    if norm == 0.0 {
        return v;
    }
    v.into_iter().map(|x| x / norm).collect()
}

/// `cosine_similarity` (the vectors are the same length: one model made them)
pub fn cosine(a: &[f64], b: &[f64]) -> f64 {
    let dot = py_sum(a.iter().zip(b).map(|(x, y)| x * y));
    let na = py_sum(a.iter().map(|x| x * x)).sqrt();
    let nb = py_sum(b.iter().map(|y| y * y)).sqrt();
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    dot / (na * nb)
}

/// `rank_by_similarity`: highest first, ties in their first order (Python's sort is stable, also reversed), then `[:top_k]`.
pub fn rank<T: Clone>(query: &[f64], candidates: &[(T, Vec<f64>)], top_k: Option<i64>) -> Vec<(T, f64)> {
    let mut scored: Vec<(T, f64)> = candidates.iter().map(|(l, v)| (l.clone(), cosine(query, v))).collect();
    // list.sort(key=..., reverse=True): reversing keeps equal items in order; NaN compares false both ways in Python, here
    // it sorts as equal to everything, which is the order Python's merge leaves an all-NaN list in
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    if let Some(k) = top_k {
        let n = scored.len() as i64;
        let end = if k < 0 { (n + k).max(0) } else { k.min(n) };
        scored.truncate(end as usize);
    }
    scored
}

/// The Python's `TextEncodeInput must be ...`: a text holding a lone surrogate, which its tokenizer could not take.
pub const SURROGATE_ERROR: &str = "TextEncodeInput must be Union[TextInputSequence, Tuple[InputSequence, InputSequence]]";

pub struct EmbeddingModel {
    session: Session,
    tokenizer: Tokenizer,
    inputs: Vec<String>,
    optional: Vec<bool>,
}

impl EmbeddingModel {
    /// `EmbeddingModel(model_dir)`: the error is the text the Python's exception carried.
    pub fn load(model_dir: &str) -> Result<EmbeddingModel, String> {
        ortrt::environment()?;
        let model_path = path_join(model_dir, "model.onnx");
        let tokenizer_path = path_join(model_dir, "tokenizer.json");
        let shown = pathlib_str(model_dir);
        if !Path::new(&model_path).is_file() {
            return Err(format!("no model.onnx in {shown}"));
        }
        if !Path::new(&tokenizer_path).is_file() {
            return Err(format!("no tokenizer.json in {shown}"));
        }
        let session = ortrt::cpu_session(&model_path)?;
        let mut tokenizer = Tokenizer::from_file(&tokenizer_path).map_err(|e| e.to_string())?;
        tokenizer.with_truncation(Some(TruncationParams { max_length: MAX_LENGTH, ..Default::default() })).map_err(|e| e.to_string())?;
        tokenizer.with_padding(Some(PaddingParams::default()));
        let inputs = session.inputs().iter().map(|i| i.name().to_string()).collect();
        let optional = session.inputs().iter().map(|i| matches!(i.dtype(), ValueType::Optional(_))).collect();
        Ok(EmbeddingModel { session, tokenizer, inputs, optional })
    }

    /// One L2-normalised vector per text (`embed`), `BATCH` texts at a time.
    pub fn embed(&mut self, texts: &[PStr]) -> Result<Vec<Vec<f64>>, String> {
        if texts.iter().any(|t| t.lone) {
            return Err(SURROGATE_ERROR.into());
        }
        in_batches(texts, BATCH, |batch| self.embed_batch(batch))
    }

    /// One batch through the model: padded to its longest text, pooled, normalised.
    fn embed_batch(&mut self, texts: &[PStr]) -> Result<Vec<Vec<f64>>, String> {
        let encs = self.tokenizer.encode_batch(texts.iter().map(|t| t.s.as_str()).collect::<Vec<_>>(), true).map_err(|e| e.to_string())?;
        let batch = encs.len();
        let seq = encs.first().map(|e| e.get_ids().len()).unwrap_or(0);
        let flat = |f: &dyn Fn(&tokenizers::Encoding) -> &[u32]| -> Vec<i64> {
            encs.iter().flat_map(|e| f(e).iter().map(|&x| x as i64)).collect()
        };
        let ids = flat(&|e| e.get_ids());
        let mask = flat(&|e| e.get_attention_mask());
        let types = flat(&|e| e.get_type_ids());
        let mut feed: Vec<(&str, Vec<i64>)> = vec![("input_ids", ids), ("attention_mask", mask.clone())];
        if self.inputs.iter().any(|n| n == "token_type_ids") {
            feed.push(("token_type_ids", types));
        }
        feed.retain(|(n, _)| self.inputs.iter().any(|i| i == n));
        // the Python binding's own check, worded as it words it
        let missing: Vec<&String> = self
            .inputs
            .iter()
            .zip(&self.optional)
            .filter(|(n, opt)| !**opt && !feed.iter().any(|(f, _)| f == *n))
            .map(|(n, _)| n)
            .collect();
        if !missing.is_empty() {
            let list = |v: Vec<&str>| format!("[{}]", v.iter().map(|s| sarina_voice::py::str_repr(s)).collect::<Vec<_>>().join(", "));
            return Err(format!(
                "Required inputs ({}) are missing from input feed ({}).",
                list(missing.iter().map(|s| s.as_str()).collect()),
                list(feed.iter().map(|(n, _)| *n).collect())
            ));
        }
        let mut values: Vec<(Cow<'_, str>, SessionInputValue<'_>)> = Vec::new();
        for (name, data) in feed {
            let t = Tensor::from_array((vec![batch as i64, seq as i64], data)).map_err(|e| e.to_string())?;
            values.push((Cow::Owned(name.to_string()), t.into_dyn().into()));
        }
        let out = self.session.run(values).map_err(ortrt::python_error)?;
        let first = &out[0];
        let (shape, data): (Vec<i64>, Tokens<'_>) = match first.dtype() {
            ValueType::Tensor { ty: TensorElementType::Float32, .. } => {
                let (s, d) = first.try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
                (s.to_vec(), Tokens::F32(d))
            }
            ValueType::Tensor { ty: TensorElementType::Float64, .. } => {
                let (s, d) = first.try_extract_tensor::<f64>().map_err(|e| e.to_string())?;
                (s.to_vec(), Tokens::F64(d))
            }
            other => return Err(format!("the model's first output is {other}, not float token vectors")),
        };
        let (rows, hidden, per_row) = match shape.as_slice() {
            [b, s, h] if *b as usize == batch => (*s as usize, *h as usize, true),
            // a model that pools itself: (batch, hidden); the Python's NumPy broadcast the one vector over every token
            [b, h] if *b as usize == batch => (seq, *h as usize, false),
            _ => return Err(format!("the model's first output has shape {shape:?}, not (batch, tokens, hidden)")),
        };
        let mut vectors = Vec::with_capacity(batch);
        for i in 0..batch {
            let m = &mask[i * seq..(i + 1) * seq];
            let count: f64 = m.iter().map(|&x| x as f64).sum();
            if count == 0.0 {
                vectors.push(normalize(vec![0.0; hidden]));
                continue;
            }
            let row = |r: usize| if per_row { (i * rows + r) * hidden } else { i * hidden };
            let mut acc: Vec<f64> = (0..hidden).map(|k| data.at(row(0) + k) * m[0] as f64).collect();
            for (r, &mr) in m.iter().enumerate().take(rows.min(seq)).skip(1) {
                let w = mr as f64;
                let start = row(r);
                for (k, a) in acc.iter_mut().enumerate() {
                    *a += data.at(start + k) * w;
                }
            }
            vectors.push(normalize(acc.into_iter().map(|x| x / count).collect()));
        }
        Ok(vectors)
    }

    pub fn embed_one(&mut self, text: &PStr) -> Result<Vec<f64>, String> {
        Ok(self.embed(std::slice::from_ref(text))?.remove(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pathlib() {
        assert_eq!(pathlib_str(""), ".");
        assert_eq!(pathlib_str("a//b/"), "a/b");
        assert_eq!(pathlib_str("./a/./b"), "a/b");
        assert_eq!(pathlib_str("//x"), "//x");
        assert_eq!(pathlib_str("///x"), "/x");
        assert_eq!(pathlib_str("/"), "/");
        assert_eq!(path_join(".", "model.onnx"), "model.onnx");
        assert_eq!(path_join("/", "model.onnx"), "/model.onnx");
    }

    #[test]
    fn python_sum() {
        // Neumaier keeps what a plain loop loses
        assert_eq!(py_sum([1e16, 1.0, -1e16]), 1.0);
        assert_eq!(py_sum([]), 0.0);
        assert!(py_sum([-0.0]).is_sign_positive());
        assert_eq!(py_sum([0.1; 10]), 1.0);
    }

    #[test]
    fn batches_are_bounded_and_keep_the_order() {
        let texts: Vec<usize> = (0..100).collect();
        let mut sizes = Vec::new();
        let vectors = in_batches(&texts, BATCH, |batch| {
            sizes.push(batch.len());
            Ok(batch.iter().map(|&t| vec![t as f64]).collect())
        })
        .unwrap();
        assert_eq!(sizes, [32, 32, 32, 4], "no batch above {BATCH}");
        assert_eq!(vectors, texts.iter().map(|&t| vec![t as f64]).collect::<Vec<_>>(), "one vector per text, in order");
        // the same vectors as one batch of all gives
        let whole = in_batches(&texts, texts.len(), |batch| Ok(batch.iter().map(|&t| vec![t as f64]).collect())).unwrap();
        assert_eq!(vectors, whole);
        // nothing to embed: the model is not run
        assert_eq!(in_batches(&[] as &[usize], BATCH, |_| panic!("run for no text")), Ok(Vec::new()));
    }

    #[test]
    fn a_batch_that_fails_ends_the_run() {
        let texts: Vec<usize> = (0..100).collect();
        let mut runs = 0;
        let r = in_batches(&texts, BATCH, |batch| {
            runs += 1;
            if batch[0] == 32 {
                return Err("the second batch failed".to_string());
            }
            Ok(batch.iter().map(|&t| vec![t as f64]).collect())
        });
        assert_eq!(r, Err("the second batch failed".to_string()));
        assert_eq!(runs, 2, "no batch is run after the one that failed");
        // a model that answers with fewer vectors than texts is an error, not a shifted list
        assert!(in_batches(&texts, BATCH, |_| Ok(vec![vec![0.0]])).is_err());
    }

    #[test]
    fn ranking() {
        let c = vec![("a", vec![1.0, 0.0]), ("b", vec![0.0, 1.0]), ("c", vec![1.0, 0.0])];
        let r = rank(&[1.0, 0.0], &c, None);
        assert_eq!(r.iter().map(|x| x.0).collect::<Vec<_>>(), ["a", "c", "b"]);
        assert_eq!(rank(&[1.0, 0.0], &c, Some(-1)).len(), 2);
        assert_eq!(rank(&[1.0, 0.0], &c, Some(0)).len(), 0);
        assert_eq!(rank(&[1.0, 0.0], &c, Some(99)).len(), 3);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
    }
}
