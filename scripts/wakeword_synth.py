#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Synthesize wake-word training clips with cloud text-to-speech voices.

PRIVATE models only: the audio comes from proprietary services whose terms
govern it, so nothing made here may feed the shippable `hey_fono` default
(see calibration/wakeword/README.md).

    wakeword_synth.py voices                 # cache every provider's voice list
    wakeword_synth.py plan  --set pilot      # write the job list for a set
    wakeword_synth.py run   --set pilot      # synthesize what is missing
    wakeword_synth.py stats --set pilot

Clips land in calibration/wakeword/synth/<set>/<provider>/<id>.wav (16 kHz
mono) with one line per clip in manifest.jsonl. A run can be interrupted and
restarted; finished clips are skipped. Spending is tracked in ledger.json and
the run stops at --budget (an estimate: each provider bills differently).

Standard library + ffmpeg only. Keys are read from ~/.config/fono/secrets.toml.
"""
import argparse
import base64
import hashlib
import json
import os
import random
import subprocess
import sys
import threading
import time
import tomllib
import urllib.error
import urllib.parse
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
SYNTH_DIR = REPO_ROOT / "calibration" / "wakeword" / "synth"
UA = "wakeword-synth/1"


class ApiError(Exception):
    def __init__(self, status: int, body: str):
        super().__init__(f"HTTP {status}: {body[:300]}")
        self.status = status


def keys() -> dict:
    path = Path(os.environ.get("FONO_SECRETS", Path.home() / ".config/fono/secrets.toml"))
    return tomllib.loads(path.read_text())["keys"]


def http(url: str, headers: dict, body: dict | None = None, timeout: float = 90) -> tuple[bytes, str]:
    data = json.dumps(body).encode() if body is not None else None
    hdrs = {"User-Agent": UA, **headers}
    if data is not None:
        hdrs.setdefault("Content-Type", "application/json")
    req = urllib.request.Request(url, data=data, headers=hdrs)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.read(), r.headers.get("Content-Type", "")
    except urllib.error.HTTPError as e:
        raise ApiError(e.code, e.read().decode("utf-8", "replace")) from None


def get_json(url: str, headers: dict):
    return json.loads(http(url, headers)[0])


def to_wav16k(audio: bytes, out: Path, raw_rate: int | None = None) -> float:
    """Decode whatever the provider sent to 16 kHz mono WAV; return seconds."""
    out.parent.mkdir(parents=True, exist_ok=True)
    tmp = out.with_suffix(".part.wav")
    src = ["-f", "s16le", "-ar", str(raw_rate), "-ac", "1"] if raw_rate else []
    proc = subprocess.run(
        ["ffmpeg", "-v", "error", "-y", *src, "-i", "pipe:0", "-ac", "1", "-ar", "16000",
         "-c:a", "pcm_s16le", str(tmp)], input=audio, capture_output=True)
    if proc.returncode != 0 or not tmp.exists() or tmp.stat().st_size < 1000:
        tmp.unlink(missing_ok=True)
        raise ApiError(0, "undecodable audio: " + proc.stderr.decode("utf-8", "replace")[:200])
    seconds = (tmp.stat().st_size - 44) / 32000
    tmp.replace(out)
    return seconds


# --- providers: each returns (audio bytes, raw PCM rate or None) -----------

def tts_gemini(k, job):
    cfg = {"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": job["voice"]}}}
    if job.get("lang"):
        cfg["languageCode"] = job["lang"]
    part = {"text": job["text"]}
    if job.get("style"):
        part["speech_metadata"] = {"style": job["style"]}
    body = {"contents": [{"parts": [part]}],
            "generationConfig": {"responseModalities": ["AUDIO"], "speechConfig": cfg}}
    url = f"https://generativelanguage.googleapis.com/v1beta/models/{job['model']}:generateContent"
    reply = json.loads(http(url, {"x-goog-api-key": k["GEMINI_API_KEY"]}, body)[0])
    try:
        part = next(p for p in reply["candidates"][0]["content"]["parts"] if "inlineData" in p)
    except (KeyError, IndexError, StopIteration):
        raise ApiError(0, "no audio in reply: " + json.dumps(reply)[:200]) from None
    audio = base64.b64decode(part["inlineData"]["data"])
    mime = part["inlineData"].get("mimeType", "")
    if audio[:4] == b"RIFF":
        return audio, None
    rate = 24000
    if "rate=" in mime:
        rate = int(mime.split("rate=")[1].split(";")[0])
    return audio, rate


def tts_openrouter(k, job):
    body = {"model": job["model"], "input": job["text"], "voice": job["voice"], "response_format": "mp3"}
    if job.get("style"):
        body["instructions"] = job["style"]
    if job.get("speed"):
        body["speed"] = job["speed"]
    audio, _ = http("https://openrouter.ai/api/v1/audio/speech",
                    {"Authorization": "Bearer " + k["OPENROUTER_API_KEY"]}, body)
    return audio, None


def tts_fish(k, job):
    body = {"text": job["text"], "format": "pcm", "sample_rate": 24000}
    if job.get("voice"):
        body["reference_id"] = job["voice"]
    if job.get("lang"):
        body["language"] = job["lang"][:2]
    audio, _ = http("https://api.fish.audio/v1/tts",
                    {"Authorization": "Bearer " + k["FISH_API_KEY"], "model": job["model"]}, body)
    return audio, 24000


def tts_elevenlabs(k, job):
    body = {"text": job["text"], "model_id": job["model"]}
    if job.get("lang"):
        body["language_code"] = job["lang"][:2]
    url = f"https://api.elevenlabs.io/v1/text-to-speech/{job['voice']}?output_format=pcm_24000"
    audio, _ = http(url, {"xi-api-key": k["ELEVENLABS_API_KEY"]}, body)
    return audio, 24000


def tts_cartesia(k, job):
    body = {"model_id": job["model"], "transcript": job["text"],
            "voice": {"mode": "id", "id": job["voice"]},
            "output_format": {"container": "raw", "encoding": "pcm_s16le", "sample_rate": 24000}}
    if job.get("lang"):
        body["language"] = job["lang"][:2]
    if job.get("speed"):
        body["generation_config"] = {"speed": job["speed"]}
    audio, _ = http("https://api.cartesia.ai/tts/bytes",
                    {"X-Api-Key": k["CARTESIA_API_KEY"], "Cartesia-Version": "2026-03-01"}, body)
    return audio, 24000


PROVIDERS = {"gemini": tts_gemini, "openrouter": tts_openrouter, "fish": tts_fish,
             "elevenlabs": tts_elevenlabs, "cartesia": tts_cartesia}
# parallel requests per provider
WORKERS = {"gemini": 4, "openrouter": 6, "fish": 2, "elevenlabs": 2, "cartesia": 3}


# --- voice lists ------------------------------------------------------------

def fetch_voices(k) -> dict:
    out = {}
    v = get_json("https://generativelanguage.googleapis.com/v1beta/voices?pageSize=1000",
                 {"x-goog-api-key": k["GEMINI_API_KEY"]})["voices"]
    out["gemini"] = [{"id": x["id"], "lang": x.get("language_code"), "gender": x.get("gender"),
                      "name": x.get("display_name")} for x in v]

    out["elevenlabs"] = [
        {"id": x["voice_id"], "lang": (x.get("labels") or {}).get("language"),
         "gender": (x.get("labels") or {}).get("gender"), "name": x.get("name"),
         "accent": (x.get("labels") or {}).get("accent")}
        for x in get_json("https://api.elevenlabs.io/v2/voices?page_size=100",
                          {"xi-api-key": k["ELEVENLABS_API_KEY"]})["voices"]]

    hdr = {"X-Api-Key": k["CARTESIA_API_KEY"], "Cartesia-Version": "2026-03-01"}
    cart = {}
    for lang in ("ro", "en", "de", "fr", "es", "it"):
        after = None
        for _ in range(20):
            url = f"https://api.cartesia.ai/voices?limit=100&language={lang}" + (
                f"&starting_after={after}" if after else "")
            page = get_json(url, hdr)
            items = page.get("data", [])
            for x in items:
                cart.setdefault(x["id"], {"id": x["id"], "lang": lang, "gender": x.get("gender"),
                                          "name": x.get("name")})
            if not page.get("has_more") or not items:
                break
            after = items[-1]["id"]
    out["cartesia"] = list(cart.values())

    fish = {}
    hdr = {"Authorization": "Bearer " + k["FISH_API_KEY"]}
    for lang, pages in (("ro", 6), ("en", 3), ("de", 1), ("fr", 1), ("es", 1), ("it", 1)):
        for page in range(1, pages + 1):
            url = ("https://api.fish.audio/model?self=false&sort_by=task_count&page_size=100"
                   f"&page_number={page}&language={lang}")
            try:
                items = get_json(url, hdr).get("items", [])
            except ApiError:
                break
            for x in items:
                if x.get("type") == "tts" and x.get("state") == "trained":
                    fish.setdefault(x["_id"], {"id": x["_id"], "lang": lang, "name": x.get("title"),
                                               "uses": x.get("task_count")})
            if len(items) < 100:
                break
    out["fish"] = list(fish.values())

    orv = {}
    for m in get_json("https://openrouter.ai/api/v1/audio/speech/models", {})["data"]:
        voice = m["output_modalities"][0].get("supported_parameters", {}).get("voice", {})
        if voice.get("type") == "enum":
            orv[m["id"]] = voice["values"]
    out["openrouter"] = orv
    return out


# --- running jobs -----------------------------------------------------------

def job_id(job: dict) -> str:
    ident = {key: job.get(key) for key in ("provider", "model", "voice", "lang", "text", "style", "speed", "take")}
    return hashlib.sha1(json.dumps(ident, sort_keys=True, ensure_ascii=False).encode()).hexdigest()[:16]


def estimate_cost(job: dict, seconds: float) -> float:
    """Rough USD per clip. OpenRouter is corrected from its own usage report."""
    p, n = job["provider"], len(job["text"])
    if p == "gemini":
        return seconds * 25 * 9e-6 + n * 0.5e-6
    if p == "cartesia":
        return n * 49e-6
    if p == "openrouter":
        return 0.0005  # measured 2026-12-16: $0.033 for 72 pilot clips
    return 0.0  # fish free model, elevenlabs free credits


class Run:
    def __init__(self, set_dir: Path, budget: float):
        self.dir, self.budget = set_dir, budget
        self.keys = keys()
        self.lock = threading.Lock()
        self.ledger_path = SYNTH_DIR / "ledger.json"
        self.ledger = json.loads(self.ledger_path.read_text()) if self.ledger_path.exists() else {}
        self.stop = threading.Event()
        self.fails: dict[str, int] = {}
        self.done = 0

    def spent(self) -> float:
        return sum(self.ledger.values())

    def one(self, job: dict) -> None:
        if self.stop.is_set():
            return
        group = job["provider"] + ":" + job["model"]
        if self.fails.get(group, 0) >= 40:  # this model is down or refusing; leave it
            return
        out = self.dir / job["provider"] / f"{job_id(job)}.wav"
        if out.exists():
            return
        err = None
        for attempt in range(4):
            try:
                t0 = time.monotonic()
                audio, rate = PROVIDERS[job["provider"]](self.keys, job)
                seconds = to_wav16k(audio, out, rate)
                took = time.monotonic() - t0
                break
            except ApiError as e:
                err = e
                if e.status in (429, 500, 502, 503, 504, 529):
                    time.sleep(2 ** attempt * 3 + random.random())
                    continue
                break
            except (urllib.error.URLError, TimeoutError, OSError) as e:
                err = ApiError(0, repr(e))
                time.sleep(2 + attempt * 2)
        with self.lock:
            if not out.exists():
                self.fails[group] = self.fails.get(group, 0) + 1
                with open(self.dir / "errors.jsonl", "a", encoding="utf-8") as f:
                    f.write(json.dumps({"id": job_id(job), "group": group, "voice": job.get("voice"),
                                        "error": str(err)}, ensure_ascii=False) + "\n")
                return
            self.fails[group] = 0
            cost = estimate_cost(job, seconds)
            self.ledger[job["provider"]] = self.ledger.get(job["provider"], 0.0) + cost
            entry = {**job, "id": job_id(job), "file": f"{job['provider']}/{job_id(job)}.wav",
                     "seconds": round(seconds, 2), "took": round(took, 2), "usd": round(cost, 6)}
            with open(self.dir / "manifest.jsonl", "a", encoding="utf-8") as f:
                f.write(json.dumps(entry, ensure_ascii=False) + "\n")
            self.done += 1
            if self.done % 25 == 0:
                self.ledger_path.write_text(json.dumps(self.ledger, indent=1))
                print(f"  {self.done} clips, about ${self.spent():.2f} spent in total", flush=True)
            if self.spent() >= self.budget:
                print(f"  budget ${self.budget:.2f} reached; stopping", flush=True)
                self.stop.set()

    def run(self, jobs: list[dict]) -> None:
        todo = [j for j in jobs if not (self.dir / j["provider"] / f"{job_id(j)}.wav").exists()]
        print(f"{len(todo)} of {len(jobs)} clips to make; ${self.spent():.2f} spent so far, budget ${self.budget:.2f}")
        by_provider: dict[str, list[dict]] = {}
        for j in todo:
            by_provider.setdefault(j["provider"], []).append(j)
        pools = []
        for provider, items in by_provider.items():
            random.Random(1).shuffle(items)
            pool = ThreadPoolExecutor(max_workers=WORKERS.get(provider, 2))
            pools.append(pool)
            for j in items:
                pool.submit(self.one, j)
        for pool in pools:
            pool.shutdown(wait=True)
        self.ledger_path.parent.mkdir(parents=True, exist_ok=True)
        self.ledger_path.write_text(json.dumps(self.ledger, indent=1))
        print(f"done: {self.done} new clips; about ${self.spent():.2f} spent in total")
        for group, n in sorted(self.fails.items()):
            if n:
                print(f"  {group}: stopped after {n} failures in a row (see errors.jsonl)")


# --- what to say ------------------------------------------------------------

POSITIVES = {
    "hey_pulica": ["Hey Pulică", "Hei, Pulică!", "Hei Pulică", "Hey, Pulică?", "Hey Pulică!"],
    "hey_fono": ["Hey Fono", "Hey, Fono!", "Hey Fono?", "Hey Fono.", "Hey, Fono"],
}
# Phrases that sound close but must not wake: (text, language).
TRAPS = {
    "hey_pulica": [(t, "ro") for t in [
        "Hei, puică!", "E o instituție publică.", "Hei, Ilică!", "Nu-mi place politica.",
        "Hei, pune muzică!", "Unde e puloverul?", "Hei, Petrică!", "O pisică mică.", "Hei, bunico!",
        "Trăiască republica!", "Hei, Viorica!", "Hei, Anghelică!", "Hei, ce faci?", "Hei, Paula!",
        "Hei, pui mic!", "E o pilulă mică.", "Hei, Polina!", "Hei, tăticule!", "Hei, mămico!",
        "Hai la bunica!", "Hei, pune lingura!", "Am o bulină mică.", "Hei, hai încoace!",
        "O pulpă de pui.", "Ei, pur și simplu.", "Hei, Costică!", "A venit poliția.", "Hei, fetițo!",
        "Hei, pune-l aici!", "Bulion cu mămăligă.", "Hei, pustiule!", "Ce mai faci, Rică?"]],
    "hey_fono": [(t, "en") for t in [
        "Hey, phone!", "Hey, Fiona!", "Hey, Jono!", "Hey, Bono!", "Hey Siri", "Hey Google", "Hey Jarvis",
        "Hello, photo.", "Hey, for now.", "Hey, funny!", "A phone call.", "Hey, fellow!", "Hey, Tono!",
        "Hey, follow me.", "A phonograph.", "Hey, Mono!", "Hey, Fido!", "Hey, photo!", "Hey, phony!",
        "Hey, no no.", "Okay, fine.", "Hey, phone home.", "Say fondue.", "Hey, Fauna!"]] + [(t, "ro") for t in [
        "Unde e telefonul?", "Hei, fonduri!", "O fotografie veche.", "Hei, fotoliul!", "Dă-mi microfonul.",
        "Hei, Fănel!", "Hei, fă-o!", "Am fost la fonotecă."]],
}
OPENROUTER_MODELS = [
    "bytedance-seed/seed-tts-3-0", "deepgram/flux-tts", "microsoft/mai-voice-2.1",
    "qwen/qwen-audio-3.1-tts-flash", "mistralai/voxtral-mini-tts-3-0", "minimax/speech-2.8-hd",
    "assemblyai/assemblyai-tts-1-1", "speechify/simba-3.5", "x-ai/grok-voice-tts-1.0",
    "stepfun/stepaudio-3-tts", "qwen/qwen-audio-3.1-tts-plus",
]


def build_jobs(voices: dict) -> list[dict]:
    """One positive and one trap per phrase for every voice; more takes where voices are few."""
    rnd = random.Random(20261216)
    jobs: list[dict] = []

    def add(provider, model, voice, native, takes=1, trap_share=1.0):
        for phrase, texts in POSITIVES.items():
            # "Hey Pulică" is Romanian whoever says it; "Hey Fono" takes the voice's own language.
            lang = "ro-RO" if phrase == "hey_pulica" else (native or "en-US")
            for take in range(takes):
                jobs.append({"provider": provider, "model": model, "voice": voice, "lang": lang,
                             "text": rnd.choice(texts), "label": phrase, "take": take})
                if rnd.random() < trap_share:
                    text, trap_lang = rnd.choice(TRAPS[phrase])
                    jobs.append({"provider": provider, "model": model, "voice": voice, "lang": trap_lang,
                                 "text": text, "label": "neg:" + phrase, "take": take})

    for v in voices["gemini"]:
        add("gemini", "gemini-3.8-flash-tts", v["id"], v.get("lang"))
    for v in voices["cartesia"]:
        add("cartesia", "sonic-3.6", v["id"], v.get("lang"))
    for v in voices["fish"]:
        add("fish", "s3-pro-free", v["id"], v.get("lang"), trap_share=0.5)
    for v in voices["elevenlabs"]:  # 21 voices, free credits: several takes, traps on some
        add("elevenlabs", "eleven_v4_turbo", v["id"], "en", takes=6, trap_share=0.6)
        for lang in ("de", "fr", "es", "it", "ro"):
            jobs.append({"provider": "elevenlabs", "model": "eleven_v4_turbo", "voice": v["id"], "lang": lang,
                         "text": rnd.choice(POSITIVES["hey_fono"]), "label": "hey_fono", "take": 10})
    for model in OPENROUTER_MODELS:
        ids = voices["openrouter"].get(model, [])
        for voice in ids:
            native = voice[:5] if model.startswith("microsoft/") else None
            takes = 3 if len(ids) < 10 or voice.startswith("ro-RO") or voice.endswith("_ro") else 1
            add("openrouter", model, voice, native, takes=takes)
    return jobs


def cmd_plan(args) -> None:
    voices = json.loads((SYNTH_DIR / "voices.json").read_text())
    jobs = build_jobs(voices)
    set_dir = SYNTH_DIR / args.set
    set_dir.mkdir(parents=True, exist_ok=True)
    (set_dir / "jobs.jsonl").write_text(
        "".join(json.dumps(j, ensure_ascii=False) + "\n" for j in jobs), encoding="utf-8")
    counts: dict[tuple, int] = {}
    for j in jobs:
        key = (j["provider"], j["label"])
        counts[key] = counts.get(key, 0) + 1
    for key, n in sorted(counts.items()):
        print(f"{key[0]:11s} {key[1]:16s} {n}")
    print(f"{len(jobs)} jobs, about ${sum(estimate_cost(j, 1.2) for j in jobs):.2f} "
          f"({sum(len(j['text']) for j in jobs if j['provider'] == 'elevenlabs') // 2} ElevenLabs credits)")


def cmd_voices(_args) -> None:
    voices = fetch_voices(keys())
    SYNTH_DIR.mkdir(parents=True, exist_ok=True)
    (SYNTH_DIR / "voices.json").write_text(json.dumps(voices, ensure_ascii=False, indent=1))
    for name, v in voices.items():
        if isinstance(v, dict):
            print(name, {m: len(x) for m, x in v.items()})
        else:
            langs: dict[str, int] = {}
            for x in v:
                langs[x.get("lang") or "?"] = langs.get(x.get("lang") or "?", 0) + 1
            print(name, len(v), dict(sorted(langs.items(), key=lambda kv: -kv[1])[:10]))


def cmd_run(args) -> None:
    set_dir = SYNTH_DIR / args.set
    jobs = [json.loads(line) for line in (set_dir / "jobs.jsonl").read_text(encoding="utf-8").splitlines()]
    if args.only:
        jobs = [j for j in jobs if j["provider"] in args.only.split(",")]
    Run(set_dir, args.budget).run(jobs)


def cmd_stats(args) -> None:
    set_dir = SYNTH_DIR / args.set
    rows: dict[tuple, list] = {}
    for line in (set_dir / "manifest.jsonl").read_text(encoding="utf-8").splitlines():
        e = json.loads(line)
        if (set_dir / e["file"]).exists():
            rows.setdefault((e["provider"], e["model"], e["label"]), []).append(e)
    for key, es in sorted(rows.items()):
        secs = sorted(e["seconds"] for e in es)
        print(f"{key[0]:11s} {key[1]:34s} {key[2]:16s} n={len(es):5d} voices={len({e['voice'] for e in es}):4d} "
              f"dur med {secs[len(secs) // 2]:.2f} [{secs[0]:.2f}..{secs[-1]:.2f}] "
              f"took {sum(e['took'] for e in es) / len(es):.1f}s usd {sum(e['usd'] for e in es):.3f}")
    if (SYNTH_DIR / "ledger.json").exists():
        print("ledger:", (SYNTH_DIR / "ledger.json").read_text().replace("\n", ""))


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("voices").set_defaults(fn=cmd_voices)
    pl = sub.add_parser("plan")
    pl.add_argument("--set", required=True)
    pl.set_defaults(fn=cmd_plan)
    r = sub.add_parser("run")
    r.add_argument("--set", required=True)
    r.add_argument("--budget", type=float, default=15.0, help="stop when the ledger total reaches this (USD)")
    r.add_argument("--only", help="comma-separated providers")
    r.set_defaults(fn=cmd_run)
    s = sub.add_parser("stats")
    s.add_argument("--set", required=True)
    s.set_defaults(fn=cmd_stats)
    args = p.parse_args()
    args.fn(args)
    return 0


if __name__ == "__main__":
    sys.exit(main())
