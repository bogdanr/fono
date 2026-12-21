#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Play the recorded takes through the exported wake-word models as a live stream.

Uses openWakeWord's own streaming front-end (80 ms hops through the frozen
melspectrogram and embedding graphs), which Fono's detector mirrors, and the
detector's firing rule: two hops over the threshold within five.

    wakeword_check.py                 # test-only takes, chosen thresholds
    wakeword_check.py --all --thr 0.5

Run with .venv-wakeword/bin/python.
"""
import argparse
import json
import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import wakeword_fit as fit  # noqa: E402

W = fit.W


def stream_scores(model, name: str, pcm: np.ndarray) -> np.ndarray:
    model.reset()
    return np.array([model.predict(pcm[a:a + 1280])[name] for a in range(0, len(pcm) - 1279, 1280)])


def fired(scores: np.ndarray, thr: float) -> bool:
    over = scores >= thr
    return bool((np.convolve(over.astype(int), np.ones(5, int))[: len(over)] >= 2).any())


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--all", action="store_true", help="also the takes the models were trained on")
    p.add_argument("--thr", type=float, help="one threshold for every phrase (default: thresholds.json)")
    p.add_argument("--models-dir", type=Path, default=W / "out")
    p.add_argument("-v", "--verbose", action="store_true", help="list every miss and false wake")
    args = p.parse_args()
    from openwakeword.model import Model
    chosen = json.loads((args.models_dir / "thresholds.json").read_text())
    rooms = [fit.read16k(f) for f in sorted((W / "recordings").glob("*/*/room/*.wav"))]
    rng = np.random.default_rng(0)
    items = [it for it in fit.load_real() if args.all or it["split"] == 2]
    for phrase in fit.PHRASES:
        path = args.models_dir / f"{phrase}.onnx"
        if not path.exists():
            continue
        model = Model(wakeword_model_paths=[str(path)],
                      melspec_onnx_model_path=str(W / "graphs" / "melspectrogram.onnx"),
                      embedding_onnx_model_path=str(W / "graphs" / "embedding_model.onnx"))
        thr = args.thr or chosen[phrase]["threshold"]
        tally: dict[str, list] = {}
        for it in items:
            room = rooms[int(rng.integers(0, len(rooms)))]
            lead = np.resize(room, 4 * fit.SR)
            x = np.concatenate([lead, fit.read16k(it["path"]), lead[: 2 * fit.SR]])
            sc = stream_scores(model, phrase, (np.clip(x, -1, 1) * 32767).astype(np.int16))
            hit = fired(sc, thr)
            if it["label"] == phrase:
                key = f'heard     {it["voice"][5:]:8s} {it["block"]}'
            elif it["label"] in fit.PHRASES:
                key = "fooled by the other phrase"
            else:
                key = "fooled by a real near-miss / talk"
            tally.setdefault(key, []).append(hit)
            wrong = hit != (it["label"] == phrase)
            if args.verbose and wrong:
                print(f'   {"MISSED" if it["label"] == phrase else "FALSE WAKE"} {it["id"]} (peak score {sc.max():.2f})')
        print(f"== {phrase} at threshold {thr:.2f}")
        for key, v in sorted(tally.items()):
            print(f"   {key:40s} {sum(v):3d} of {len(v):3d}")
        heard = [h for k, v in tally.items() if k.startswith("heard") for h in v]
        if heard:
            print(f"   {'heard, all speakers':40s} {sum(heard):3d} of {len(heard):3d} ({100 * sum(heard) / len(heard):.0f}%)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
