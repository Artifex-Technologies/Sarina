//! sarina-voiced against the recorded answers of the Python service it was ported from (labyrinth-voiced and
//! chatterbox_engine.py) and of the libraries under it (NumPy, soundfile, SciPy), where no model is needed: the text
//! functions, NumPy's numbers, the reference recording read and a sentence's file written. tests/record.py wrote the
//! recordings (testdata/recorded/); nothing here needs Python, a model or ONNX Runtime, and nothing is played.

use sarina_voice::json::{self, Value};
use sarina_voiced::npy::{self, Generator};
use sarina_voiced::{engine, text, wav};
use std::path::PathBuf;

fn recorded(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/recorded").join(name);
    let data = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    json::loads(&data).unwrap_or_else(|_| panic!("{}: not JSON", path.display()))
}

fn get<'a>(v: &'a Value, k: &str) -> &'a Value {
    v.get(k).unwrap_or_else(|| panic!("the recording has no {k:?}"))
}

fn arr(v: &Value) -> &[Value] {
    match v {
        Value::Arr(a) => a,
        _ => panic!("the recording holds no list here: {}", json::dumps(v)),
    }
}

fn st(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("the recording holds no text here: {}", json::dumps(v)))
}

/// A whole number of the recording (written as a number, or as a text when it is past what JSON readers keep exactly).
fn num<T: std::str::FromStr>(v: &Value) -> T {
    let s = match v {
        Value::Int(s) | Value::Str(s) => s.as_str(),
        _ => panic!("the recording holds no number here: {}", json::dumps(v)),
    };
    s.parse().unwrap_or_else(|_| panic!("the recording's number {s} does not fit"))
}

fn strs(v: &Value) -> Vec<String> {
    arr(v).iter().map(|s| st(s).to_string()).collect()
}

fn pairs(v: &Value) -> Vec<(String, String)> {
    arr(v).iter().map(|p| (st(&arr(p)[0]).to_string(), st(&arr(p)[1]).to_string())).collect()
}

fn hex(v: &Value) -> Vec<u8> {
    let s = st(v).as_bytes();
    s.chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).expect("hex"), 16).expect("hex")).collect()
}

fn f32s(v: &Value) -> Vec<f32> {
    arr(v).iter().map(|b| f32::from_bits(num(b))).collect()
}

/// A folder of the test's own.
fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sarina-voiced-recorded-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).expect("a folder for the test");
    d
}

/// The generator tests/record.py makes its numbers with (`Lcg` there): the top 24 bits of a 64-bit state.
struct Lcg(u64);

impl Lcg {
    fn u24(&mut self) -> i64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 40) as i64
    }
}

/// `logits` in tests/record.py: 6563 values in [-4 * scale, 4 * scale).
fn logits(seed: u64, scale: i64) -> Vec<f32> {
    let mut g = Lcg(seed);
    (0..6563).map(|_| ((g.u24() - (1 << 23)) * scale) as f32 / (1u32 << 21) as f32).collect()
}

/// `sum_input` in tests/record.py.
fn sum_input(n: usize, kind: u32, seed: u64) -> Vec<f32> {
    let mut g = Lcg(seed);
    (0..n)
        .map(|_| {
            let u = g.u24();
            if kind == 1 {
                return (u - (1 << 23)) as f32 / 512.0;
            }
            let mut a = u as f32 / (1u32 << 24) as f32;
            for _ in 0..3 {
                a *= a;
            }
            a
        })
        .collect()
}

/// Whether the port cuts `text` otherwise than the Python on purpose (SAR-221): a word such as "Mr." stands before a space.
fn has_short(text: &str) -> bool {
    text.char_indices().any(|(i, c)| sarina_voice::py::is_space(c) && sarina_voice::rx::is_short(&text[..i]))
}

/// What these sentences say, wherever they are cut (a cut may add a full stop, or fall at a comma).
fn words<'a>(sentences: impl Iterator<Item = &'a String>) -> String {
    sentences.flat_map(|s| s.chars()).filter(|c| !sarina_voice::py::is_space(*c) && *c != '.').collect()
}

#[test]
fn the_text_functions_answer_as_the_python_service_did() {
    let rec = recorded("text.json");
    let table = pairs(get(&rec, "table"));
    let texts = arr(get(&rec, "texts"));
    assert_eq!(texts.len(), 400);
    let (mut hangs, mut short) = (0, 0);
    for (i, c) in texts.iter().enumerate() {
        let t = st(get(c, "text"));
        assert_eq!(text::mark_delivery(t), st(get(c, "mark")), "mark_delivery, text {i}: {t:?}");
        let (name, rest) = text::take_delivery(t);
        assert_eq!(vec![name, rest], strs(get(c, "take")), "take_delivery, text {i}: {t:?}");
        assert_eq!(text::clean(t, &table), st(get(c, "clean")), "clean, text {i}: {t:?}");
        assert_eq!(text::respell(t, &table), st(get(c, "respell")), "respell, text {i}: {t:?}");
        // where the Python never returned (a part of over 240 characters with no comma after the 40th and no space) the
        // port cuts the part: it must return, and there is no answer to compare it with
        let split = text::split_sentences(t);
        match get(c, "split") {
            Value::Str(s) if s == "python-hangs" => hangs += 1,
            want if has_short(t) && split != strs(want) => {
                short += 1;
                assert_eq!(words(split.iter()), words(strs(want).iter()), "split_sentences, the words of text {i}: {t:?}");
            }
            want => assert_eq!(split, strs(want), "split_sentences, text {i}: {t:?}"),
        }
        let sentences = text::sentences(t, &table);
        match get(c, "sentences") {
            Value::Str(s) if s == "python-hangs" => hangs += 1,
            want if has_short(&text::clean(&text::mark_delivery(t), &table)) && sentences != pairs(want) => {
                short += 1;
                let want = pairs(want);
                let told = |s: &[(String, String)]| s.iter().map(|(name, _)| name.clone()).filter(|n| !n.is_empty()).collect::<Vec<_>>();
                assert_eq!(told(&sentences), told(&want), "sentences, the deliveries of text {i}: {t:?}");
                assert_eq!(
                    words(sentences.iter().map(|(_, s)| s)),
                    words(want.iter().map(|(_, s)| s)),
                    "sentences, the words of text {i}: {t:?}"
                );
            }
            want => assert_eq!(sentences, pairs(want), "sentences, text {i}: {t:?}"),
        }
    }
    assert_eq!(hangs, 8, "the texts on which the Python hung");
    assert_eq!(short, 75, "the answers that differ because an abbreviation ends no sentence");
}

#[test]
fn a_sentence_is_dressed_with_numpys_draws() {
    let rec = recorded("text.json");
    let cases = arr(get(&rec, "dress"));
    assert_eq!(cases.len(), 600);
    // the Python put a joke's chuckle after the sentence, where the model cannot look it up (SAR-8): here it is in front of
    // the last mark
    let mut moved = 0;
    let mut inside = |want: String| match want.strip_suffix(" [chuckle]") {
        Some(s) => {
            moved += 1;
            let (words, mark) = s.split_at(s.len() - 1);
            format!("{words} [chuckle]{mark}")
        }
        None => want,
    };
    for (i, c) in cases.iter().enumerate() {
        let (t, name) = (st(get(c, "text")), st(get(c, "name")));
        let mut g = Generator::new(num(get(c, "seed")));
        let a = text::dress(t, name, &mut g);
        let b = text::dress(t, name, &mut g);
        // the generator is left where NumPy's is: the next number drawn is the same
        let next = g.random().to_bits().to_string();
        let want: Vec<String> = strs(get(c, "want")).into_iter().map(&mut inside).collect();
        assert_eq!(vec![a, b, next], want, "dress, case {i}: {t:?} as {name:?}");
    }
    assert_eq!(moved, 105, "the recorded chuckles that are said inside the sentence");
}

#[test]
fn the_pronunciation_file_is_read_as_the_python_read_it() {
    let rec = recorded("text.json");
    let dir = scratch("pron");
    for (i, c) in arr(get(&rec, "pronunciations")).iter().enumerate() {
        let path = dir.join(format!("pronunciations-{i}"));
        std::fs::write(&path, hex(get(c, "file"))).expect("write");
        let got = text::pronunciations(path.to_str().expect("a UTF-8 path"));
        match get(c, "want") {
            Value::Str(s) if s == "error" => assert!(got.is_err(), "file {i}: the Python refused it, the port read {got:?}"),
            want => assert_eq!(got.as_deref().ok(), Some(pairs(want).as_slice()), "file {i}"),
        }
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn exp_and_sum_are_numpys_float32() {
    let rec = recorded("numpy.json");
    let exp = get(&rec, "exp");
    let (x, y) = (f32s(get(exp, "x")), f32s(get(exp, "y")));
    assert_eq!((x.len(), y.len()), (4013, 4013));
    for (a, b) in x.iter().zip(&y) {
        assert_eq!(npy::exp_f32(*a).to_bits(), b.to_bits(), "exp({a:e}): NumPy gives {b:e}");
    }
    let sums = arr(get(&rec, "sum"));
    assert_eq!(sums.len(), 912);
    for c in sums {
        let c = arr(c);
        let (n, kind, seed, want): (usize, u32, u64, u32) = (num(&c[0]), num(&c[1]), num(&c[2]), num(&c[3]));
        let got = npy::sum_f32(&sum_input(n, kind, seed));
        assert_eq!(
            got.to_bits(),
            want,
            "the sum of {n} values (kind {kind}, seed {seed}): NumPy gives {:e}, the port {got:e}",
            f32::from_bits(want)
        );
    }
}

#[test]
fn the_generator_draws_numpys_numbers() {
    let rec = recorded("numpy.json");
    let mut n = 0;
    for run in arr(get(&rec, "rng")) {
        let seed: u128 = num(get(run, "seed"));
        let mut g = Generator::new(seed);
        for (i, d) in arr(get(run, "draws")).iter().enumerate() {
            let d = arr(d);
            let (what, want) = (st(&d[0]), d.last().expect("a draw's answer"));
            let at = format!("seed {seed}, draw {i} ({what})");
            match what {
                "random" => assert_eq!(g.random().to_bits(), num::<u64>(want), "{at}"),
                "below" => assert_eq!(g.below(num(&d[1])), num::<u64>(want), "{at}"),
                "u64" => assert_eq!(g.next_u64(), num::<u64>(want), "{at}"),
                "choice3" => assert_eq!(*g.choice(&["Hmm... ", "Um... ", "Well... "]), st(want), "{at}"),
                "choicep" => assert_eq!(g.choice_p(&f32s(&d[1])), Ok(num::<usize>(want)), "{at}"),
                "sample" => {
                    // the engine's choice of the next token, on made-up logits of the model's count
                    let t: f64 = st(&d[1]).parse().expect("a temperature");
                    assert_eq!(engine::sample(&logits(num(&d[2]), num(&d[3])), &mut g, t), Ok(num::<usize>(want)), "{at}");
                }
                other => panic!("the recording holds a draw named {other}"),
            }
            n += 1;
        }
    }
    assert_eq!(n, 2400);
}

#[test]
fn a_reference_recording_is_read_as_soundfile_and_scipy_read_it() {
    let rec = recorded("wav.json");
    let dir = scratch("load");
    let cases = arr(get(&rec, "load"));
    assert_eq!(cases.len(), 7);
    for c in cases {
        let name = st(get(c, "name"));
        let path = dir.join(format!("{name}.wav"));
        std::fs::write(&path, hex(get(c, "file"))).expect("write");
        let got = wav::load_audio(path.to_str().expect("a UTF-8 path")).unwrap_or_else(|e| panic!("{name}: {e}"));
        let want = f32s(get(c, "want"));
        assert_eq!(got.len(), want.len(), "{name}: samples");
        if num::<u32>(get(c, "rate")) == 24000 {
            assert!(got.iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits()), "{name}: not the same samples, bit for bit");
        } else {
            // another rate is resampled: SciPy's resample_poly works in double precision, and the last bit of a float32
            // sample may differ
            let worst = got.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            assert!(worst < 1e-6, "{name}: the resampled samples differ by up to {worst:e}");
        }
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_sentences_file_is_written_as_soundfile_wrote_it() {
    let rec = recorded("wav.json");
    let pcm = get(&rec, "pcm16");
    let samples: Vec<f32> = hex(get(pcm, "samples")).chunks(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    assert!(samples.len() > 30000, "{} samples", samples.len());
    let dir = scratch("pcm16");
    let path = dir.join("sentence.wav");
    wav::write_pcm16(path.to_str().expect("a UTF-8 path"), &samples).expect("write");
    let (got, want) = (std::fs::read(&path).expect("read"), hex(get(pcm, "file")));
    std::fs::remove_dir_all(dir).ok();
    assert_eq!(got.len(), want.len(), "the file's size");
    let differ = got.iter().zip(&want).filter(|(a, b)| a != b).count();
    assert_eq!(differ, 0, "{differ} bytes differ from soundfile's file");
}
