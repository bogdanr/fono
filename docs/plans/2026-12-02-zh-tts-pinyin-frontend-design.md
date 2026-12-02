# Chinese local TTS: the pinyin front end — design

Status: **proposed**, 2026-12-02. Supersedes the local note in
`dev/docs/zh-tts-pinyin-frontend-pending.md` (that directory is gitignored).
Phase 1 is the local Piper path; phase 2 is a quality tier and gets its own
plan.

## Intent and why

Assistant-mode replies in Chinese are silent on the local TTS backend. Piper's
Chinese voice is trained on **pinyin**, but Fono's Piper front end emits
espeak-ng **IPA** for every voice. None of the IPA codepoints exist in the
voice's phoneme map, so the model received near-empty input and produced noise.
Fono now recognises the vocabulary and refuses it. That refusal is correct but
leaves Chinese users with no local reply.

Cloud TTS already speaks Chinese (OpenAI `tts-1`, Gemini native, ElevenLabs v3,
Cartesia), but local-by-default is the product's premise, and an assistant that
can hear Chinese but not answer it is half-finished.

The goal: turn Han text into the syllables the model expects, reusing assets and
infrastructure that already exist, without growing the shipped binary.

## Evidence this design rests on

Reproduced on this host, 2026-12-02:

- `zh_CN-chaowen-medium.onnx.json` declares `"phoneme_type": "pinyin"` and an
  85-key map: initials (`b p m f … zh ch sh`), finals (`a ai an ang … iang iong
  ueng v ve van vn`), tone digits `1`–`5`, `Ø`, punctuation.
- A Python spike following `OHF-Voice/piper1-gpl`'s `phonemize_chinese.py`
  synthesised `你好，今天天气怎么样？我们去银行办理业务，然后回家吃晚饭。` and
  Fono's local `whisper-large-v3-turbo` transcribed it back verbatim, with
  `银行` read `yin2 hang2`. The spike loaded the **catalogued
  `zh_CN-chaowen-medium.ort`** (the converted flatbuffer, not upstream
  `.onnx`) under `onnxruntime` 1.24.2 — the same ABI the binary links. It did
  **not** run under the statically linked minimal build, so loading + inference
  on the shipped runtime is a plan step, not an assumption.
- Three tokenizer details are load-bearing: a zero-initial syllable must emit
  `Ø` (id 3); PAD goes **once per group**, after the tone digit or punctuation,
  not after every phoneme; `y`/`w` count as initials (`wen2 → w + en`,
  `yue4 → y + ue`). Also `ü → v`, `uen → un`, `iou → iu`, `uei → ui`.
- A pruned pinyin table (see below) with greedy longest-match reproduces
  pypinyin's readings exactly on polyphone-heavy sentences (`银行`, `长得`,
  `重新`, `长城`), so jieba and g2pW are not needed.
- Among Piper's Chinese voices only `chaowen` is licence-clean: dataset CC0.
  `huayan`'s dataset licence is Unknown and `xiao_ya`'s is non-commercial.

## Goals

- Han text → initial + final + tone-digit token sequence for the pinyin voice.
- Mixed text: CJK punctuation, ASCII punctuation, Latin runs, and digits behave
  predictably instead of being dropped or misread.
- Polyphones resolved from a compact phrase table, not by a model.
- Chinese assistant replies stream sentence by sentence, like English, instead
  of arriving as one utterance at stream end.
- A default config whose languages Supertonic cannot speak falls back to the
  catalog engine, so `languages = ["zh"]` works without pinning a voice engine.
- No new Cargo dependency. The table is downloaded, never embedded.
- Unit tests run offline from a small injected table.

## Non-goals

- Tone sandhi, erhua and numerals above 亿 refinement — phase 2 with the
  Kokoro model, unless the phase-1 numbers reader covers them cheaply. The
  verified Piper round-trip did not need sandhi.
- g2pW or any neural polyphone disambiguation.
- Adding a female Piper Chinese voice (no licence-clean candidate).
- Kokoro Chinese voices (phase 2).

## Anti-goals

- Embedding the table in the binary (blows the size gate).
- Shipping `huayan` or `xiao_ya` (unlicensed / non-commercial).
- Emitting a literal digit into the tone-token space (id 38 etc.) — actively
  wrong audio, not merely degraded.

## Constraints

- **Size gate.** The CPU ship artefact budget in this fork is 28 MiB
  (29,360,128 B, ADR 0022). It measured 26,471,712 B before this work, so the
  code addition fits; the pinyin table is the part that cannot be embedded. The
  gate is `./tests/check.sh --size-budget`.
- **No new dependency.** `zstd` is not in the binary graph and `flate2` is not
  linked by `fono`, so the asset is uncompressed.
- **Licences.** pypinyin and its data (`pinyin-data`, `phrase-pinyin-data`) are
  MIT; `chaowen` is CC0; both are GPL-3.0-compatible.
- **ABI.** The table is engine-independent data; it must not encode Piper ids.

## Approaches considered

1. **g2pW ONNX** (what Piper 1.5 itself uses). Accurate polyphones, but a
   BERT-sized second model and another inference graph. Rejected: the phrase
   table reaches the same result at ~330 KB of data and no new runtime.
2. **Embed a pinyin crate.** Rejected: the data alone exceeds the 54,832 B
   headroom.
3. **Downloaded table + Rust tokenizer.** Chosen: matches the existing espeak
   dictionary and voice-asset pattern, keeps the binary flat, and was verified
   end to end.

## Asset

Generator: `scripts/gen-pinyin-table.py` (Python 3, pypinyin ≥ 0.55 with the
MIT data packages). It writes one file, `zh_pinyin.bin`, and prints the catalog
JSON entry to paste into `crates/fono-tts/voices/catalog.json`.

Content:

- syllable table: the 1,439 distinct tone-marked syllables in TONE3 form
  (`yi1`, `hang2`, `de5`), so both engines can derive initials/finals later.
- single table: 26,703 CJK characters (U+3400–U+9FFF) → default reading.
- phrase table: 8,756 phrases → per-character readings. A phrase is kept only
  when its pypinyin reading differs from concatenating the single-character
  defaults, which is what keeps the table small.

Binary layout v1 (little-endian, documented in the script header):

```
magic "FZPY" | version u16 | syllable_count u16 | syllables (len u8, UTF-8)
single_count u32 | single_count × (codepoint u32, syllable_index u16)
phrase_count u32 | phrase_count × (len u8, codepoints u32×len, indices u16×len)
```

Measured size: syllable table ~18 KB, single table ~160 KB, phrase table
~173 KB, total **~334 KB**. Hosted on the `fono-voice` mirror under its own
release tag (`pinyin-1`), because it is engine-independent data like the espeak
dictionaries. The catalog gains:

```json
"pinyin": { "release_tag": "pinyin-1", "file": "zh_pinyin.bin",
            "sha256": "…", "size": 334000 }
```

A version bump is a new tag plus a new SHA; cached copies are hash-verified.

Provenance: the table is a derived work of MIT data, so the MIT notice must
travel with it. Record the asset in `../fono-voice/manifest.json` (upstream
URL, SHA-256, licence) exactly as ADR 0033 does for voices and dictionaries, and
put the notice beside the `pinyin-1` release. The generator header pins the
exact versions it was built with (`pypinyin`, `pinyin-data`,
`phrase-pinyin-data`), not a `>=` range, so the asset can be regenerated and
attributed precisely.

## Fetch path

- `voices::ensure_pinyin(voices_dir, base_url)` mirrors `ensure_dict`: download
  to `voices_dir/zh_pinyin.bin`, verify the SHA-256, skip when cached.
- `ensure_voice` reads the downloaded sidecar's `phoneme_type`; when it is
  `pinyin`, fetch the table and **skip** the espeak `<lang>_dict` (a pinyin
  voice never calls espeak, so the 1.5 MB `cmn_dict` is dead weight).
- A missing table surfaces as the usual actionable "assets not downloaded"
  error, not a silent empty reply.

## Runtime

New module `crates/fono-tts/src/pinyin.rs`:

- `PinyinTable::load(path) -> Result<PinyinTable>` parses the asset into a
  `HashMap<char, u16>`, a `HashMap<Box<str>, Vec<u16>>` for phrases, and the
  syllable strings. Loaded once per process by the voice router.
- `PinyinTable::readings(text) -> Vec<Reading>`:
  - Han runs: greedy longest match over the phrase map (bounded by the longest
    phrase), falling back to the single-character default; unknown characters
    are skipped with one warning.
  - digits: handed to the number reader first.
  - Latin runs: lowercased ASCII letters pass through as their own tokens (the
    model's map contains `a`–`z` as initials), so `OK` becomes `o k`.
  - CJK/ASCII punctuation that exists in the sidecar's map is emitted as itself.
- `reading_tokens(reading) -> (initial, final, tone)` splits the TONE3 syllable
  against the 24-initial list (`zh ch sh` first), normalises `ü→v`, `uen→un`,
  `iou→iu`, `uei→ui`, and returns `Ø` for an empty initial.
- `number_reader` (`an2cn` subset): integers read as quantities with
  十/百/千/万/亿 (`2026` → 两千零二十六, `105` → 一百零五, `15` → 十五),
  decimals with 点, `百分之` for `%` (with full-width digits and `％` accepted
  too), negative `负` only when the minus starts a word (so `3-5天` is a range,
  not "three minus five"). A four-digit run
  immediately followed by `年` is read digit by digit (`2026年` → 二零二六年),
  matching how Chinese reads years. Times, ordinals and `°C` stay on the TODO
  list that upstream also carries.

Integration:

- `PiperConfig` gains `phoneme_type: Option<String>`; `PiperConfig::is_pinyin()`
  prefers the declared field and falls back to the current heuristic.
  `PiperVoice` holds `Option<Arc<PinyinTable>>`; `PiperVoice::new` takes it as a
  third argument, and `local_router::load_engine` loads it for pinyin voices.
- `PiperVoice::text_to_ids`: pinyin → tokens → ids; non-pinyin → the existing
  espeak IPA path unchanged.
- `PiperConfig::pinyin_ids(tokens)` maps each token string (multi-character
  tokens like `ang` and `zh` are single map keys) and appends PAD only after a
  tone digit, punctuation or space, then EOS.

### Framing (decided)

- **BOS first, no PAD after it.** Unlike the IPA path (BOS + PAD), the pinyin
  sequence is `BOS`, then groups, then `EOS`. This is `piper1-gpl`'s
  `phonemes_to_ids` and what the verified spike ran.
- **A group is one syllable**: `initial`, `final`, `tone`, then PAD. Punctuation
  and spaces are their own group-end and also get one PAD.
- **Latin runs follow upstream**: letters are mapped one by one and are *not*
  group-ends, so `OK，` emits `o k` + `，` + PAD. No per-letter PAD.
- **The `ü` class keeps pypinyin's spelling.** pypinyin TONE3 already matches the
  model's orthography: `居 ju1 → j + u`, `去 qu4 → q + u`, `学 xue2 → x + ue`,
  `鱼 yu2 → y + u`, `月 yue4 → y + ue`, `军 jun1 → j + un`. Do **not** rewrite
  `u → v` after `j q x y`. Only the `lü`/`nü` class reaches the map as `v`,
  `ve`, `van`, `vn` (`绿 lv4 → l + v`). Applied naively, "normalise `ü`" would
  give `j + v` for 居, a key the model never saw in that position.
- **Golden sequences** for the tests (tokens, before id mapping):

  | text | tokens |
  |---|---|
  | 你好 | n i 3 h ao 3 |
  | 爱 | Ø ai 4 |
  | 文 | w en 2 |
  | 月 | y ue 4 |
  | 六 | l iu 4 |
  | OK | o k |

  The PAD placement is asserted separately against the fixture map, because it
  is the detail that silently produces bad audio.

### Streaming (in scope)

`crates/fono-tts/src/sentence_split.rs` only treats ASCII `.`, `!`, `?` followed
by whitespace as a boundary. Chinese replies end sentences with full-width
`。！？` and no space, so today a Chinese reply is buffered whole and synthesised
in one inference — audible, but non-streaming, unlike English. Phase 1 extends
the boundary set with `。！？` (and their ASCII forms without a following space
when the preceding run is CJK), and counts a CJK character toward
`MIN_EMIT_CHARS` the same way the polish word count already does. Small change,
different module, its own tests.

## Failure behaviour

- Table missing or malformed → the error names the asset and suggests
  `fono models` / re-download; the utterance is skipped, not spoken as noise.
- A syllable or token absent from the voice's map → warn once per process and
  skip that syllable; never emit a partial syllable as tone digits.
- Keep the current refusal as the fallback only when the table cannot load, so a
  bilingual config's other languages still work.

## Tests

- Tokenizer: `你好` → `Ø?`-free `n i 3 h ao 3` with PAD only after tones.
- Zero initial: `爱` → `Ø ai 4`.
- `y`/`w` initials: `文` → `w en 2`, `月` → `y ue 4`.
- Final normalisation: `六` → `l iu 4`, `滚` → `g un 3`.
- Numbers: `2026` → 两千零二十六, `2026年` → 二零二六年, `15` → 十五,
  `105` → 一百零五, `3.5` → 三点五, `70%` → 百分之七十.
- Polyphones from an injected table: `银行` → `yin2 hang2`, `长城` → `chang2
  cheng2`, `长得` → `zhang3 de5`.
- Asset parser: a tiny fixture binary with two syllables, one character and one
  phrase.
- `phoneme_type` detection, and the heuristic still flags the real chaowen map.
- Sentence split: `今天天气很好。我们出门吧。` emits two sentences; an ASCII
  `Hello. World.` still splits as before; a short CJK sentence below the
  threshold is held until flush.
- Existing IPA and English-split tests must stay green.

## Documentation

- `docs/providers.md`: replace "use a cloud TTS backend for Chinese until a
  pinyin front end ships" with the new behaviour and the downloaded table.
- `docs/troubleshooting.md`: update "Local Chinese voice refuses to speak".
- ADR 0044 records the front-end + downloaded-table decision when the work
  lands, matching ADR 0033's asset policy.

## Default engine policy (decided by the author, 2026-12-02)

The default `[tts.local].engine` is **Supertonic**, whose 31-language allowlist
has no `zh`. Without a change, a user with `languages = ["zh"]` and no engine pin
still errors after phase 1. The decision is **automatic fallback**, not
docs-only:

- The *default* policy becomes language-aware: Supertonic when every configured
  language is in its allowlist, otherwise the catalog engine (`auto`: Kokoro for
  English, Piper for the rest).
- Pins to `piper`, `kokoro` and `auto` are explicit and honoured exactly as
  today. `supertonic` is **not** distinguishable from "unset" — the field is
  skipped when serialising that variant, so an explicit
  `engine = "supertonic"` parses to the same value as no field at all. The
  fallback therefore applies whenever the resolved engine is Supertonic; it
  cannot honour "explicit Supertonic" differently from the default.
- Applies to every language Supertonic cannot speak (`zh`, `ja`, `cy`, …), not
  just Chinese. Where the catalog has no voice either, the existing error stays.
- Touches `factory.rs` and its tests. No new config key.

## Acceptance

0. The catalogued `.ort` loads and synthesises under the shipped minimal runtime
   (a load + one-inference test), before any front-end work counts.
1. Default config (no `engine`, `languages = ["zh"]`) speaks
   `你好，今天天气怎么样？` intelligibly; a whisper round-trip returns the sentence.
2. A mixed sentence (`这是2026年3月5日，温度25度，用OK表示。`) does not emit tone
   digits for the numbers and does not crash on Latin runs.
3. A two-sentence Chinese reply reaches playback sentence by sentence, not as one
   utterance at stream end.
4. Pins to `piper`, `kokoro` and `auto` behave exactly as today. `supertonic`
   parses identically whether written or omitted, so it cannot be treated as a
   hard pin; the language-aware fallback applies to both.
5. `cargo test` covers the tokenizer, number reader and splitter offline.
6. `./tests/check.sh --size-budget` passes.
7. A zh+en config still routes English to Kokoro and Chinese to Piper.

## Phase 2 (separate plan)

Kokoro `v1.1-zh` (Apache-2.0, 82 M, >100 h professional Chinese data, 103
voices) measured clearly better than Piper on the same round-trip test. It needs:
a per-model token vocabulary (Bopomofo `ㄅㄚ…` plus separate tone digits,
`n_token: 178`), the same pinyin table with a zhuyin encoder, and the tone
sandhi/erhua rules from misaki's v1.1 front end. Model download ~127 MB int8.
Ship it as a quality tier, not a replacement, once phase 1 is stable.

## What is left to the builder

- Exact `readings` API shape and whether the table lives behind `Arc` in the
  router (decided: yes).
- Whether the number reader is a submodule of `pinyin.rs` or its own file
  (decided: submodule, it has no other caller).
- The catalog entry's SHA once the script is run.
- Error text.
