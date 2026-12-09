"""Record what Labyrinth's Python voice service (labyrinth-voiced and chatterbox_engine.py) and the libraries under it
(NumPy, soundfile, SciPy) answer where no model is needed: the text functions, NumPy's numbers, reading a reference
recording and writing a sentence's file. `cargo test` compares sarina-voiced with the recordings (tests/recorded.rs,
testdata/recorded/), with no Python present.

By hand, once (the Python cannot change any more), with a Python that has numpy, onnxruntime, soundfile and scipy (the
service imports them; no model is loaded, nothing is played, the graphics card is not used):

    CUDA_VISIBLE_DEVICES= PYTHON -I packaging/voiced/tests/record.py DIR

DIR is a Labyrinth_OS checkout that still has the Python service (`git worktree add --detach DIR 1c905fe` in
Labyrinth_OS; remove it afterwards). What needs the Chatterbox model (the tokens, the audio, a whole request) is not
recorded: tests/parity.py compares those side by side, on a computer that has the model.

The made-up numbers come from one small generator (`Lcg`), written the same way in tests/recorded.rs, so a recording
holds the seed of an input and NumPy's answer, not the input itself.
"""
import importlib.machinery
import importlib.util
import json
import os
import random
import signal
import struct
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(os.path.dirname(HERE), "testdata", "recorded")
SCRATCH = tempfile.mkdtemp(prefix="voiced-record-")
M64 = (1 << 64) - 1


class Lcg:
    """A 64-bit linear congruential generator; `u24` is its top 24 bits, which a float32 holds exactly."""

    def __init__(self, seed):
        self.x = seed & M64

    def u24(self):
        self.x = (self.x * 6364136223846793005 + 1442695040888963407) & M64
        return self.x >> 40


def load(lab):
    """The two Python files as modules, with a made-up home (the service reads ~/.config/labyrinth/pronunciations)."""
    src = os.path.join(SCRATCH, "py")
    os.makedirs(src)
    for path, name in (("profile/airootfs/usr/local/bin/labyrinth-voiced", "labyrinth_voiced.py"),
                       ("profile/airootfs/usr/local/lib/labyrinth/chatterbox_engine.py", "chatterbox_engine.py")):
        with open(os.path.join(lab, path), "rb") as f, open(os.path.join(src, name), "wb") as g:
            g.write(f.read())
    os.environ.update({"HOME": SCRATCH, "LABYRINTH_LIB": src, "XDG_RUNTIME_DIR": SCRATCH, "CUDA_VISIBLE_DEVICES": ""})
    sys.path.insert(0, src)
    loader = importlib.machinery.SourceFileLoader("labyrinth_voiced", os.path.join(src, "labyrinth_voiced.py"))
    spec = importlib.util.spec_from_loader("labyrinth_voiced", loader)
    v = importlib.util.module_from_spec(spec)
    loader.exec_module(v)
    import chatterbox_engine as ce
    return v, ce


# ---- the text functions

TRICKY = ["İ", "ı", "ſ", "K", "ß", "Σ", "ς", "é", "́", " ", " ", "\x1c", "\x1f", "\t", "\n", "«", "»", "²", "٣",
          "_", "*", "`", "#", "[", "]", "<", ">", ".", ",", "!", "?", ";", ":", "…", "🙂", "‍", "️", "☀", "⭐", "中", "x"]
WORDS = ["Sarina", "sarina's", "SARINA", "Suhreenuh", "Heimdall", "fylgja", "Chymaera", "hello", "the", "file", "is", "gone",
         "[joking]", "[JOKING]", "[unsure]", "[urgent]", "[gentle]", "[serious]", "[Serious]", "[chuckle]", "[laugh]", "<think>",
         "</think>", "**bold**", "`code`", "# head", "a_b", "«joking»", "«x»", "« y »", "Mr.", "e.g.", "1.", "2,5", "word,"]


def gen_text(r):
    parts = []
    for _ in range(r.randint(0, 60)):
        k = r.random()
        if k < 0.55:
            parts.append(r.choice(WORDS))
        elif k < 0.8:
            parts.append("".join(r.choice(TRICKY) for _ in range(r.randint(1, 3))))
        else:
            parts.append("".join(r.choice("abcdefghijklmnopqrstuvwxyz,") for _ in range(r.randint(1, 300 if r.random() < 0.05 else 12))))
    seps = [" ", " ", " ", ". ", "! ", "? ", ", ", "  ", "\n", ".\n\n", " ", ""]
    return "".join(p + r.choice(seps) for p in parts)


def with_table(v, table, fn, *a):
    """A function of the service with a given pronunciation table (the module's own reads the home's file)."""
    real = v.pronunciations
    v.pronunciations = lambda: dict(table)
    try:
        return fn(*a)
    finally:
        v.pronunciations = real


def split(v, t):
    """split_sentences, with a guard: the Python never returns for a part of over 240 characters with no comma after the
    40th and no space. Recorded as "python-hangs"; the port cuts such a part (the README says so)."""
    def boom(*_):
        raise TimeoutError
    signal.signal(signal.SIGALRM, boom)
    signal.alarm(2)
    try:
        return v.split_sentences(t)
    except TimeoutError:
        return "python-hangs"
    finally:
        signal.alarm(0)


def record_text(v):
    import numpy as np
    r = random.Random(11)
    table = [[k, s] for k, s in v.PRONUNCIATIONS.items()] + [["zoë", "Zoey"], ["ai", "A I"], ["k8s", "kubernetes"]]
    tab = dict((k, s) for k, s in table)
    texts = ["x" * 300, "Hi. " + "y" * 250 + ", z.", "a," * 10 + "b" * 260, "w " * 200, "[joking] " + "q" * 241, ""]
    texts += [gen_text(r) for _ in range(400 - len(texts))]
    cases = []
    for t in texts:
        parts = split(v, with_table(v, tab, v.clean, v.mark_delivery(t)))
        cases.append({
            "text": t, "mark": v.mark_delivery(t), "take": list(v.take_delivery(t)), "clean": with_table(v, tab, v.clean, t),
            "respell": v.respell(t, tab), "split": split(v, t),
            "sentences": parts if parts == "python-hangs" else [list(v.take_delivery(s)) for s in parts if v.take_delivery(s)[1]],
        })
    dress = []
    for _ in range(600):
        name = r.choice(["joking", "unsure", "urgent", "gentle", "serious", ""])
        sent = r.choice(["Very efficient.", "I think it is gone.", "Stop it.", "Is it?", "Éclair time!", "ok", "İstanbul."])
        seed = r.randrange(2**32)
        g = np.random.default_rng(seed)
        a = v.dress(sent, name, g)
        b = v.dress(sent, name, g)
        dress.append({"text": sent, "name": name, "seed": str(seed), "want": [a, b, str(np.float64(g.random()).view(np.uint64))]})
    # the home's pronunciation file: comments, spaces, an empty key, bytes that are not UTF-8
    files = [b"# comment = no\ncorvid = Korvid\n", b"Sarina = Sah-REE-nah\r\nnew=  thing \n=x\n y = \n", b"a=b=c\n\n   # x=y\nK8S=K eights\n",
             b"bad \xff = byte\n", b""]
    pron = []
    d = os.path.join(SCRATCH, ".config", "labyrinth")
    os.makedirs(d)
    for content in files:
        with open(os.path.join(d, "pronunciations"), "wb") as f:
            f.write(content)
        try:
            want = [list(kv) for kv in v.pronunciations().items()]
        except ValueError:
            want = "error"
        pron.append({"file": content.hex(), "want": want})
    os.unlink(os.path.join(d, "pronunciations"))
    return {"table": table, "texts": cases, "dress": dress, "pronunciations": pron}


# ---- NumPy's numbers

def f32_bits(a):
    import numpy as np
    return [int(x) for x in np.asarray(a, np.float32).view(np.uint32)]


def logits(seed, scale):
    """6563 made-up logits (the model's count) in [-4 * scale, 4 * scale): whole numbers over a power of two."""
    import numpy as np
    g = Lcg(seed)
    return (np.array([(g.u24() - (1 << 23)) * scale for _ in range(6563)], np.int64).astype(np.float32) / np.float32(1 << 21)).astype(np.float32)


def sum_input(n, kind, seed):
    """An array to add up: `kind` 0, values in [0, 1) raised to the eighth power (most are tiny, as probabilities are);
    1, values of either sign up to 16384."""
    import numpy as np
    g = Lcg(seed)
    u = np.array([g.u24() for _ in range(n)], np.int64)
    if kind == 1:
        return ((u - (1 << 23)).astype(np.float32) / np.float32(512)).astype(np.float32)
    a = (u.astype(np.float32) / np.float32(1 << 24)).astype(np.float32)
    for _ in range(3):
        a = (a * a).astype(np.float32)
    return a


def record_numpy(ce):
    import numpy as np
    r = np.random.default_rng(7)
    x = np.concatenate([(-r.random(3000) * 110).astype(np.float32), (r.standard_normal(1000) * 30).astype(np.float32),
                        np.array([0, -0.0, 88.72283935546875, -103.97208404541015625, -87.3, np.inf, -np.inf, np.nan, 1, -1, 1e-30, 89, -104],
                                 np.float32)])
    with np.errstate(over="ignore"):
        y = np.exp(x).astype(np.float32)
    sums = []
    for n in list(range(1, 300)) + [1000, 6561, 6563, 8191, 20000]:
        for kind in (0, 0, 1):
            seed = int(r.integers(0, 2**63))
            sums.append([n, kind, str(seed), int(np.asarray(sum_input(n, kind, seed).sum(), np.float32).view(np.uint32))])
    rng = []
    for seed in [0, 1, 42, 12345, 2**32 - 1, 3735928559, 2**31, 2**40 + 5]:
        g = np.random.default_rng(seed)
        draws = []
        for _ in range(300):
            c = int(r.integers(0, 6))
            if c == 0:
                draws.append(["random", str(np.float64(g.random()).view(np.uint64))])
            elif c == 1:
                n = int(r.choice([2, 3, 7, 1000, 6563, 2**32]))
                draws.append(["below", str(n), str(int(g.integers(0, n)))])
            elif c == 2:
                draws.append(["u64", str(g.bit_generator.random_raw())])
            elif c == 3:
                draws.append(["choice3", str(g.choice(["Hmm... ", "Um... ", "Well... "]))])
            elif c == 4:
                p = (r.random(int(r.integers(1, 50))) ** 4).astype(np.float32)
                p[r.random(len(p)) < 0.3] = 0
                if p.sum() == 0:
                    p[0] = 1
                p /= p.sum()
                draws.append(["choicep", f32_bits(p), int(g.choice(len(p), p=p))])
            else:
                # the engine's sampling on logits shaped like the model's (6563 of them)
                lseed, scale = int(r.integers(0, 2**63)), int(r.choice([1, 3, 8]))
                t = float(r.choice([0.8, 0.92, 0.85, 0.72, 0.62, 0.55]))
                draws.append(["sample", repr(t), str(lseed), scale, ce.sample(logits(lseed, scale), g, temperature=t)])
        rng.append({"seed": str(seed), "draws": draws})
    return {"numpy": np.__version__, "exp": {"x": f32_bits(x), "y": f32_bits(y)}, "sum": sums, "rng": rng}


# ---- the reference recording read, a sentence's file written

def record_wav(ce):
    import numpy as np
    import soundfile as sf
    r = np.random.default_rng(5)
    t = np.arange(48000) / 48000.0
    sig = (0.4 * np.sin(2 * np.pi * 220 * t) + 0.1 * r.standard_normal(t.size)).astype(np.float32)
    loads = []
    for name, sr, ch, sub in [("mono16", 24000, 1, "PCM_16"), ("st16-44k", 44100, 2, "PCM_16"), ("pcm24-48k", 48000, 1, "PCM_24"),
                              ("float-16k", 16000, 1, "FLOAT"), ("pcm32-22k", 22050, 2, "PCM_32"), ("u8-8k", 8000, 1, "PCM_U8"),
                              ("double-24k", 24000, 3, "DOUBLE")]:
        n = int(sr * 0.04)
        data = np.stack([sig[:n] * (0.9 - 0.2 * c) for c in range(ch)], axis=1) if ch > 1 else sig[:n]
        p = os.path.join(SCRATCH, name + ".wav")
        sf.write(p, data, sr, subtype=sub)
        with open(p, "rb") as f:
            raw = f.read()
        loads.append({"name": name, "rate": sr, "file": raw.hex(), "want": f32_bits(ce.load_audio(p)[0])})
    # each sentence's file: soundfile's 16-bit PCM, on samples at, just below and just above the steps between two levels
    levels = np.arange(-31130, 31130, 7, dtype=np.float64) / 32768
    half = (np.arange(-31130, 31130, 11, dtype=np.float64) + 0.5) / 32768
    near = np.concatenate([np.nextafter(a.astype(np.float32), np.float32(d)) for a in (levels, half) for d in (-1, 1)] +
                          [levels.astype(np.float32), half.astype(np.float32)])
    x = np.concatenate([((r.random(4000) * 2 - 1) * 0.95).astype(np.float32), (r.standard_normal(2000) * 1e-3).astype(np.float32), near,
                        np.array([0, -0.0, 0.95, -0.95, 1e-9, -1e-9], np.float32)])
    p = os.path.join(SCRATCH, "pcm16.wav")
    sf.write(p, x, 24000, subtype="PCM_16")
    with open(p, "rb") as f:
        raw = f.read()
    return {"soundfile": sf.__version__, "libsndfile": sf.__libsndfile_version__, "load": loads,
            "pcm16": {"samples": struct.pack("<%df" % len(x), *x.tolist()).hex(), "file": raw.hex()}}


def write(name, doc):
    """One JSON object; a list of cases is written a case a line, so a recording's diff shows the case that changed."""
    def value(v):
        one = lambda x: json.dumps(x, ensure_ascii=True, separators=(",", ":"))
        if isinstance(v, list) and len(v) > 8:
            return "[\n  " + ",\n  ".join(one(x) for x in v) + "\n ]"
        return one(v)
    os.makedirs(OUT, exist_ok=True)
    with open(os.path.join(OUT, name), "w", encoding="ascii") as f:
        f.write("{\n" + ",\n".join(" %s: %s" % (json.dumps(k), value(v)) for k, v in doc.items()) + "\n}\n")
    print("%s: %d bytes" % (name, os.path.getsize(os.path.join(OUT, name))))


if __name__ == "__main__":
    if len(sys.argv) != 2 or not os.path.isfile(os.path.join(sys.argv[1], "profile/airootfs/usr/local/bin/labyrinth-voiced")):
        sys.exit("usage: record.py DIR (a Labyrinth_OS checkout with the Python service: git worktree add --detach DIR 1c905fe)")
    v, ce = load(sys.argv[1])
    # never load CUDA libraries here: nothing is run through ONNX Runtime
    if hasattr(ce.ort, "preload_dlls"):
        ce.ort.preload_dlls = lambda *a, **k: None
    write("text.json", record_text(v))
    write("numpy.json", record_numpy(ce))
    write("wav.json", record_wav(ce))
