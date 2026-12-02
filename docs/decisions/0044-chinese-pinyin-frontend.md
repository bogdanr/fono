# 0044 — Chinese local speech uses a downloaded pinyin front end

- Status: accepted
- Date: 2026-12-02
- Related: 0022 (binary size budget), 0032 (ONNX Runtime), 0033 (voice assets)

## Context

Piper's Chinese voice `zh_CN-chaowen-medium` is trained on **pinyin**, not
IPA: its `.onnx.json` declares `"phoneme_type": "pinyin"` and its phoneme map
holds initials (`b p m f … zh ch sh`), finals (`a ai an ang … iang iong ueng v
ve van vn`) and tone digits (`1`–`5`), plus `Ø`. Fono's Piper front end fed
every voice espeak-ng IPA, so every phoneme of a Chinese sentence was absent
from that map. The model received near-empty input and produced noise. Fono
guarded against it by refusing the voice at synthesis time.

Chinese dictation and the wake word already worked. The assistant could hear
Chinese but not answer it locally, which is the product's premise.

## Decision

**A pinyin front end backed by a downloaded table, not a model.**

1. `scripts/gen-pinyin-table.py` derives `zh_pinyin.bin` from pypinyin's
   MIT-licensed data: the TONE3 syllable list, single-character defaults for
   U+3400–U+9FFF, and the phrases whose reading differs from the concatenated
   single-character defaults (8,756 of 47,111). Pruning is what keeps the table
   at ~334 KB instead of megabytes.
2. The table is engine-independent: it stores syllables and tones, so one table
   serves the Piper encoder today and a Kokoro Chinese encoder later.
3. The table hosts on the `fono-voice` mirror under its own release tag and
   downloads on first use, verified by SHA-256 — the same asset policy as the
   espeak dictionaries (ADR 0033). It is never embedded: the CPU ship artefact
   measures 26,471,712 B (25.25 MiB) against the 28 MiB budget in ADR 0022, so
   the table's size, not the code, was the constraint that ruled embedding out.
4. The runtime splits each syllable into initial, final and tone, emits `Ø`
   for a zero initial, and pads **once per group** (after the tone or
   punctuation), not between every phoneme. `y`/`w` count as initials, `uen`,
   `iou` and `uei` fold onto `un`, `iu` and `ui`, and pypinyin's `ju`/`qu`/`xu`
   /`yu` spelling is kept as-is rather than rewritten to `v`.
5. Digits are read as Chinese numbers before lookup, because the tone digits
   `1`–`5` are model tokens: a literal `3` would be spoken as a tone marker.
   A four-digit year is read digit by digit (`二零二六`); other integers are
   quantities (`两千零二十六`).
6. Polyphones come from the pruned phrase table with greedy longest match. No
   jieba and no g2pW.
7. Chinese sentences end with a full-width `。！？` and no trailing space, so the
   streaming splitter now treats those as boundaries (and an ASCII period
   followed directly by a CJK character) with a 4-character minimum instead of
   the 24-character English threshold.
8. When `general.languages` contains a language Supertonic cannot speak, the
   default local engine falls back to the voice catalog (`auto`) instead of
   erroring. `supertonic` is the serialised default and is indistinguishable
   from an unset field, so the fallback applies to both; pins to `piper`,
   `kokoro` and `auto` are honoured exactly as before.

## Alternatives rejected

- **g2pW ONNX** (what Piper 1.5 itself uses). Accurate polyphones, but a
  BERT-sized second model and inference graph. The phrase table reproduced the
  reference sentence and the polyphone-heavy checks without it.
- **Embedding a pinyin crate.** Its data alone exceeds the binary's headroom.
- **Other engines.** MeloTTS needs a Chinese BERT; Matcha/VITS models bring a
  new architecture and their own pinyin lexicon; IndexTTS2, CosyVoice, F5-TTS
  and friends are 0.3–1 B parameters and not CPU real-time. Piper `chaowen` is
  already in the catalog.
- **`huayan` and `xiao_ya`.** `huayan`'s dataset licence is unknown and
  `xiao_ya`'s is non-commercial, so neither can ship. `chaowen`'s dataset is
  CC0 and is the only licence-clean Piper Chinese voice.

## Consequences

- Local Chinese replies work with no engine pin and no new model download for a
  user who already has the Chinese voice.
- Polyphone coverage is bounded by the phrase list; uncommon words fall back to
  the most common single-character reading.
- Latin runs are spoken as pinyin initials (`OK` → `o k`), which is
  approximate; it never crashes or drops the surrounding Chinese.
- Tone sandhi and erhua are not applied. The verified round trip did not need
  them; they move to the Kokoro tier.
- Kokoro's Chinese model (`v1.1-zh`, Apache-2.0, >100 h of professional
  Chinese data) measured clearly better on the same round trip. It is a
  quality tier for a later plan: it needs a per-model Bopomofo vocabulary and
  the sandhi/erhua rules, and it is not a replacement.
