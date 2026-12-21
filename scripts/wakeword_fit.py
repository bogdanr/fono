#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Train PRIVATE wake-word classifiers from recorded and synthesized clips.

Companion to wakeword_record.py (real voices) and wakeword_synth.py (cloud
voices). The models it makes are for this machine only: the synthesized audio
is bound by the providers' terms and the bulk negatives are openWakeWord's
ACAV100M features, so none of it may become the shipped `hey_fono` default.

    wakeword_fit.py pools      # decode noise, speech and room responses once
    wakeword_fit.py features   # render augmented clips, embed them
    wakeword_fit.py stream --name fleurs_ro_train x.tar.gz   # continuous speech
    wakeword_fit.py clean      # list synthesized clips that miss the phrase
    wakeword_fit.py train      # fit one classifier per phrase, report, export

Every clip is rendered the way the detector meets it at run time: the phrase
has just ended at the right edge of the two-second window, over room noise,
at a random level, often through a room response. Features come from the same
frozen melspectrogram + speech_embedding graphs the detector loads.

Run with .venv-wakeword/bin/python (numpy, scipy, soundfile, torch,
openwakeword). Scratch lives in calibration/wakeword/work/fit.
"""
import argparse
import hashlib
import io
import json
import math
import os
import subprocess
import sys
import zipfile
from multiprocessing import Pool
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent
W = ROOT / "calibration" / "wakeword"
DATA, WORK = W / "data", W / "work" / "fit"
SR, CLIP = 16000, 32000
WIN, DIM = 16, 96
PHRASES = ["hey_pulica", "hey_fono"]
LABELS = {"hey_pulica": "Hey Pulică", "hey_fono": "Hey Fono"}
# Embedding statistics (measured on openWakeWord's validation features); the
# scaling is folded into the first layer at export.
MU, SD = 1.9, 15.9


def say(*a):
    print("[fit]", *a, flush=True)


# --- audio helpers ----------------------------------------------------------

def read16k(path) -> np.ndarray:
    import soundfile as sf
    from scipy.signal import resample_poly
    d, sr = sf.read(str(path), dtype="float32", always_2d=True)
    d = d.mean(axis=1)
    if sr != SR:
        g = math.gcd(SR, sr)
        d = resample_poly(d, SR // g, sr // g).astype(np.float32)
    return d


def trim(x: np.ndarray, pad: float = 0.03) -> np.ndarray:
    """Cut leading and trailing silence, judged against the clip's own peak."""
    n = 320
    if len(x) < n * 4:
        return x
    frames = x[: len(x) // n * n].reshape(-1, n)
    level = np.sqrt((frames ** 2).mean(axis=1))
    loud = np.nonzero(level > max(level.max() * 0.08, 1e-4))[0]
    if len(loud) == 0:
        return x
    a = max(0, loud[0] * n - int(pad * SR))
    b = min(len(x), (loud[-1] + 1) * n + int(pad * SR))
    return x[a:b]


def rms(x) -> float:
    return float(np.sqrt(np.mean(np.square(x)) + 1e-12))


# --- sources ----------------------------------------------------------------

def voice_split(key: str) -> int:
    """0 = train, 1 = held-out validation voice (one in ten)."""
    return int(hashlib.sha1(key.encode()).digest()[0] % 10 == 0)


def load_synth(sets) -> list[dict]:
    out = []
    for name in sets:
        d = W / "synth" / name
        seen = set()
        for line in (d / "manifest.jsonl").read_text(encoding="utf-8").splitlines():
            e = json.loads(line)
            if e["id"] in seen or not (d / e["file"]).exists() or not 0.3 <= e["seconds"] <= 6.0:
                continue
            seen.add(e["id"])
            voice = f'{e["provider"]}:{e["model"]}:{e["voice"]}'
            out.append({"path": str(d / e["file"]), "label": e["label"], "voice": voice, "id": e["id"],
                        "provider": e["provider"] + ":" + e["model"], "split": voice_split(voice), "real": 0})
    return out


def load_real() -> list[dict]:
    """Recorded takes. Every second take of a (speaker, phrase, place) group is test-only."""
    out = []
    for manifest in sorted((W / "recordings").glob("*/*/takes.jsonl")):
        last = {}
        for line in manifest.read_text(encoding="utf-8").splitlines():
            e = json.loads(line)
            last[e["file"]] = e
        counts: dict[tuple, int] = {}
        for rel, e in sorted(last.items()):
            path = manifest.parent / rel
            if not path.exists():
                continue
            if e["kind"] == "wake":
                label = e["phrase_id"]
            elif e["kind"] == "trap" and e["text"].strip(" .!?").lower() in ("pulică", "fono"):
                continue  # the bare name is neither a wake nor a trap
            else:
                label = "neg:real"
            group = (e["speaker"], label, e["block"])
            counts[group] = counts.get(group, 0) + 1
            out.append({"path": str(path), "label": label, "voice": "real:" + e["speaker"],
                        "id": f'{e["speaker"]}/{rel}', "provider": "real", "real": 1,
                        "split": 2 if counts[group] % 2 == 0 else 0,
                        "span": (e["speech_start"], e["speech_end"]), "block": e["block"], "style": e["style"]})
    return out


def _decode_esc(args):
    name, raw = args
    import soundfile as sf
    from scipy.signal import resample_poly
    d, sr = sf.read(io.BytesIO(raw), dtype="float32", always_2d=True)
    d = resample_poly(d.mean(axis=1), 160, 441)
    return (np.clip(d, -1, 1) * 32767).astype(np.int16)


def _decode_mp3(path):
    raw = subprocess.run(["ffmpeg", "-v", "quiet", "-i", path, "-f", "s16le", "-ac", "1", "-ar", str(SR), "-"],
                         capture_output=True).stdout
    return np.frombuffer(raw, dtype=np.int16)


def cmd_pools(_args) -> None:
    """Decode background noise, real speech and room responses into flat arrays."""
    WORK.mkdir(parents=True, exist_ok=True)
    import soundfile as sf
    from scipy.signal import resample_poly

    if not (WORK / "esc.npy").exists():
        z = zipfile.ZipFile(DATA / "esc50.zip")
        names = sorted(n for n in z.namelist() if n.endswith(".wav"))
        with Pool(8) as pool:
            clips = pool.map(_decode_esc, [(n, z.read(n)) for n in names], chunksize=16)
        np.save(WORK / "esc.npy", np.stack([c[:79000] for c in clips if len(c) >= 79000]))
        say("noise clips:", len(clips))

    if not (WORK / "cv.npy").exists():
        files = sorted(str(p) for p in (ROOT / "tmp" / "cv-cohort").glob("*/clips/*.mp3"))
        with Pool(8) as pool:
            clips = pool.map(_decode_mp3, files, chunksize=16)
        keep = [(f, trim(c.astype(np.float32) / 32768)) for f, c in zip(files, clips) if len(c) > SR]
        flat = np.concatenate([(c * 32767).astype(np.int16) for _, c in keep])
        np.save(WORK / "cv.npy", flat)
        np.save(WORK / "cv_bounds.npy", np.cumsum([0] + [len(c) for _, c in keep]))
        (WORK / "cv_files.json").write_text(json.dumps([f for f, _ in keep]))
        say("speech clips:", len(keep), f"{len(flat) / SR / 3600:.1f} h")

    if not (WORK / "rirs.npy").exists():
        z = zipfile.ZipFile(DATA / "mit_rirs.zip")
        rirs = []
        for n in sorted(x for x in z.namelist() if x.lower().endswith(".wav")):
            d, sr = sf.read(io.BytesIO(z.read(n)), dtype="float32", always_2d=True)
            d = resample_poly(d.mean(axis=1), SR, sr)[: int(0.5 * SR)]
            d = d[max(0, int(np.argmax(np.abs(d))) - 16):]
            out = np.zeros(int(0.5 * SR), np.float32)
            out[: len(d)] = d / (np.sqrt((d ** 2).sum()) + 1e-9)
            rirs.append(out)
        np.save(WORK / "rirs.npy", np.stack(rirs))
        say("room responses:", len(rirs))


# --- rendering one training clip --------------------------------------------

G: dict = {}  # per-process pools, filled by _init_worker (fork shares the pages)


def _init_worker():
    G["esc"] = np.load(WORK / "esc.npy", mmap_mode="r")
    G["cv"] = np.load(WORK / "cv.npy", mmap_mode="r")
    G["cvb"] = np.load(WORK / "cv_bounds.npy")
    G["rirs"] = np.load(WORK / "rirs.npy")
    G["room"] = [read16k(p) for p in sorted((W / "recordings").glob("*/*/room/*.wav"))]


def _cv_piece(rng, max_len: int) -> np.ndarray:
    i = int(rng.integers(0, len(G["cvb"]) - 1))
    a, b = int(G["cvb"][i]), int(G["cvb"][i + 1])
    if b - a > max_len:
        a = int(rng.integers(a, b - max_len))
        b = a + max_len
    return np.asarray(G["cv"][a:b], dtype=np.float32) / 32768


def _background(rng, n: int) -> tuple[np.ndarray, float]:
    """A noise bed and the lowest sensible speech-to-noise ratio for it (dB)."""
    r = rng.random()
    if r < 0.55:
        clip = G["esc"][int(rng.integers(0, len(G["esc"])))]
        a = int(rng.integers(0, len(clip) - n))
        return np.asarray(clip[a:a + n], dtype=np.float32) / 32768, 3.0
    if r < 0.80:  # other people talking, a television
        bed = np.zeros(n, np.float32)
        pos = 0
        while pos < n:
            piece = _cv_piece(rng, n)
            bed[pos:pos + len(piece)] = piece[: n - pos]
            pos += len(piece)
        return bed, 8.0
    if G["room"] and r < 0.92:
        room = G["room"][int(rng.integers(0, len(G["room"])))]
        a = int(rng.integers(0, max(1, len(room) - n)))
        return np.resize(room[a:a + n], n), 10.0
    return rng.standard_normal(n).astype(np.float32) * 0.01, 10.0


def render(speech: np.ndarray, seed: int, light: bool = False) -> np.ndarray:
    """Place `speech` so it ends at the right edge of a 2 s clip, as a room would deliver it."""
    from scipy.signal import fftconvolve, resample
    rng = np.random.default_rng(seed)
    s = speech
    if not light:
        factor = rng.uniform(0.88, 1.14)
        s = resample(s, max(800, int(len(s) / factor))).astype(np.float32)
    tail = 0
    if rng.random() < (0.25 if light else 0.5):
        rir = G["rirs"][int(rng.integers(0, len(G["rirs"])))]
        tail = int(0.2 * SR)
        s = fftconvolve(s, rir)[: len(s) + tail].astype(np.float32)
    level = 10 ** rng.uniform(math.log10(0.006), math.log10(0.22))
    s = s * (level / rms(s))
    buf = np.zeros(CLIP, np.float32)
    end = CLIP - int(rng.uniform(0.0, 0.35) * SR) + tail
    s = s[: len(s) - max(0, end - CLIP)] if end > CLIP else s
    end = min(end, CLIP)
    start = end - len(s)
    if start < 0:
        s, start = s[-end:], 0
    buf[start:end] = s
    if start > int(0.6 * SR) and rng.random() < 0.15:  # someone was already talking
        lead = _cv_piece(rng, start - int(rng.uniform(0.1, 0.5) * SR))
        lead = lead * (level * rng.uniform(0.5, 1.2) / rms(lead))
        buf[start - int(0.1 * SR) - len(lead): start - int(0.1 * SR)] += lead[: start - int(0.1 * SR)][-len(lead):]
    if rng.random() < (0.5 if light else 0.8):
        bed, floor = _background(rng, CLIP)
        snr = rng.uniform(floor, 28.0)
        buf += bed * (level / (10 ** (snr / 20)) / rms(bed))
    buf += rng.standard_normal(CLIP).astype(np.float32) * 10 ** rng.uniform(-4.6, -3.4)
    return (np.clip(buf, -1, 1) * 32767).astype(np.int16)


def _speech_of(item: dict, part: str) -> np.ndarray:
    x = read16k(item["path"])
    if "span" in item:
        a, b = item["span"]
        x = x[max(0, int((a - 0.05) * SR)): int((b + 0.05) * SR)]
    else:
        x = trim(x)
    if part == "head":  # only the "Hey": must not wake on its own
        x = x[: int(len(x) * 0.42)]
    return x[-CLIP:]


def _render_task(task):
    kind, item, seed, light = task
    rng = np.random.default_rng(seed)
    if kind == "cv":
        return render(_cv_piece(rng, int(rng.uniform(0.6, 2.0) * SR)), seed)
    if kind == "noise":
        bed, _ = _background(rng, CLIP)
        gain = 10 ** rng.uniform(math.log10(0.003), math.log10(0.2)) / rms(bed)
        return (np.clip(bed * gain, -1, 1) * 32767).astype(np.int16)
    return render(_speech_of(item, kind), seed, light)


def cmd_features(args) -> None:
    from openwakeword.utils import AudioFeatures
    items = load_synth(args.sets.split(",")) + load_real()
    drop = set(json.loads((WORK / "drop.json").read_text())) if (WORK / "drop.json").exists() else set()
    items = [it for it in items if it["id"] not in drop]
    say(f"{len(items)} source clips ({len(drop)} dropped as mispronounced)")
    tasks, meta = [], []

    def add(kind, idx, copies, light=False):
        for c in range(copies):
            seed = int.from_bytes(hashlib.sha1(f"{kind}/{idx}/{c}".encode()).digest()[:6], "big")
            tasks.append((kind, items[idx] if idx >= 0 else None, seed, light))
            meta.append((kind, idx, c))

    for i, it in enumerate(items):
        wake = it["label"] in PHRASES
        if it["real"]:
            if it["split"] == 2:
                add("full", i, 6, light=True)
            else:
                add("full", i, 60 if wake else 20)
                if wake:
                    add("head", i, 6)
        else:
            add("full", i, (4 if wake else 3) if it["split"] == 0 else 2)
            if wake and it["split"] == 0 and i % 3 == 0:
                add("head", i, 1)
    for c in range(args.cv):
        add("cv", -1 - c, 1)
    for c in range(args.noise):
        add("noise", -1 - c, 1)
    say(f"rendering and embedding {len(tasks)} clips")

    af = AudioFeatures(melspec_onnx_model_path=str(W / "graphs" / "melspectrogram.onnx"),
                       embedding_onnx_model_path=str(W / "graphs" / "embedding_model.onnx"), ncpu=4)
    feats = np.lib.format.open_memmap(WORK / "feats.npy", mode="w+", dtype=np.float16,
                                      shape=(len(tasks), WIN, DIM))
    shard = 4096
    with Pool(8, initializer=_init_worker) as pool:
        for a in range(0, len(tasks), shard):
            clips = np.stack(pool.map(_render_task, tasks[a:a + shard], chunksize=64))
            feats[a:a + len(clips)] = af.embed_clips(clips, batch_size=128, ncpu=8).astype(np.float16)
            say(f"  {a + len(clips)}/{len(tasks)}")
    feats.flush()
    (WORK / "items.json").write_text(json.dumps(items))
    (WORK / "meta.json").write_text(json.dumps(meta))


# --- continuous speech as negatives -----------------------------------------

CHUNK = 30 * SR  # embedded as one clip: 366 consecutive embeddings


def roomify(x: np.ndarray, rng) -> np.ndarray:
    """Give a long stretch of clean speech the same treatment the wake clips get."""
    from scipy.signal import fftconvolve
    if rng.random() < 0.5:
        x = fftconvolve(x, G["rirs"][int(rng.integers(0, len(G["rirs"])))])[: len(x)].astype(np.float32)
    level = 10 ** rng.uniform(math.log10(0.006), math.log10(0.22))
    x = x * (level / rms(x))
    if rng.random() < 0.6:
        bed = np.concatenate([_background(rng, CLIP)[0] for _ in range(len(x) // CLIP + 1)])[: len(x)]
        x = x + bed * (level / (10 ** (rng.uniform(5.0, 30.0) / 20)) / rms(bed))
    x = x + rng.standard_normal(len(x)).astype(np.float32) * 10 ** rng.uniform(-4.6, -3.4)
    return (np.clip(x, -1, 1) * 32767).astype(np.int16)


def cmd_stream(args) -> None:
    """Embed a tar of speech recordings as one continuous stream (for negatives and false-wake tests)."""
    import tarfile
    import soundfile as sf
    from openwakeword.utils import AudioFeatures
    af = AudioFeatures(melspec_onnx_model_path=str(W / "graphs" / "melspectrogram.onnx"),
                       embedding_onnx_model_path=str(W / "graphs" / "embedding_model.onnx"), ncpu=4)
    _init_worker()
    rng = np.random.default_rng(int(hashlib.sha1(args.name.encode()).hexdigest()[:8], 16))
    out, pending, parts, have = [], [], [], 0

    def flush():
        if pending:
            out.append(af.embed_clips(np.stack(pending), batch_size=8, ncpu=1).astype(np.float16))
            pending.clear()

    def decode(raw: bytes) -> np.ndarray:
        d, sr = sf.read(io.BytesIO(raw), dtype="float32", always_2d=True)
        d = d.mean(axis=1)
        if sr != SR:
            from scipy.signal import resample_poly
            d = resample_poly(d, SR, sr).astype(np.float32)
        return d

    def fetch(url: str) -> np.ndarray:
        """Decode a remote recording with ffmpeg; an unreachable one is skipped."""
        raw = subprocess.run(["ffmpeg", "-v", "quiet", "-user_agent", "Mozilla/5.0", "-i", url, "-f", "s16le",
                              "-ac", "1", "-ar", str(SR), "-"], capture_output=True, timeout=1800).stdout
        return np.frombuffer(raw, dtype=np.int16).astype(np.float32) / 32768

    def recordings():
        for src in args.tar:
            if src.endswith(".txt"):  # one URL per line
                from concurrent.futures import ThreadPoolExecutor
                urls = [u for u in Path(src).read_text().split() if u]
                with ThreadPoolExecutor(3) as pool:
                    pending_urls = [pool.submit(fetch, u) for u in urls[:4]]
                    for k in range(len(urls)):
                        d = pending_urls.pop(0).result()
                        if k + 4 < len(urls):
                            pending_urls.append(pool.submit(fetch, urls[k + 4]))
                        if len(d) > SR:
                            yield d
            elif src.endswith(".parquet"):  # Hugging Face audio dataset shard
                import pyarrow.parquet as pq
                for batch in pq.ParquetFile(src).iter_batches(batch_size=8, columns=["audio"]):
                    for row in batch.column("audio").to_pylist():
                        yield decode(row["bytes"])
            else:
                with tarfile.open(src) as t:
                    for m in t:
                        if m.name.endswith(".wav"):
                            yield decode(t.extractfile(m).read())

    for d in recordings():
        parts.append(trim(d, 0.15))
        have += len(parts[-1])
        while have >= CHUNK:
            x = np.concatenate(parts)
            pending.append(roomify(x[:CHUNK], rng))
            parts, have = [x[CHUNK:]], len(x) - CHUNK
            if len(pending) == 24:
                flush()
                if len(out) % 10 == 0:
                    say(f"  {args.name}: {sum(len(o) for o in out) * 30 / 3600:.1f} h")
    flush()
    arr = np.concatenate(out)
    np.save(WORK / f"stream_{args.name}.npy", arr)
    say(f"{args.name}: {arr.shape}, {len(arr) * 30 / 3600:.1f} h")


# --- training ---------------------------------------------------------------

TRAIN_STREAMS = ["fleurs_ro_train", "fleurs_en_test", "vox_ro_train", "radio_ro_train"]
EVAL_STREAMS = ["radio_ro_eval", "fleurs_ro_eval", "vox_ro_test", "fleurs_en_dev"]


def acav():
    """The downloaded head of openWakeWord's ACAV100M negative features."""
    path = DATA / "acav_part.bin"
    with open(path, "rb") as f:
        np.lib.format.read_magic(f)
        np.lib.format.read_array_header_1_0(f)
        offset = f.tell()
    rows = (path.stat().st_size - offset) // (WIN * DIM * 2)
    return np.memmap(path, dtype=np.float16, mode="r", offset=offset, shape=(rows, WIN, DIM))


def f32(a) -> np.ndarray:
    """float16 -> float32 through torch: numpy converts half floats in software, about 20x slower."""
    import torch
    a = np.ascontiguousarray(a)
    return a if a.dtype == np.float32 else torch.from_numpy(a).float().numpy()


def make_model():
    from torch import nn
    return nn.Sequential(nn.Flatten(), nn.Linear(WIN * DIM, 256), nn.ReLU(), nn.Dropout(0.15),
                         nn.Linear(256, 128), nn.ReLU(), nn.Linear(128, 1))


def scores_of(model, feats, batch: int = 16384, raw: bool = False) -> np.ndarray:
    """Scores in 0..1, or with `raw` the logits behind them (scores saturate near 1)."""
    import torch
    model.eval()
    out = []
    with torch.no_grad():
        for a in range(0, len(feats), batch):
            x = torch.from_numpy(f32(feats[a:a + batch]))
            z = model((x - MU) / SD).squeeze(1)
            out.append((z if raw else torch.sigmoid(z)).numpy())
    return np.concatenate(out) if out else np.zeros(0, np.float32)


def windows(stream: np.ndarray) -> np.ndarray:
    """All 16-embedding windows of a [chunks, T, 96] stream, as [chunks, T-15, 16, 96] (a view)."""
    v = np.lib.stride_tricks.sliding_window_view(stream, WIN, axis=1)  # [c, T-15, 96, 16]
    return v.transpose(0, 1, 3, 2)


def stream_scores(model, stream: np.ndarray) -> np.ndarray:
    """Per-hop logits, [chunks, T-15]."""
    w = windows(stream)
    return np.stack([scores_of(model, np.ascontiguousarray(w[c]), raw=True) for c in range(len(w))])


def stream_fires(scores: np.ndarray, thr: float) -> int:
    """Count detections the way the detector does: 2 crossings within 5 hops, then 2 s refractory."""
    total = 0
    for row in np.atleast_2d(scores):
        over = row >= thr
        if not over.any():
            continue
        recent = np.convolve(over.astype(np.int32), np.ones(5, np.int32))[: len(over)]
        last = -10 ** 9
        for h in np.nonzero(over & (recent >= 2))[0]:
            if h - last > 25:
                total += 1
                last = h
    return total


class Data:
    def __init__(self):
        self.feats = f32(np.load(WORK / "feats.npy"))
        self.items = json.loads((WORK / "items.json").read_text())
        meta = json.loads((WORK / "meta.json").read_text())
        self.kind = np.array([m[0] for m in meta])
        self.idx = np.array([m[1] for m in meta])
        self.label = np.array([self.items[i]["label"] if i >= 0 else "bg" for i in self.idx])
        self.split = np.array([self.items[i]["split"] if i >= 0 else 0 for i in self.idx])
        self.real = np.array([self.items[i]["real"] if i >= 0 else 0 for i in self.idx])
        if (WORK / "drop.json").exists():  # clips `clean` found not to say the phrase
            bad = set(json.loads((WORK / "drop.json").read_text()))
            self.split[np.array([i >= 0 and self.items[i]["id"] in bad for i in self.idx])] = 9
        self.half = np.array([hashlib.sha1(self.items[i]["voice"].encode()).digest()[1] % 2 if i >= 0 else 0
                              for i in self.idx])
        self.acav = acav()
        self.n_acav_val = min(80000, len(self.acav) // 8)
        self.n_acav = len(self.acav) - self.n_acav_val
        self.train_streams = [f32(np.load(f)) for n in TRAIN_STREAMS for f in sorted(WORK.glob(f"stream_{n}*.npy"))]
        self.eval_streams = {n: np.load(WORK / f"stream_{n}.npy") for n in EVAL_STREAMS
                             if (WORK / f"stream_{n}.npy").exists()}
        val = np.load(DATA / "validation_set_features.npy")
        usable = len(val) // 366 * 366
        self.eval_streams["openwakeword validation"] = val[:usable].reshape(-1, 366, DIM).astype(np.float16)

    def rows(self, mask) -> np.ndarray:
        return np.nonzero(mask)[0]

    def groups(self, phrase: str, fold=None):
        """Row indexes: positives (synth, real), hard negatives, general negatives — train split."""
        other = [p for p in PHRASES if p != phrase][0]
        tr = self.split == 0
        if fold is not None:  # cross-fitting: leave out half of the synthetic voices
            tr = tr & ((self.half != fold) | (self.real == 1))
        full = self.kind == "full"
        pos_s = self.rows(tr & full & (self.label == phrase) & (self.real == 0))
        pos_r = self.rows(tr & full & (self.label == phrase) & (self.real == 1))
        hard = self.rows(tr & ((full & np.isin(self.label, ["neg:" + phrase, other, "neg:real"]))
                               | ((self.kind == "head") & np.isin(self.label, PHRASES))))
        soft = self.rows(tr & ((full & (self.label == "neg:" + other)) | np.isin(self.kind, ["cv", "noise"])))
        return pos_s, pos_r, hard, soft

    def acav_blocks(self, rng, n: int, block: int = 64) -> np.ndarray:
        starts = rng.integers(0, self.n_acav - block, n // block)
        return f32(np.concatenate([self.acav[a:a + block] for a in np.sort(starts)]))

    def stream_sample(self, rng, n: int) -> np.ndarray:
        out = []
        for s in self.train_streams:
            k = max(1, int(n * s.shape[0] / sum(t.shape[0] for t in self.train_streams)))
            c = rng.integers(0, s.shape[0], k)
            o = rng.integers(0, s.shape[1] - WIN, k)
            out.append(s[c[:, None], o[:, None] + np.arange(WIN)])
        return np.concatenate(out) if out else np.zeros((0, WIN, DIM), np.float32)

    def mine(self, model, keep: int = 30000) -> np.ndarray:
        """The negatives the model currently finds most wake-like, from ACAV and the speech streams."""
        best = []
        for a in range(0, self.n_acav, 65536):
            block = f32(self.acav[a:min(a + 65536, self.n_acav)])
            sc = scores_of(model, block)
            top = np.argsort(sc)[-(keep // 12):]
            best.append((sc[top], block[top]))
        for s in self.train_streams:
            w = windows(s)
            for c in range(0, len(w), 64):
                block = np.ascontiguousarray(w[c:c + 64]).reshape(-1, WIN, DIM)[::2]
                sc = scores_of(model, block)
                top = np.argsort(sc)[-(keep // 40):]
                best.append((sc[top], block[top]))
        sc = np.concatenate([b[0] for b in best])
        fe = np.concatenate([b[1] for b in best])
        top = np.argsort(sc)[-keep:]
        say(f"    mined {len(top)} hard negatives, scores {sc[top].min():.3f}..{sc[top].max():.3f}")
        return fe[top]


def fit(data: Data, phrase: str, steps: int, fold=None, seed: int = 0, neg_weight: float = 2.0, mine: bool = True):
    import torch
    torch.manual_seed(seed)
    torch.set_num_threads(8)
    rng = np.random.default_rng(seed)
    pos_s, pos_r, hard, soft = data.groups(phrase, fold)
    model = make_model()
    opt = torch.optim.AdamW(model.parameters(), lr=1e-3, weight_decay=1e-4)
    sched = torch.optim.lr_scheduler.OneCycleLR(opt, max_lr=2e-3, total_steps=steps)
    bce = torch.nn.BCEWithLogitsLoss(reduction="none")
    n_real = 96 if len(pos_r) else 0
    n_pos = 384
    mined = None
    mine_at = {int(steps * f) for f in (0.3, 0.5, 0.7, 0.85)} if mine else set()

    for step in range(steps):
        if step in mine_at:
            found = data.mine(model)
            mined = found if mined is None else np.concatenate([mined[-30000:], found])
        model.train()
        parts = [data.feats[rng.choice(pos_s, n_pos - n_real)]]
        if n_real:
            parts.append(data.feats[rng.choice(pos_r, n_real)])
        parts += [data.feats[rng.choice(hard, 448)], data.feats[rng.choice(soft, 192)],
                  data.acav_blocks(rng, 768), data.stream_sample(rng, 256)]
        if mined is not None:
            parts.append(mined[rng.integers(0, len(mined), 512)])
        x = torch.from_numpy(np.concatenate(parts))
        y = torch.zeros(len(x), 1)
        y[:n_pos] = 1.0
        loss_all = bce(model((x - MU) / SD), y)
        # Confident wrong answers on negatives cost extra: they are the false wakes.
        weight = torch.where(y > 0.5, torch.tensor(1.0), torch.tensor(neg_weight))
        loss = (loss_all * weight).sum() / weight.sum()
        opt.zero_grad()
        loss.backward()
        opt.step()
        sched.step()
        if (step + 1) % 4000 == 0:
            say(f"  {phrase} step {step + 1}/{steps} loss {loss.item():.4f}")
    return model


TEMPERATURE = 2.0  # spreads the exported scores so the sensitivity knob has travel


def report(data: Data, phrase: str, model, target_fa_per_hour: float = 0.2) -> dict:
    """Pick the operating point, print what it costs, and return the logit that becomes score 0.5."""
    other = [p for p in PHRASES if p != phrase][0]
    full = data.kind == "full"
    streams = {n: stream_scores(model, s) for n, s in data.eval_streams.items()}
    hours = {n: v.size * 0.08 / 3600 for n, v in streams.items()}
    s_acav = scores_of(model, data.acav[data.n_acav:], raw=True)
    acav_hours = len(s_acav) * 1.28 / 3600
    wake = {
        "real voices, test takes": data.rows(full & (data.label == phrase) & (data.split == 2)),
        "synthetic voices never trained on": data.rows(full & (data.label == phrase) & (data.split == 1)),
    }
    traps = {
        "synthetic near-misses, unseen voices": data.rows(full & (data.label == "neg:" + phrase) & (data.split == 1)),
        "the other wake phrase": data.rows(full & (data.label == other) & (data.split >= 1) & (data.split <= 2)),
        "real near-misses and talk, test takes": data.rows(full & (data.label == "neg:real") & (data.split == 2)),
    }
    wake_sc = {k: scores_of(model, data.feats[v], raw=True) for k, v in wake.items() if len(v)}
    trap_sc = {k: scores_of(model, data.feats[v], raw=True) for k, v in traps.items() if len(v)}

    def fa(z):
        return sum(stream_fires(v, z) for v in streams.values()) / sum(hours.values())

    cut = next((float(z) for z in np.arange(0.0, 16.01, 0.25) if fa(z) <= target_fa_per_hour), 16.0)
    say(f"== {phrase}: operating point at logit {cut:.2f} (exported as score 0.50)")
    for sens in (0.35, 0.5, 0.65):
        z = cut + TEMPERATURE * math.log(sens / (1 - sens))
        say(f"   sensitivity {sens:.2f}{'  <- default' if sens == 0.5 else ''}: {fa(z):.2f} false wakes/h overall")
        for n, v in streams.items():
            say(f"      false wakes {stream_fires(v, z) / hours[n]:5.2f}/h   {n} ({hours[n]:.1f} h)")
        say(f"      false windows {(s_acav >= z).sum() / acav_hours:5.2f}/h ACAV held out ({acav_hours:.0f} h)")
        for k, v in wake_sc.items():
            say(f"      heard    {(v >= z).mean() * 100:5.1f}%   {k} (n={len(v)}, single windows)")
        for k, v in trap_sc.items():
            say(f"      fooled   {(v >= z).mean() * 100:5.1f}%   {k} (n={len(v)})")
    return {"threshold": 0.5, "logit_cut": cut, "false_wakes_per_hour": fa(cut),
            "eval_hours": sum(hours.values())}


def export(model, path: Path, cut: float = 0.0) -> None:
    """Write the [1,16,96] -> score graph; `cut` is the logit that should read as 0.5."""
    import torch
    from torch import nn
    model.eval()
    first = model[1]
    folded = nn.Linear(first.in_features, first.out_features)
    with torch.no_grad():  # (x - MU) / SD folded into the first layer
        folded.weight.copy_(first.weight / SD)
        folded.bias.copy_(first.bias - first.weight.sum(dim=1) * MU / SD)
    last = nn.Linear(model[6].in_features, 1)
    with torch.no_grad():  # sigmoid((logit - cut) / TEMPERATURE)
        last.weight.copy_(model[6].weight / TEMPERATURE)
        last.bias.copy_((model[6].bias - cut) / TEMPERATURE)
    net = nn.Sequential(nn.Flatten(), folded, nn.ReLU(), model[4], nn.ReLU(), last, nn.Sigmoid())
    net.eval()
    path.parent.mkdir(parents=True, exist_ok=True)
    torch.onnx.export(net, torch.randn(1, WIN, DIM), str(path), input_names=["x"], output_names=["score"],
                      dynamic_axes={"x": {0: "batch"}, "score": {0: "batch"}}, opset_version=17, dynamo=False)


def cmd_clean(args) -> None:
    """Find synthesized positives that do not say the phrase: score each with a model that never saw its voice."""
    data = Data()
    drop, table = [], {}
    for phrase in PHRASES:
        models = [fit(data, phrase, args.steps, fold=f, seed=f, mine=False) for f in (0, 1)]
        rows = data.rows((data.kind == "full") & (data.label == phrase) & (data.real == 0) & (data.split == 0))
        score = np.zeros(len(rows), np.float32)
        for f in (0, 1):
            pick = data.half[rows] == f
            score[pick] = scores_of(models[f], data.feats[rows[pick]])
        by_clip: dict[int, list] = {}
        for r, sc in zip(data.idx[rows], score):
            by_clip.setdefault(int(r), []).append(float(sc))
        for i, ss in by_clip.items():
            best = max(ss)
            table.setdefault((phrase, data.items[i]["provider"]), []).append(best)
            if best < args.cut:
                drop.append(data.items[i]["id"])
    for (phrase, prov), v in sorted(table.items()):
        v = np.array(v)
        say(f"{phrase:11s} {prov:46s} n={len(v):5d}  below {args.cut}: {(v < args.cut).mean() * 100:5.1f}%  "
            f"below 0.5: {(v < 0.5).mean() * 100:5.1f}%")
    (WORK / "drop_candidates.json").write_text(json.dumps(drop))
    say(f"{len(drop)} clips look wrong; wrote drop_candidates.json (rename to drop.json to exclude them)")


def cmd_train(args) -> None:
    import torch
    data = Data()
    say(f"{len(data.feats)} rendered windows, {len(data.acav)} ACAV windows ({len(data.acav) * 1.28 / 3600:.0f} h), "
        f"{sum(s.shape[0] for s in data.train_streams) * 30 / 3600:.1f} h of continuous speech")
    out = {}
    for phrase in args.phrases.split(","):
        model = fit(data, phrase, args.steps, neg_weight=args.neg_weight)
        out[phrase] = report(data, phrase, model, args.target)
        export(model, W / "out" / f"{phrase}.onnx", out[phrase]["logit_cut"])
        torch.save(model.state_dict(), WORK / f"{phrase}.pt")
        # Optional sidecar Fono's model picker reads from beside `<phrase>.ort`.
        (W / "out" / f"{phrase}.json").write_text(json.dumps(
            {"label": LABELS.get(phrase, phrase), "threshold": 0.5, "license": "private"}, ensure_ascii=False, indent=1) + "\n")
    path = W / "out" / "thresholds.json"
    old = json.loads(path.read_text()) if path.exists() else {}
    path.write_text(json.dumps({**old, **out}, indent=1))


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("pools").set_defaults(fn=cmd_pools)
    f = sub.add_parser("features")
    f.add_argument("--sets", default="v1")
    f.add_argument("--cv", type=int, default=16000)
    f.add_argument("--noise", type=int, default=6000)
    f.set_defaults(fn=cmd_features)
    st = sub.add_parser("stream")
    st.add_argument("--name", required=True)
    st.add_argument("tar", nargs="+")
    st.set_defaults(fn=cmd_stream)
    c = sub.add_parser("clean")
    c.add_argument("--steps", type=int, default=5000)
    c.add_argument("--cut", type=float, default=0.05)
    c.set_defaults(fn=cmd_clean)
    t = sub.add_parser("train")
    t.add_argument("--steps", type=int, default=20000)
    t.add_argument("--phrases", default=",".join(PHRASES))
    t.add_argument("--neg-weight", type=float, default=2.0)
    t.add_argument("--target", type=float, default=0.2, help="false wakes per hour the threshold is chosen for")
    t.set_defaults(fn=cmd_train)
    args = p.parse_args()
    args.fn(args)
    return 0


if __name__ == "__main__":
    sys.exit(main())
