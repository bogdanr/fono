#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Guided recorder for real wake-word takes ("Hey Fono", "Hey Pulică").

One person at a time sits a short session. The script shows what to say,
says the instruction aloud (through `fono speak`), beeps, records, checks the
take and lets you keep or repeat it. A session can be stopped at any time and
continued later: takes already on disk are skipped.

    python3 scripts/wakeword_record.py                 # asks who is recording
    python3 scripts/wakeword_record.py --name ana --role child
    python3 scripts/wakeword_record.py --name bogdan --review
    python3 scripts/wakeword_record.py --list

Everything stays on this machine. Takes are written as 16 kHz mono WAV under
calibration/wakeword/recordings/<mic>/<name>/ (git-ignored) with one line per
take in takes.jsonl. Only the instruction texts go to the configured TTS
backend; no recorded audio leaves the computer.

Needs only the Python standard library, PipeWire's `pw-record` / `pw-play`,
and (for spoken instructions) a working `fono`. The user-facing text is
Romanian because the speakers are.
"""
import argparse
import array
import hashlib
import json
import math
import os
import select
import shlex
import shutil
import subprocess
import sys
import termios
import threading
import time
import tty
import wave
from dataclasses import dataclass, field
from pathlib import Path

RATE = 16000
FRAME = 480  # 30 ms
REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUT = REPO_ROOT / "calibration" / "wakeword" / "recordings"

PHRASES = {"hey_pulica": "Hey Pulică", "hey_fono": "Hey Fono"}

# style id -> (on-screen label, spoken instruction, is a quiet style)
STYLES = {
    "normal": ("normal, cum vorbești de obicei", "Spune normal, cum vorbești de obicei.", False),
    "repede": ("REPEDE", "Acum repede.", False),
    "rar": ("RAR, fără grabă", "Acum rar, fără grabă.", False),
    "incet": ("ÎNCET, cu voce joasă", "Acum încet, cu voce joasă.", True),
    "soptit": ("în ȘOAPTĂ", "Acum în șoaptă.", True),
    "tare": ("TARE, ca și cum l-ai striga din altă cameră", "Acum tare, ca și cum l-ai striga din altă cameră.", False),
    "vesel": ("VESEL", "Acum vesel.", False),
    "obosit": ("OBOSIT, somnoros", "Acum obosit, somnoros.", True),
    "intrebator": ("ca o ÎNTREBARE", "Acum ca o întrebare.", False),
}

# block id -> (title, what to do, spoken instruction, hands-free)
BLOCKS = {
    "aproape": (
        "LA LAPTOP",
        "Stai în fața laptopului, la un braț distanță de el.",
        "Stai în fața laptopului, la un braț distanță.",
        False,
    ),
    "2m": (
        "LA DOI METRI",
        "Mergi la vreo doi metri de laptop, cu fața spre el.\n"
        "  De aici nu mai apeși nimic: asculți vocea și vorbești după bip.",
        "Acum mergi la doi metri de laptop. De acolo nu mai apeși nimic. "
        "Ascultă ce îți spun și vorbește după fiecare bip.",
        True,
    ),
    "departe": (
        "DEPARTE",
        "Mergi în celălalt capăt al camerei sau în ușă, la patru-cinci metri.\n"
        "  Nici de aici nu apeși nimic: asculți vocea și vorbești după bip.",
        "Acum mergi în celălalt capăt al camerei. Ascultă ce îți spun și vorbește după fiecare bip.",
        True,
    ),
}

# role -> [(block, [(style, takes), ...]), ...]   (per phrase)
PLANS = {
    # 20 takes per phrase; with two phrases, 8 traps and 2 free items: 50.
    "adult": [
        ("aproape", [("normal", 4), ("repede", 2), ("rar", 2), ("incet", 2), ("soptit", 1),
                     ("tare", 2), ("vesel", 1), ("intrebator", 1)]),
        ("2m", [("normal", 2), ("tare", 1)]),
        ("departe", [("normal", 1), ("tare", 1)]),
    ],
    # 20 takes in all, one phrase, no extras.
    "child": [
        ("aproape", [("normal", 4), ("repede", 2), ("rar", 2), ("incet", 2), ("soptit", 2),
                     ("tare", 2), ("vesel", 2)]),
        ("2m", [("normal", 2), ("tare", 2)]),
    ],
}

# Sentences that sound close to a wake phrase but must NOT wake it.
TRAPS = {
    "hey_pulica": ["Pulică", "Hei, puică!", "E o instituție publică.", "Hei, pune muzică!"],
    "hey_fono": ["Fono", "Unde e telefonul?", "Hey, Fiona!", "Hei, fonduri!"],
}
FREE_SPEECH = [
    ("numara", "Numără rar de la unu la zece.", "Numără rar, de la unu la zece."),
    ("povesteste", "Spune în două-trei propoziții ce ai mâncat azi.",
     "Spune în două sau trei propoziții ce ai mâncat azi."),
]

PROBLEMS = {  # verdict -> (on screen, spoken)
    "none": ("N-am auzit nimic.", "N-am auzit nimic. Mai o dată, după bip."),
    "early": ("Se auzea deja ceva când s-a terminat bipul.", "Am auzit ceva prea devreme. Așteaptă să se termine bipul, apoi vorbește."),
    "clip": ("Prea tare, sunetul s-a distorsionat.", "A fost prea tare. Mai o dată, puțin mai încet."),
    "short": ("Prea scurt.", "A fost prea scurt. Mai o dată."),
    "long": ("Prea lung. Spune doar fraza, o singură dată.", "A fost prea lung. Spune doar fraza, o singură dată."),
    "quiet": ("Prea încet, abia se aude.", "Abia te-am auzit. Mai o dată, puțin mai tare."),
}

BOLD, DIM, RED, GREEN, YELLOW, CYAN, RESET = (
    "\033[1m", "\033[2m", "\033[31m", "\033[32m", "\033[33m", "\033[36m", "\033[0m")


class Quit(Exception):
    """The operator asked to stop; progress is already on disk."""


# --- audio out ------------------------------------------------------------

PLAY_CMD = shlex.split(os.environ.get("WAKEWORD_PLAY_CMD", "pw-play"))
REC_CMD = shlex.split(os.environ.get(
    "WAKEWORD_REC_CMD", f"pw-record --rate {RATE} --channels 1 --format s16 --latency 20ms --raw"))


def play(path: Path) -> None:
    subprocess.run(PLAY_CMD + [str(path)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)


def write_wav(path: Path, pcm: array.array, rate: int = RATE) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    with wave.open(str(tmp), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(pcm.tobytes())
    tmp.replace(path)


def make_tone(path: Path, notes, volume: float = 0.25) -> None:
    """Write a short tone sequence [(hz, seconds), ...] with soft edges."""
    rate, pcm = 48000, array.array("h")
    for hz, secs in notes:
        n = int(rate * secs)
        for i in range(n):
            edge = min(1.0, i / 400, (n - i) / 400)
            pcm.append(int(32767 * volume * edge * math.sin(2 * math.pi * hz * i / rate)))
    write_wav(path, pcm, rate)


class Voice:
    """Spoken instructions through `fono speak`, cached as WAV files."""

    def __init__(self, cache: Path, enabled: bool, fono: str, voice: str | None):
        self.cache, self.fono, self.voice = cache, fono, voice
        self.enabled = enabled and shutil.which(fono) is not None
        cache.mkdir(parents=True, exist_ok=True)

    def _path(self, text: str) -> Path:
        key = hashlib.sha1(f"{self.voice}|{text}".encode()).hexdigest()[:16]
        return self.cache / f"{key}.wav"

    def ensure(self, text: str) -> Path | None:
        if not self.enabled:
            return None
        path = self._path(text)
        if path.exists() and path.stat().st_size > 1000:
            return path
        tmp = path.with_suffix(".part.wav")
        cmd = [self.fono, "-q", "speak", "--lang", "ro", "--out", str(tmp)]
        if self.voice:
            cmd += ["--voice", self.voice]
        try:
            subprocess.run(cmd + [text], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                           check=True, timeout=60)
            tmp.replace(path)
            return path
        except (subprocess.SubprocessError, OSError):
            tmp.unlink(missing_ok=True)
            return None

    def prepare(self, texts) -> None:
        todo = [t for t in dict.fromkeys(texts) if self.enabled and not self._path(t).exists()]
        failed = 0
        for i, text in enumerate(todo, 1):
            print(f"\r  Pregătesc instrucțiunile vocale… {i}/{len(todo)} ", end="", flush=True)
            if self.ensure(text) is None:
                failed += 1
                if failed >= 3:  # backend is down; don't make the user wait for every prompt
                    self.enabled = False
                    print(f"\n  {YELLOW}Vocea nu merge acum; continui doar cu textul de pe ecran.{RESET}")
                    return
        if todo:
            print()

    def say(self, text: str) -> None:
        path = self.ensure(text)
        if path:
            play(path)


# --- keyboard -------------------------------------------------------------

class Keys:
    """Single key presses without Enter; restores the terminal on exit."""

    def __enter__(self):
        self.fd = sys.stdin.fileno()
        self.saved = termios.tcgetattr(self.fd)
        tty.setcbreak(self.fd)
        return self

    def __exit__(self, *exc):
        termios.tcsetattr(self.fd, termios.TCSADRAIN, self.saved)

    def flush(self) -> None:
        termios.tcflush(self.fd, termios.TCIFLUSH)

    def get(self, timeout: float | None = None) -> str | None:
        ready, _, _ = select.select([self.fd], [], [], timeout)
        if not ready:
            return None
        data = os.read(self.fd, 16).decode(errors="ignore")
        if not data:
            raise Quit
        if data[0] in "\r\n ":
            return "enter"
        return "esc" if data[0] == "\x1b" else data[0].lower()

    def wait(self, allowed: str) -> str:
        """Block until one of `allowed` is pressed ('\\n' in allowed = Enter/Space)."""
        self.flush()
        while True:
            key = self.get()
            if key == "enter" and "\n" in allowed:
                return "enter"
            if key and key in allowed:
                return key


# --- capture --------------------------------------------------------------

class Recorder:
    """Raw 16 kHz mono capture from `pw-record`, drained by a thread."""

    def __init__(self, source: str | None):
        cmd = list(REC_CMD)
        if source and "WAKEWORD_REC_CMD" not in os.environ:
            cmd += ["--target", source]
        if "WAKEWORD_REC_CMD" not in os.environ:
            cmd.append("-")
        self.proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.buf = bytearray()
        self.lock = threading.Lock()
        self.thread = threading.Thread(target=self._drain, daemon=True)
        self.thread.start()

    def _drain(self) -> None:
        while True:
            chunk = self.proc.stdout.read1(4096)
            if not chunk:
                return
            with self.lock:
                self.buf += chunk

    def count(self) -> int:
        with self.lock:
            return len(self.buf) // 2

    def samples(self, start: int, end: int) -> array.array:
        with self.lock:
            raw = bytes(self.buf[start * 2:end * 2])
        return array.array("h", raw)

    def wait_for(self, n: int, timeout: float) -> bool:
        deadline = time.monotonic() + timeout
        while self.count() < n:
            if time.monotonic() > deadline or (self.proc.poll() is not None and not self.thread.is_alive()):
                return self.count() >= n
            time.sleep(0.01)
        return True

    def close(self) -> None:
        self.proc.terminate()
        try:
            self.proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            self.proc.kill()


def rms(samples) -> float:
    return math.sqrt(sum(x * x for x in samples) / len(samples)) if len(samples) else 0.0


@dataclass
class Take:
    status: str  # "ok" | "silence" | "early" | "toolong" | "nomic"
    pcm: array.array = field(default_factory=lambda: array.array("h"))
    speech_start: float = 0.0  # seconds into pcm
    speech_end: float = 0.0
    snr_db: float = 0.0
    peak: int = 0
    noise_rms: float = 0.0

    @property
    def duration(self) -> float:
        return self.speech_end - self.speech_start


class Mic:
    def __init__(self, source: str | None, sounds: dict):
        self.source, self.sounds = source, sounds
        self.noise = 80.0  # replaced by calibrate()

    def threshold(self) -> float:
        return max(self.noise * 2.5, self.noise + 120.0, 150.0)

    def room_tone(self, seconds: float) -> array.array | None:
        rec = Recorder(self.source)
        try:
            if not rec.wait_for(int((seconds + 0.3) * RATE), seconds + 4):
                return None
            return rec.samples(int(0.3 * RATE), rec.count())
        finally:
            rec.close()

    def calibrate(self, pcm: array.array) -> None:
        levels = sorted(rms(pcm[i:i + FRAME]) for i in range(0, len(pcm) - FRAME, FRAME))
        if levels:
            self.noise = max(20.0, levels[len(levels) // 2])

    def _after_beep(self, rec: Recorder, thr: float) -> int | None:
        """Play the beep and return the sample where the room is quiet again.

        `pw-play` returns before the speaker has finished, and the beep rings
        on in the room for a few hundred ms (measured on the laptop: the
        player returns 0.2 s in, the microphone hears the beep until 0.3 s
        and its tail until about 0.5 s). So the end of the beep is read from
        the microphone itself, not from the player. Returns None when the
        room never goes quiet, which means someone was already talking.
        """
        n0 = rec.count()
        play(self.sounds["go"])
        n1 = rec.count()
        if not rec.wait_for(n1 + int(0.3 * RATE), 2.0):
            return n1
        level = lambda i: rms(rec.samples(n0 + i * FRAME, n0 + (i + 1) * FRAME))  # noqa: E731
        heard = [level(i) for i in range((rec.count() - n0) // FRAME)]
        peak = max(heard)
        if peak > 4 * thr:  # the beep is audible in the microphone
            beep_end = max(i for i, v in enumerate(heard) if v >= 0.25 * peak) + 1
        else:  # headphones, or speakers turned down
            beep_end = (n1 - n0) // FRAME + 5
        quiet = 0
        for i in range(beep_end + 2, beep_end + 30):
            if not rec.wait_for(n0 + (i + 1) * FRAME, 2.0):
                break
            quiet = quiet + 1 if level(i) < thr else 0
            if quiet >= 3:
                return n0 + (i - 2) * FRAME
        return None

    def capture(self, max_speech: float, hang: float = 0.7, wait: float = 5.0) -> Take:
        """Beep, then record one utterance and stop once the speaker goes quiet."""
        rec = Recorder(self.source)
        try:
            if not rec.wait_for(int(0.25 * RATE), 4.0):
                return Take("nomic")
            thr = self.threshold()
            origin = self._after_beep(rec, thr)
            if origin is None:
                return Take("early", noise_rms=self.noise)
            levels: list[float] = []
            first = last = None  # first / last voiced frame index
            run = 0
            status = "ok"
            while True:
                idx = len(levels)
                if not rec.wait_for(origin + (idx + 1) * FRAME, 2.0):
                    return Take("nomic")
                level = rms(rec.samples(origin + idx * FRAME, origin + (idx + 1) * FRAME))
                levels.append(level)
                voiced = level >= thr
                run = run + 1 if voiced else 0
                if first is None:
                    if run >= 3:
                        first, last = idx - 2, idx
                    elif idx * FRAME / RATE > wait:
                        return Take("silence", noise_rms=self.noise)
                    continue
                if voiced:
                    last = idx
                if (idx - last) * FRAME / RATE >= hang:
                    break
                if (idx - first) * FRAME / RATE > max_speech + 1.0:
                    status = "toolong"
                    break
            pad = int(0.4 * RATE)
            start, end = first * FRAME, (last + 1) * FRAME
            cut0 = max(0, start - pad)
            cut1 = min(len(levels) * FRAME, end + pad)
            pcm = rec.samples(origin + cut0, origin + cut1)
        finally:
            rec.close()
        before = levels[:first]
        if len(before) >= 5:  # track slow changes in the room between takes
            quiet = sorted(before)[len(before) // 2]
            self.noise = max(20.0, 0.7 * self.noise + 0.3 * quiet)
        voiced_levels = [v for v in levels[first:last + 1] if v >= thr]
        speech = math.sqrt(sum(v * v for v in voiced_levels) / len(voiced_levels))
        return Take(
            status=status, pcm=pcm,
            speech_start=(start - cut0) / RATE, speech_end=(end - cut0) / RATE,
            snr_db=20 * math.log10(max(speech, 1.0) / max(self.noise, 1.0)),
            peak=max((abs(x) for x in pcm), default=0),
            noise_rms=self.noise,
        )


# --- the session ----------------------------------------------------------

@dataclass
class Item:
    key: str  # relative path without ".wav"; also the identity for resume
    kind: str  # "wake" | "trap" | "free"
    phrase_id: str
    text: str
    block: str
    style: str
    min_dur: float
    max_dur: float
    min_snr: float
    hands_free: bool


def build_plan(role: str, phrase_ids: list[str], traps: bool) -> list[Item]:
    items: list[Item] = []
    for n, (block, styles) in enumerate(PLANS[role]):
        hands_free = BLOCKS[block][3]
        for pid in phrase_ids:
            for style, takes in styles:
                quiet = STYLES[style][2] or block != "aproape"
                for i in range(1, takes + 1):
                    items.append(Item(f"{pid}/{block}-{style}-{i:02d}", "wake", pid, PHRASES[pid], block,
                                      style, 0.35, 3.0, 6.0 if quiet else 10.0, hands_free))
        if n == 0:  # extras are recorded once, sitting at the laptop
            if traps:
                for pid in phrase_ids:
                    for i, text in enumerate(TRAPS[pid], 1):
                        items.append(Item(f"traps/{pid}-{i:02d}", "trap", pid, text, block, "normal",
                                          0.25, 5.0, 8.0, False))
            for slug, text, _spoken in FREE_SPEECH if role == "adult" else []:
                items.append(Item(f"free/{slug}", "free", "", text, block, "normal", 2.0, 20.0, 8.0, False))
    return items


def judge(take: Take, item: Item) -> str | None:
    if take.status == "silence":
        return "none"
    if take.status == "early":
        return "early"
    if take.peak >= 32700:
        return "clip"
    if take.duration < item.min_dur:
        return "short"
    if take.status == "toolong" or take.duration > item.max_dur:
        return "long"
    if take.snr_db < item.min_snr:
        return "quiet"
    return None


class Session:
    def __init__(self, args, keys: Keys):
        self.args, self.keys = args, keys
        self.dir: Path = args.out_dir / args.mic / args.name
        self.dir.mkdir(parents=True, exist_ok=True)
        cache = args.out_dir / ".prompts"
        cache.mkdir(parents=True, exist_ok=True)
        self.sounds = {"go": cache / "go.wav", "ok": cache / "ok.wav", "bad": cache / "bad.wav"}
        if not self.sounds["go"].exists():
            make_tone(self.sounds["go"], [(880, 0.18)])
            make_tone(self.sounds["ok"], [(660, 0.08), (990, 0.10)], 0.12)
            make_tone(self.sounds["bad"], [(300, 0.25)], 0.2)
        self.voice = Voice(cache, not args.no_voice, args.fono, args.voice)
        self.mic = Mic(args.source, self.sounds)
        self.child = args.role == "child"

    # -- small helpers
    def path(self, item: Item) -> Path:
        return self.dir / f"{item.key}.wav"

    def screen(self, title: str, lines=()) -> None:
        print("\033[2J\033[H", end="")
        print(f"{BOLD}{CYAN}━━ {title} ━━{RESET}\n")
        for line in lines:
            print(f"  {line}")
        if lines:
            print()

    def trash(self, path: Path) -> None:
        if path.exists():
            bin_dir = self.dir / ".trash"
            bin_dir.mkdir(exist_ok=True)
            path.replace(bin_dir / f"{int(time.time())}-{path.parent.name}-{path.name}")

    def save(self, item: Item, take: Take, verdict: str | None) -> None:
        write_wav(self.path(item), take.pcm)
        entry = {
            "file": f"{item.key}.wav", "speaker": self.args.name, "role": self.args.role,
            "mic": self.args.mic, "source": self.args.source or "default", "kind": item.kind,
            "phrase_id": item.phrase_id, "text": item.text, "block": item.block, "style": item.style,
            "speech_start": round(take.speech_start, 3), "speech_end": round(take.speech_end, 3),
            "snr_db": round(take.snr_db, 1), "peak": take.peak, "noise_rms": round(take.noise_rms, 1),
            "kept_despite": verdict, "time": time.strftime("%Y-%m-%dT%H:%M:%S"),
        }
        with open(self.dir / "takes.jsonl", "a", encoding="utf-8") as f:
            f.write(json.dumps(entry, ensure_ascii=False) + "\n")

    def all_texts(self, items: list[Item]) -> list[str]:
        texts = [v[1] for v in STYLES.values()] + [v[2] for v in BLOCKS.values()]
        texts += [v[1] for v in PROBLEMS.values()] + [s for _, _, s in FREE_SPEECH]
        texts += [self.phrase_intro(p) for p in PHRASES.values()] + [
            self.practice_intro(PHRASES[self.args.phrases[0]]), "Se aude bine. Începem.",
            "Acum citește cu voce tare propoziția de pe ecran, după bip.",
            "Trecem mai departe.", "Gata, vino înapoi la laptop.", "Începem.",
            "Gata! Ai terminat. Mulțumesc!", "Liniște câteva secunde, te rog. Măsor zgomotul din cameră.",
        ]
        return texts

    @staticmethod
    def phrase_intro(text: str) -> str:
        return f"Acum fraza este: {text}. După fiecare bip, spune {text} o singură dată, apoi taci."

    def practice_intro(self, text: str) -> str:
        if self.child:
            return (f"Salut! O să ne jucăm puțin. Eu îți spun cum, tu aștepți bipul și spui: {text}. "
                    "Hai să încercăm o dată, de probă.")
        return f"Facem întâi o probă. După bip, spune: {text}."

    # -- one take
    def record(self, item: Item, n: int, total: int) -> str:
        """Record `item` until kept. Returns "kept", "skip" or "back"."""
        hands_free = (item.hands_free or self.args.auto) and not self.args.confirm
        fails = 0
        while True:
            self.card(item, n, total, hands_free)
            if hands_free:
                key = self.keys.get(0)
                if key == "p":
                    print(f"  {YELLOW}Pauză.{RESET} [Enter] continuă")
                    self.keys.wait("\n")
                elif key == "b":
                    return "back"
                elif key == "q":
                    raise Quit
            print(f"  {DIM}● ascult… vorbește după bip{RESET}", flush=True)
            take = self.mic.capture(item.max_dur, hang=1.6 if item.kind == "free" else 0.7)
            if take.status == "nomic":
                print(f"\n  {RED}Microfonul nu trimite sunet.{RESET} Verifică-l, apoi [Enter] reîncerc · [q] ies")
                if self.keys.wait("\nq") == "q":
                    raise Quit
                continue
            verdict = judge(take, item)
            if verdict is None:
                print(f"  {GREEN}✔ Bun{RESET} {DIM}({take.duration:.1f} s, {take.snr_db:.0f} dB peste zgomot){RESET}")
            else:
                print(f"  {RED}✘ {PROBLEMS[verdict][0]}{RESET}")

            if hands_free:
                if verdict is None:
                    self.save(item, take, None)
                    play(self.sounds["ok"])
                    time.sleep(0.5)
                    return "kept"
                fails += 1
                if fails >= 3:
                    self.voice.say("Trecem mai departe.")
                    return "skip"
                self.voice.say(PROBLEMS[verdict][1])
                continue

            if verdict is None:
                if self.args.playback:
                    play_take(take)
                print(f"\n  {BOLD}[Enter]{RESET} păstrez · {BOLD}[r]{RESET} repet · {BOLD}[a]{RESET} mai ascult"
                      f" · {BOLD}[b]{RESET} înapoi la cea dinainte · {BOLD}[q]{RESET} opresc")
                allowed = "\nrabq"
            else:
                play(self.sounds["bad"])
                self.voice.say(PROBLEMS[verdict][1])
                if self.args.playback and len(take.pcm):
                    play_take(take)
                extra = "" if verdict in ("none", "early") else f" · {BOLD}[k]{RESET} păstrez oricum · {BOLD}[a]{RESET} ascult"
                print(f"\n  {BOLD}[Enter]{RESET} repet{extra} · {BOLD}[s]{RESET} sar peste · {BOLD}[q]{RESET} opresc")
                allowed = "\nsq" if verdict in ("none", "early") else "\nkasq"
            while True:
                key = self.keys.wait(allowed)
                if key == "a":
                    play_take(take)
                    continue
                break
            if key == "q":
                raise Quit
            if key == "b":
                return "back"
            if key == "s":
                return "skip"
            if (key == "enter" and verdict is None) or key == "k":
                self.save(item, take, verdict)
                return "kept"
            # "r", or Enter after a failed take: go round again

    def card(self, item: Item, n: int, total: int, hands_free: bool) -> None:
        title = f"{self.args.name} · {BLOCKS[item.block][0]} · {n} din {total}"
        if item.kind == "wake":
            self.screen(title, [f"Spune:   {BOLD}{YELLOW}{item.text}{RESET}",
                                f"Cum:     {BOLD}{STYLES[item.style][0]}{RESET}"])
        elif item.kind == "trap":
            self.screen(title, [f"Citește: {BOLD}{YELLOW}{item.text}{RESET}",
                                f"{DIM}(o propoziție care seamănă, dar nu e fraza de trezire){RESET}"])
        else:
            self.screen(title, [f"{BOLD}{YELLOW}{item.text}{RESET}",
                                f"{DIM}(vorbește liber; mă opresc singur când taci){RESET}"])
        if hands_free:
            print(f"  {DIM}fără taste: [p] pauză · [b] înapoi · [q] opresc{RESET}\n")

    # -- the whole run
    def run(self) -> None:
        args = self.args
        items = build_plan(args.role, args.phrases, args.traps)
        todo = [it for it in items if not self.path(it).exists()]
        self.screen(f"Înregistrare: {args.name}", [
            f"Fraze: {', '.join(PHRASES[p] for p in args.phrases)}",
            f"De înregistrat: {len(todo)} din {len(items)} (cam {max(1, len(todo) * 7 // 60)} minute)",
            f"Fișierele rămân pe acest calculator, în {self.dir}",
        ])
        if not todo:
            print(f"  {GREEN}Totul e deja înregistrat.{RESET} Pentru verificare: --review\n")
            return
        self.voice.prepare(self.all_texts(todo))

        print(f"  {BOLD}Cum merge:{RESET}")
        print("   1. Pe ecran scrie ce spui și cum. Vocea îți spune același lucru.")
        print("   2. Aștepți BIPUL, spui fraza O SINGURĂ DATĂ, apoi taci.")
        print("   3. Dacă a ieșit bine apeși Enter. Dacă nu, apeși r și o mai spui o dată.")
        print("   Poți opri oricând cu q și continua altă dată de unde ai rămas.\n")
        print(f"  Oprește muzica și televizorul. {BOLD}[Enter]{RESET} încep · {BOLD}[q]{RESET} ies")
        if self.keys.wait("\nq") == "q":
            raise Quit

        self.screen("Liniște 3 secunde", ["Măsor zgomotul din cameră. Nu vorbi."])
        self.voice.say("Liniște câteva secunde, te rog. Măsor zgomotul din cameră.")
        time.sleep(0.4)
        tone = self.mic.room_tone(3.0)
        if tone is None:
            print(f"  {RED}Microfonul nu trimite sunet.{RESET} Verifică sursa (--source) și încearcă iar.")
            return
        self.mic.calibrate(tone)
        write_wav(self.dir / f"room/{time.strftime('%Y%m%d-%H%M%S')}.wav", tone)
        if self.mic.noise > 500:
            print(f"  {YELLOW}E zgomot în cameră (nivel {self.mic.noise:.0f}). Dacă se poate, fă liniște.{RESET}")
            print(f"  {BOLD}[Enter]{RESET} continui oricum · {BOLD}[q]{RESET} ies")
            if self.keys.wait("\nq") == "q":
                raise Quit

        self.practice(PHRASES[args.phrases[0]])

        kept = skipped = 0
        block = phrase = style = None
        i = 0
        while i < len(todo):
            item = todo[i]
            if item.block != block:
                self.enter_block(item.block, leaving_hands_free=block is not None and BLOCKS[block][3])
                block, phrase, style = item.block, None, None
            if item.kind == "wake" and item.phrase_id != phrase:
                phrase, style = item.phrase_id, None
                self.screen(f"Fraza: {item.text}", [f"După fiecare bip spui {BOLD}{item.text}{RESET}, o singură dată."])
                self.voice.say(self.phrase_intro(item.text))
            if item.kind == "wake" and item.style != style:
                style = item.style
                self.card(item, i + 1, len(todo), False)
                self.voice.say(STYLES[style][1])
            elif item.kind == "trap" and phrase != "trap":
                phrase = "trap"
                self.card(item, i + 1, len(todo), False)
                self.voice.say("Acum citește cu voce tare propoziția de pe ecran, după bip.")
            elif item.kind == "free":
                phrase = "free"
                self.card(item, i + 1, len(todo), False)
                self.voice.say(next(s for slug, _, s in FREE_SPEECH if item.key.endswith(slug)))
            result = self.record(item, i + 1, len(todo))
            if result == "back":
                if i > 0:
                    i -= 1
                    if self.path(todo[i]).exists():
                        self.trash(self.path(todo[i]))
                        kept -= 1
                    style = None  # say the instruction again
                continue
            kept += result == "kept"
            skipped += result == "skip"
            i += 1

        if block is not None and BLOCKS[block][3]:
            self.voice.say("Gata, vino înapoi la laptop.")
        self.voice.say("Gata! Ai terminat. Mulțumesc!")
        self.summary(kept, skipped)

    def practice(self, text: str) -> None:
        item = Item("_proba", "wake", "", text, "aproape", "normal", 0.35, 3.0, 8.0, False)
        spoken = False
        while True:
            self.screen("Probă (nu se păstrează)", [f"După bip, spune:   {BOLD}{YELLOW}{text}{RESET}"])
            if not spoken:
                self.voice.say(self.practice_intro(text))
                spoken = True
            print(f"  {DIM}● ascult… vorbește după bip{RESET}", flush=True)
            take = self.mic.capture(item.max_dur)
            verdict = judge(take, item)
            if take.status == "nomic" or verdict == "none":
                print(f"  {RED}✘ N-am auzit nimic.{RESET} Verifică microfonul. [Enter] mai încerc · [q] ies")
                if self.keys.wait("\nq") == "q":
                    raise Quit
                continue
            if verdict:
                print(f"  {RED}✘ {PROBLEMS[verdict][0]}{RESET}")
                self.voice.say(PROBLEMS[verdict][1])
            else:
                print(f"  {GREEN}✔ Bun.{RESET} Ascultă cum s-a auzit:")
            if len(take.pcm):
                play_take(take)
            print(f"\n  {BOLD}[Enter]{RESET} se aude bine, începem · {BOLD}[r]{RESET} mai fac o probă · {BOLD}[q]{RESET} ies")
            key = self.keys.wait("\nrq")
            if key == "q":
                raise Quit
            if key == "enter":
                return

    def enter_block(self, block: str, leaving_hands_free: bool) -> None:
        title, text, spoken, hands_free = BLOCKS[block]
        if leaving_hands_free:
            self.voice.say("Gata, vino înapoi la laptop.")
        self.screen(title, text.split("\n"))
        self.voice.say(spoken)
        if hands_free and not self.args.confirm:
            print(f"  {BOLD}[Enter]{RESET} și ai 8 secunde să ajungi acolo · {BOLD}[q]{RESET} opresc")
            if self.keys.wait("\nq") == "q":
                raise Quit
            for left in range(8, 0, -1):
                print(f"\r  Încep în {left} s… ", end="", flush=True)
                time.sleep(1)
            print()
            self.voice.say("Începem.")
        else:
            print(f"  {BOLD}[Enter]{RESET} sunt gata · {BOLD}[q]{RESET} opresc")
            if self.keys.wait("\nq") == "q":
                raise Quit

    def summary(self, kept: int, skipped: int) -> None:
        items = build_plan(self.args.role, self.args.phrases, self.args.traps)
        missing = sum(not self.path(it).exists() for it in items)
        self.screen(f"Gata, {self.args.name}!", [
            f"Păstrate acum: {kept}" + (f" · sărite: {skipped}" if skipped else ""),
            f"În total pe disc: {len(items) - missing} din {len(items)}",
        ])
        if missing:
            print(f"  Mai lipsesc {missing}. Rulează din nou aceeași comandă și le completezi.\n")

    # -- listen again to what is on disk
    def review(self) -> None:
        files = sorted(p for p in self.dir.rglob("*.wav") if ".trash" not in p.parts and "room" not in p.parts)
        texts = {}
        manifest = self.dir / "takes.jsonl"
        if manifest.exists():
            for line in manifest.read_text(encoding="utf-8").splitlines():
                entry = json.loads(line)
                texts[entry["file"]] = f'{entry["text"]}  {DIM}({entry["block"]}, {entry["style"]}){RESET}'
        removed = 0
        for n, path in enumerate(files, 1):
            rel = str(path.relative_to(self.dir))
            self.screen(f"Verificare: {self.args.name} · {n} din {len(files)}",
                        [f"{BOLD}{texts.get(rel, rel)}{RESET}", f"{DIM}{rel}{RESET}"])
            play(path)
            print(f"  {BOLD}[Enter]{RESET} e bună · {BOLD}[a]{RESET} mai ascult · "
                  f"{BOLD}[d]{RESET} o scot (o refaci la următoarea rulare) · {BOLD}[q]{RESET} opresc")
            while True:
                key = self.keys.wait("\nadq")
                if key != "a":
                    break
                play(path)
            if key == "q":
                break
            if key == "d":
                self.trash(path)
                removed += 1
        print(f"\n  Scoase: {removed}. " + ("Rulează fără --review ca să le refaci.\n" if removed else "\n"))


def play_take(take: Take) -> None:
    tmp = Path(f"/dev/shm/wakeword-take-{os.getpid()}.wav")
    try:
        write_wav(tmp, take.pcm)
        play(tmp)
    finally:
        tmp.unlink(missing_ok=True)


def list_progress(out_dir: Path) -> None:
    rows = []
    for manifest in sorted(out_dir.glob("*/*/takes.jsonl")):
        speaker_dir = manifest.parent
        wavs = [p for p in speaker_dir.rglob("*.wav") if ".trash" not in p.parts and "room" not in p.parts]
        per = {}
        for p in wavs:
            per[p.parent.name] = per.get(p.parent.name, 0) + 1
        rows.append((speaker_dir.parent.name, speaker_dir.name, per))
    if not rows:
        print(f"Nicio înregistrare în {out_dir}")
        return
    for mic, name, per in rows:
        detail = ", ".join(f"{k}: {v}" for k, v in sorted(per.items()))
        print(f"{name:12s} [{mic}]  {sum(per.values()):3d} înregistrări  ({detail})")


def ask(prompt: str, valid=None) -> str:
    while True:
        answer = input(prompt).strip().lower()
        if answer and (valid is None or answer in valid):
            return answer


def main() -> int:
    p = argparse.ArgumentParser(description="Înregistrare ghidată pentru cuvintele de trezire.")
    p.add_argument("--name", help="cine înregistrează (un nume scurt, fără spații)")
    p.add_argument("--role", choices=["adult", "child"], help="adult sau copil")
    p.add_argument("--phrases", help="fraze, separate prin virgulă: " + ", ".join(PHRASES)
                   + " (implicit: adult amândouă, copil doar hey_pulica)")
    p.add_argument("--mic", default="laptop", help="eticheta microfonului (implicit: laptop)")
    p.add_argument("--source", help="sursa PipeWire (nume sau serial); implicit cea a sistemului")
    p.add_argument("--out-dir", type=Path, default=DEFAULT_OUT)
    p.add_argument("--traps", action=argparse.BooleanOptionalAction, default=None,
                   help="propoziții-capcană care nu trebuie să trezească (implicit: doar adulți)")
    p.add_argument("--auto", action="store_true", help="fără confirmare: păstrează singur ce a ieșit bine")
    p.add_argument("--confirm", action="store_true", help="confirmare la fiecare, și la distanță")
    p.add_argument("--playback", action=argparse.BooleanOptionalAction, default=True,
                   help="redă fiecare înregistrare înainte de confirmare (implicit: da)")
    p.add_argument("--no-voice", action="store_true", help="fără instrucțiuni vocale")
    p.add_argument("--voice", help="vocea pentru instrucțiuni (ca la `fono speak --voice`)")
    p.add_argument("--fono", default="fono", help="binarul fono folosit pentru voce")
    p.add_argument("--review", action="store_true", help="ascultă din nou ce e înregistrat și scoate ce nu e bun")
    p.add_argument("--list", action="store_true", help="arată ce s-a înregistrat până acum")
    args = p.parse_args()

    if args.list:
        list_progress(args.out_dir)
        return 0
    if not sys.stdin.isatty():
        print("Rulează scriptul într-un terminal (are nevoie de tastatură).", file=sys.stderr)
        return 2
    for tool in {PLAY_CMD[0], REC_CMD[0]}:
        if shutil.which(tool) is None:
            print(f"Lipsește comanda `{tool}` (PipeWire).", file=sys.stderr)
            return 2

    if not args.name:
        args.name = ask("Cine înregistrează? (un nume scurt): ")
    args.name = "".join(c for c in args.name.lower() if c.isalnum() or c in "-_") or "anonim"
    if not args.review:
        if not args.role:
            args.role = "child" if ask("Adult sau copil? [a/c]: ", {"a", "c"}) == "c" else "adult"
        default = list(PHRASES) if args.role == "adult" else ["hey_pulica"]
        args.phrases = [s.strip() for s in args.phrases.split(",")] if args.phrases else default
        unknown = [s for s in args.phrases if s not in PHRASES]
        if unknown:
            print(f"Frază necunoscută: {', '.join(unknown)}. Alege din: {', '.join(PHRASES)}", file=sys.stderr)
            return 2
        if args.traps is None:
            args.traps = args.role == "adult"

    try:
        with Keys() as keys:
            session = Session(args, keys)
            if args.review:
                session.review()
            else:
                session.run()
    except (Quit, KeyboardInterrupt):
        print(f"\n\n  Oprit. Ce ai înregistrat e salvat; rulează din nou aceeași comandă ca să continui.\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
