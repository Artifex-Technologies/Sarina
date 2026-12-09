#!/usr/bin/env python3
"""Record what the Python package sarina_helpers answers where no voice or speech model is needed: `serve` (every request
of tests/differential.py, with the stand-in embedding model), `memory-search` (its command lines on made-up session
folders) and the three commands' own command lines. `cargo test` compares sarina-helpers with the recordings
(tests/recorded.rs, testdata/recorded/), with no Python present.

By hand, once (the Python cannot change any more). Standard library only; the package is read from the last commit that
had it (differential.py's PY_REV; the full history is needed) and run under a Python that has onnxruntime, tokenizers,
numpy and onnx:

    python3 -I packaging/helpers/tests/record.py --ml-python PYTHON

Everything runs on the processor, with a made-up home; no model is downloaded. The stand-in model (testdata/recorded/bert)
is made here by make_standin_model.py and kept with the recordings. What needs a Piper voice or whisper (the phonemes,
the audio, voice-chat's loop, speech to text) is not recorded: differential.py compares those side by side, on a
computer that has the voice.

A recording names the scratch folder <D>; vectors and scores are compared within differential.py's TOLERANCE, because
the ONNX Runtime a test finds is another build than the one these answers came from.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import differential as d  # noqa: E402

OUT = HERE.parent / 'testdata' / 'recorded'


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument('--ml-python', required=True, help='a Python with onnxruntime, tokenizers, numpy, onnx')
    o = ap.parse_args()
    work = Path(tempfile.mkdtemp(prefix='sarina-helpers-record-')).resolve()
    try:
        tree = subprocess.run(['git', '-C', str(d.REPO), 'archive', d.PY_REV, 'python/sarina_helpers'], capture_output=True, check=True).stdout
        subprocess.run(['tar', '-x', '-C', str(work)], input=tree, check=True)
        (work / 'home').mkdir()
        (work / 'cwd').mkdir()
        env = {'PATH': '/usr/bin:/bin', 'HOME': str(work / 'home'), 'LANG': 'C.UTF-8', 'CUDA_VISIBLE_DEVICES': '',
               'PYTHONPATH': str(work / 'python' / 'sarina_helpers')}
        models = d.make_models(work, o.ml_python)
        models.pop('gpt', None)  # the second stand-in of differential.py is a part of the real voice model: not used here

        def named(b: bytes) -> str:
            return b.decode('utf-8').replace(str(work), '<D>')

        def run(args, stdin=b'', more=None):
            p = subprocess.run([o.ml_python, '-P', '-m', 'sarina_helpers', *args], input=stdin, env=dict(env, **(more or {})),
                               cwd=work / 'cwd', capture_output=True, timeout=600)
            return p

        def case(args, stdin_lines=None, more=None):
            """One run: the arguments (the scratch folder as <D>), what was typed, and stdout, stderr and the exit status. A
            traceback (an exception the Python did not catch) is kept as its last line: the port prints the message alone."""
            p = run(args, ''.join(line + '\n' for line in stdin_lines or []).encode(), more)
            c = {'args': [a.replace(str(work), '<D>') for a in args]}
            if stdin_lines is not None:
                c['stdin'] = stdin_lines
            if more:
                c['env'] = more
            c['stdout'], c['status'] = named(p.stdout), p.returncode
            if p.stderr.startswith(b'Traceback'):
                c['traceback'] = named(p.stderr).strip().splitlines()[-1]
            else:
                c['stderr'] = named(p.stderr)
            return c

        bert = str(models['bert'])
        folder = models['bert'].parent
        OUT.mkdir(parents=True, exist_ok=True)
        (OUT / 'bert').mkdir(exist_ok=True)
        for name in ('model.onnx', 'tokenizer.json'):
            shutil.copy(models['bert'] / name, OUT / 'bert' / name)

        # serve: the requests, then the folders it cannot load, then its command line
        serve = [case(['serve', '--model-dir', bert], d.serve_requests())]
        for mdir in ('/nonexistent/model//dir/', '', str(folder / 'notokenizer'), str(folder / 'broken'), str(folder / 'badtokenizer')):
            serve.append(case(['serve', '--model-dir', mdir], ['{"op":"ping"}']))
        for args in (['serve'], ['serve', '-h'], ['serve', '--model'], ['serve', '--model-dir', 'x', 'extra'], ['serve', '--bogus']):
            serve.append(case(args))

        # memory-search: differential.py's session folders and command lines
        root = work / 'mem'
        sessions = d.make_sessions(root)
        os.utime(sessions / 'latin1.json', ns=(1_700_000_100_000_000_000,) * 2)
        (work / 'mem-empty').mkdir()
        files = []
        for p in sorted(sessions.iterdir()):
            if p.is_file():
                files.append({'name': p.name, 'hex': p.read_bytes().hex(), 'mtime_ns': str(p.stat().st_mtime_ns)})
        m = bert
        lines = [
            ['--model-dir', m, '--session-dir', str(sessions), 'open', 'the', 'vault'],
            ['--model-dir', m, '--session-dir', str(sessions), '--top-k', '2', 'network', 'ports'],
            ['--model-dir', m, '--session-dir', str(sessions), '--top-k', '0', 'x'],
            ['--model-dir', m, '--session-dir', str(sessions), '--top-k', '-2', 'wolves'],
            ['--model-dir', m, '--session-dir', str(sessions), '--top-k=1_0', 'wolves'],
            ['--model-dir', m, '--session-dir', str(sessions), '--top', '1', 'poem'],
            ['--model-dir', m, '--cwd', str(root), 'cooking'],
            ['--model-dir', m, '--cwd', str(root), '--session-dir', '', 'cooking'],
            ['--model-dir', m, '--session-dir', str(work / 'mem-empty'), 'anything'],
            ['--model-dir', m, '--session-dir', str(work / 'nowhere'), 'anything'],
            ['--model-dir', m, '--session-dir', str(sessions), '--', '--looks-like-an-option'],
            ['--model-dir', m, '--session-dir', str(sessions), '-5', 'apples'],
            ['--model-dir', m, '--session-dir', str(sessions), 'has space', '--top-k', '1'],
            ['--model-dir', m, 'q', '--session-dir', str(sessions), 'extra'],
            ['--model-dir', str(folder / 'notokenizer'), 'q'],
            ['--model-dir', str(work / 'no-model'), 'q'],
            ['--model-dir', str(folder / 'broken'), 'q'],
            [], ['q'], ['--model-dir', m], ['-h'], ['--help'], ['-hx'], ['--model-dir'], ['--top-k', 'x', '--model-dir', m, 'q'],
            ['--model-dir', m, '--bogus', '1', 'q'], ['--model-dir=' + m, '--top-k', '1.5', 'q'], ['--model-dir', m, '--s', str(sessions), 'q'],
            ['--model-dir', m, '--session-dir', str(sessions), '--top-k', ' 3 ', 'vault'], ['--model-dir', m, '--help=x', 'q'],
        ]
        memory = [case(['memory-search', *args]) for args in lines]
        memory += [case(['memory-search', *args], more={'COLUMNS': '40'}) for args in ([], ['-h'])]

        # the top level and voice-chat's command line (nothing of the voice is loaded for these)
        cli = [case(args) for args in ([], ['nope'], ['-h'], ['voice-chat', '-h'], ['voice-chat', '--bogus'], ['voice-chat', '--top'])]

        doc = {'tolerance': d.TOLERANCE, 'python_rev': d.PY_REV, 'sessions': {'files': files, 'folders': ['dir.json']},
               'serve': serve, 'memory': memory, 'cli': cli}
        text = json.dumps(doc, indent=1, ensure_ascii=True) + '\n'
        for bad in (str(Path.home()), os.environ.get('USER') or '\0', str(work)):
            if bad in text:
                sys.exit(f'the recording would hold {bad!r}, something of this machine: nothing is written')
        (OUT / 'helpers.json').write_text(text, encoding='ascii')
        print(f'serve {len(serve)} runs ({len(d.serve_requests())} requests in the first), memory-search {len(memory)}, command lines {len(cli)}')
    finally:
        shutil.rmtree(work, ignore_errors=True)
    return 0


if __name__ == '__main__':
    sys.exit(main())
