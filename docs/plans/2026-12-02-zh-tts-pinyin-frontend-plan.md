# Chinese local TTS: pinyin front end — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make Fono's local Piper backend speak Chinese by turning Han text into the initial/final/tone-digit tokens `zh_CN-chaowen-medium` was trained on.

**Architecture:** A downloaded, engine-independent pinyin table (`zh_pinyin.bin`, ~334 KB) drives a new `pinyin` module that produces a reading per character (longest-match over a pruned polyphone phrase table). `PiperVoice` gains a pinyin branch that splits each syllable into `initial`, `final`, `tone`, maps them through the voice's own `.onnx.json`, and pads once per group. Chinese assistant replies also gain sentence splitting, and the default local engine falls back to the catalog when Supertonic cannot speak a configured language.

**Tech Stack:** Rust 2021, `ort` (shared ONNX Runtime), existing `fono-tts` modules, Python 3 + `pypinyin` only in the asset generator (never linked into the binary).

**Spec:** `docs/plans/2026-12-02-zh-tts-pinyin-frontend-design.md`

## Global Constraints

- **No new Cargo dependency.** The asset is uncompressed; no `zstd`/`flate2`/`pinyin` crate.
- **Binary size gate:** CPU ship artefact ≤ 25 MiB (26,214,400 B); current headroom is 54,832 B. Run `nice -n 10 ./tests/check.sh --size-budget` before any `git push`.
- **The table is never embedded.** It downloads from the `fono-voice` mirror and lives under `~/.cache/fono/models/voices/`.
- **Every Rust file starts with** `// SPDX-License-Identifier: GPL-3.0-only`.
- **All commits signed off** (`git commit -s`); no agent/assistant co-author trailer.
- **Run every cargo command under `nice -n 10`.**
- **Pre-commit gate per commit:** `nice -n 10 cargo fmt --all -- --check`, `nice -n 10 cargo clippy --workspace --all-targets -- -D warnings`, `nice -n 10 cargo test --workspace --tests --lib`.
- **Licences:** `pypinyin` (MIT, its wheel carries the MIT `pinyin-data`/`phrase-pinyin-data` revisions); `chaowen` dataset CC0. No other Piper Chinese voice ships.
- **Comments explain the code; cite `docs/decisions/`, never `docs/plans/`.**
- **Asset format version 1** is little-endian and documented in the generator header.

## Review Focus

These are the inputs the spec implies but no single task's happy-path test covers; each line has its test in the named task.

1. **A digit next to a unit** (`25度`, `70%`, `3月5日`) must be read as a number, never emitted as a tone token (ids 64–68 are tone digits). → Task 2.
2. **Zero-initial syllables** (`爱`, `二`, `安`) must emit `Ø`, or the model receives a bare final with no onset. → Task 1.
3. **Mixed Chinese/English/punctuation** (`用OK表示`) must not drop the Latin run or panic on unknown bytes. → Task 2.
4. **An unknown/rare Han character or emoji** must be skipped with one warning, not abort the utterance. → Task 2.
5. **A short Chinese reply** (`你好。`) must still stream, not wait for `flush`. → Task 5.
6. **A missing pinyin asset** must yield an actionable error while the user's other languages keep working. → Task 4.

---

### Task 1: Pinyin table format + syllable splitting

**Files:**
- Create: `crates/fono-tts/src/pinyin.rs`
- Modify: `crates/fono-tts/src/lib.rs:54-69` (add `#[cfg(feature = "tts-local")] pub mod pinyin;` beside `piper`)

**Interfaces:**
- Consumes: nothing.
- Produces:
  - `pub enum Reading { Syllable(String), Literal(String) }`
  - `pub struct PinyinTable` with `pub fn from_bytes(&[u8]) -> Result<Self>`, `pub fn load(&Path) -> Result<Self>`
  - `pub fn split_syllable(syllable: &str) -> Option<(String, String, u8)>`
  - `pub fn expand(readings: &[Reading]) -> Vec<String>`
  - `pub fn is_group_end(token: &str) -> bool`
  - Test-only helper `fn fixture_bytes(syllables: &[&str], singles: &[(char, u16)], phrases: &[(&str, &[u16])]) -> Vec<u8>` in `pinyin.rs`'s `#[cfg(test)] mod tests`.

- [ ] **Step 1: Write the failing tests**

In `crates/fono-tts/src/pinyin.rs` `#[cfg(test)] mod tests`, with this fixture helper (write it as given — later tasks reuse it):

```rust
fn fixture_bytes(syllables: &[&str], singles: &[(char, u16)], phrases: &[(&str, &[u16])]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(b"FZPY");
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&(syllables.len() as u16).to_le_bytes());
    for s in syllables {
        b.push(s.len() as u8);
        b.extend_from_slice(s.as_bytes());
    }
    b.extend_from_slice(&(singles.len() as u32).to_le_bytes());
    for (c, i) in singles {
        b.extend_from_slice(&(*c as u32).to_le_bytes());
        b.extend_from_slice(&i.to_le_bytes());
    }
    b.extend_from_slice(&(phrases.len() as u32).to_le_bytes());
    for (p, ids) in phrases {
        let cps: Vec<char> = p.chars().collect();
        b.push(cps.len() as u8);
        for c in &cps { b.extend_from_slice(&(*c as u32).to_le_bytes()); }
        for i in *ids { b.extend_from_slice(&i.to_le_bytes()); }
    }
    b
}

const SYLS: &[&str] = &[
    "ni3", "hao3", "ai4", "wen2", "yue4", "liu4", "gun3", "ju1", "qu4",
    "xue2", "yu2", "jun1", "lv4", "er4", "de5", "yin2", "hang2",
];

#[test]
fn parses_a_fixture_table() {
    let bytes = fixture_bytes(SYLS, &[('你', 0), ('好', 1)], &[("你好", &[0, 1])]);
    assert!(PinyinTable::from_bytes(&bytes).is_ok(), "fixture must parse");
}

#[test]
fn rejects_bad_magic_and_truncated_counts() {
    assert!(PinyinTable::from_bytes(b"XXXX").is_err());
    assert!(PinyinTable::from_bytes(b"FZPY\x01\x00").is_err());
}

#[test]
fn splits_initials_finals_and_tones() {
    assert_eq!(split_syllable("ni3"), Some(("n".into(), "i".into(), 3)));
    assert_eq!(split_syllable("ai4"), Some(("Ø".into(), "ai".into(), 4)));
    assert_eq!(split_syllable("wen2"), Some(("w".into(), "en".into(), 2)));
    assert_eq!(split_syllable("yue4"), Some(("y".into(), "ue".into(), 4)));
    assert_eq!(split_syllable("liu4"), Some(("l".into(), "iu".into(), 4)));
    assert_eq!(split_syllable("gun3"), Some(("g".into(), "un".into(), 3)));
    // ü class keeps pypinyin's orthography: only lü/nü reach the map as v.
    assert_eq!(split_syllable("ju1"), Some(("j".into(), "u".into(), 1)));
    assert_eq!(split_syllable("xue2"), Some(("x".into(), "ue".into(), 2)));
    assert_eq!(split_syllable("lv4"), Some(("l".into(), "v".into(), 4)));
    assert_eq!(split_syllable("er4"), Some(("Ø".into(), "er".into(), 4)));
    assert_eq!(split_syllable("nope"), None);
}

#[test]
fn expands_syllables_and_literals_into_tokens() {
    let rs = vec![Reading::Syllable("ni3".into()), Reading::Literal("，".into())];
    assert_eq!(expand(&rs), vec!["n", "i", "3", "，"]);
}

#[test]
fn group_end_is_tone_digit_punctuation_or_space() {
    for t in ["1", "5", "，", "。", "？", " ", "!"] { assert!(is_group_end(t), "{t}"); }
    for t in ["n", "ang", "Ø", "o"] { assert!(!is_group_end(t), "{t}"); }
}
```

`parses_a_fixture_table` and `reads` need `Reading: PartialEq`; derive it.

- [ ] **Step 2: Run to verify failure**

Run: `nice -n 10 cargo test -p fono-tts --features tts-local pinyin:: -- --nocapture`
Expected: FAIL — `cannot find module pinyin` / `PinyinTable` undefined.

- [ ] **Step 3: Implement the format and the splitter**

In `crates/fono-tts/src/pinyin.rs`:

- `Reading` derives `Debug, Clone, PartialEq, Eq`; `PinyinTable` derives `Debug`
  (it is held behind `Arc` inside the `Clone + Debug` `PiperVoice`).
- `PinyinTable { syllables: Vec<String>, single: HashMap<char, u16>, phrases: HashMap<String, Vec<u16>>, max_phrase_chars: usize }` — private fields.
- `from_bytes` reads the header exactly as `fixture_bytes` writes it, rejects a bad magic/version, checks each length against the remaining bytes, and returns `anyhow::Result`.
- `split_syllable`: last char must be `'1'..='5'` (the tone); the rest is the base. Match initials longest-first against `["zh","ch","sh","b","p","m","f","d","t","n","l","g","k","h","j","q","x","r","z","c","s","y","w"]`; the remainder is the final. Normalise only `uen→un`, `iou→iu`, `uei→ui`, and `ü→v` (pypinyin already emits `v`). An empty initial becomes `"Ø"`. Return `None` when there is no tone digit or the final is empty.
- `expand`: for `Reading::Syllable`, push the three split tokens (skip the syllable and `tracing::warn!` once if `split_syllable` fails); for `Literal`, push the string.
- `is_group_end`: true for `"1"..="5"` and for a token that is a single punctuation/space char from the set the model maps (`，。！？、：；—…, . ! ? : ;` and space).

- [ ] **Step 4: Run to verify it passes**

Run: `nice -n 10 cargo test -p fono-tts --features tts-local pinyin::`
Expected: PASS (5 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/fono-tts/src/pinyin.rs crates/fono-tts/src/lib.rs
git commit -s -m "Read the pinyin table and split Chinese syllables for local TTS"
```

---

### Task 2: Readings (longest match) + Chinese number reader

**Files:**
- Modify: `crates/fono-tts/src/pinyin.rs` (add `readings`, `mod numbers`)

**Interfaces:**
- Consumes: `PinyinTable`, `Reading`, `split_syllable` from Task 1.
- Produces:
  - `pub fn PinyinTable::readings(&self, text: &str) -> Vec<Reading>`
  - `pub mod numbers { pub fn expand(text: &str) -> String }`

- [ ] **Step 1: Write the failing tests**

```rust
fn table() -> PinyinTable {
    let syls: &[&str] = &["yin2","hang2","chang2","cheng2","zhang3","de5","nian2",
        "er4","ling2","liu4","yi1","san1","wu3","shi2","bai3","dian3","fen1","zhi1","qi1"];
    let singles: &[(char, u16)] = &[
        ('银',0),('行',1),('长',2),('城',3),('得',5),('年',6),('二',7),
        ('零',8),('六',9),('一',10),('三',11),('五',12),('十',13),('百',14),
        ('点',15),('分',16),('之',17),('七',18),
    ];
    PinyinTable::from_bytes(&fixture_bytes(syls, singles, &[
        ("银行", &[0, 1]), ("长城", &[2, 3]), ("长得", &[4, 5]), ("一百零五", &[10, 14, 8, 12]),
    ])).unwrap()
}

#[test]
fn phrase_table_wins_polyphones() {
    let t = table();
    assert_eq!(t.readings("银行"), vec![Reading::Syllable("yin2".into()), Reading::Syllable("hang2".into())]);
    assert_eq!(t.readings("长城"), vec![Reading::Syllable("chang2".into()), Reading::Syllable("cheng2".into())]);
}

#[test]
fn latin_punctuation_and_unknown_chars_do_not_panic() {
    assert_eq!(table().readings("OK"), vec![Reading::Literal("o".into()), Reading::Literal("k".into())]);
    assert_eq!(table().readings("，"), vec![Reading::Literal("，".into())]);
    assert_eq!(table().readings("🦀"), vec![]);
}

#[test]
fn chinese_numbers_are_read_as_words() {
    for (input, want) in [
        ("2026", "两千零二十六"),
        ("2026年", "二零二六年"),
        ("15", "十五"),
        ("25度", "二十五度"),
        ("105", "一百零五"),
        ("3.5", "三点五"),
        ("70%", "百分之七十"),
        ("-7", "负七"),
    ] {
        assert_eq!(numbers::expand(input), want, "{input}");
    }
}

#[test]
fn digits_inside_sentences_become_syllables() {
    let t = table();
    let got = expand(&t.readings("2026年"));
    assert_eq!(
        got,
        vec!["Ø","er","4","l","ing","2","Ø","er","4","l","ing","2","l","iu","4","n","ian","2"]
    );
}
```

- [ ] **Step 2: Run to verify failure**

Run: `nice -n 10 cargo test -p fono-tts --features tts-local pinyin::`
Expected: FAIL — `readings`/`numbers` undefined.

- [ ] **Step 3: Implement readings + numbers**

`readings(&self, text)`:

1. `let text = numbers::expand(text);`
2. Walk `text` by `char_indices`:
   - Han (`\u{4E00}..=\u{9FFF}` or `\u{3400}..=\u{4DBF}`): try phrase keys of decreasing char length from `self.max_phrase_chars` down to 2 against the remaining substring; on a hit push one `Reading::Syllable` per syllable id and advance by the key; otherwise push the single-char default (skip + `warn!` once per process when absent).
   - ASCII letter: push `Reading::Literal(lowercased char)`.
   - Whitespace, ASCII punctuation, and CJK punctuation `，。！？、：；—…`: push `Reading::Literal(char)`.
   - Anything else: skip.
3. The number reader runs first, so no ASCII digit ever reaches the token stream.

`numbers::expand`: scan for digit runs (`-?\d+(\.\d+)?`, optional following `%`):
- integer → Mandarin quantity: group by four digits with `万`/`亿`, units `千`/`百`/`十`, omit the leading `一` before `十` only when the number is 10–19, insert `零` for internal zero gaps (105 → 一百零五, 1005 → 一千零五);
- a four-digit run immediately followed by `年` → digit by digit (`二零二六`);
- `.` → `点` then digits one by one;
- `%` → prefix `百分之`;
- leading `-` → `负`.
Leave the rest of the string untouched.

- [ ] **Step 4: Run to verify it passes**

Run: `nice -n 10 cargo test -p fono-tts --features tts-local pinyin::`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/fono-tts/src/pinyin.rs
git commit -s -m "Read Chinese text, numbers and Latin runs as pinyin syllables"
```

---

### Task 3: Wire the pinyin front end into `PiperVoice`

**Files:**
- Modify: `crates/fono-tts/src/piper.rs` (`PiperConfig`, `PiperVoice`, `PiperLocal::load`, tests)
- Modify: `crates/fono-tts/src/local_router.rs:343-379` (`load_engine`)

**Interfaces:**
- Consumes: `PinyinTable`, `expand`, `readings`, `is_group_end` from Tasks 1–2.
- Produces:
  - `PiperConfig { pub phoneme_type: Option<String>, … }`
  - `pub fn PiperConfig::is_pinyin(&self) -> bool`
  - `pub fn PiperConfig::pinyin_ids(&self, tokens: &[String]) -> Vec<i64>`
  - `pub fn PiperVoice::new(config: PiperConfig, data_dir: impl Into<PathBuf>, pinyin: Option<Arc<PinyinTable>>) -> Result<Self>`
  - `PiperLocal::load(..., pinyin: Option<Arc<PinyinTable>>)`

- [ ] **Step 1: Write the failing tests**

In `piper.rs` tests:

```rust
#[test]
fn phoneme_type_pinyin_is_recognised() {
    let mut cfg = sample(); // the existing in-file test helper
    cfg.phoneme_type = Some("pinyin".into());
    assert!(cfg.is_pinyin());
    cfg.phoneme_type = Some("espeak".into());
    assert!(!cfg.is_pinyin());
}

#[test]
fn pinyin_ids_pad_once_per_group() {
    let cfg = pinyin_sample(); // helper: ^=1, _=0, $=2, Ø=3, n=4, i=5, 3=6, h=7, ao=8
    let tokens: Vec<String> = ["n","i","3","h","ao","3"].map(String::from).to_vec();
    assert_eq!(cfg.pinyin_ids(&tokens), vec![1,4,5,6,0,7,8,6,0,2]);
}

#[test]
fn pinyin_voice_refuses_without_a_table() {
    let voice = PiperVoice::new(pinyin_sample(), tempdir(), None).unwrap();
    let err = voice.text_to_ids("你好").unwrap_err().to_string();
    assert!(err.contains("pinyin"), "{err}");
}
```

`pinyin_sample()` builds a `PiperConfig` from a JSON literal with `"phoneme_type": "pinyin"`, `sample_rate: 22050`, `espeak.voice: "zh"`, and only the map keys the test needs.

- [ ] **Step 2: Run to verify failure**

Run: `nice -n 10 cargo test -p fono-tts --features tts-local piper::`
Expected: FAIL — `phoneme_type`, `is_pinyin`, `pinyin_ids`, and the 3-arg `PiperVoice::new` don't exist.

- [ ] **Step 3: Implement**

- `PiperConfig` gains `#[serde(default)] pub phoneme_type: Option<String>`.
- `is_pinyin`: `Some("pinyin")` → true, `Some(_)` → false, `None` → the existing `is_pinyin_vocabulary()`.
- `pinyin_ids`: `BOS`; for each token that exists in the map, extend with its ids, and when `is_group_end(token)` extend with `PAD`; then `EOS`. Unknown tokens are skipped (`warn!` once).
- `PiperVoice` gains `pinyin: Option<Arc<PinyinTable>>`; `new` takes it as the third argument.
- `text_to_ids`: when `config.is_pinyin()`, require the table (error text must contain `pinyin` and name the missing asset), `expand` the readings, return `pinyin_ids`; otherwise the existing espeak path unchanged.
- Update the existing `PiperVoice::new(...)` call sites to pass `None`.
- `local_router::load_engine`: when `piper_cfg.is_pinyin()`, load `voices_dir.join("zh_pinyin.bin")` via `PinyinTable::load` and pass it through; `PiperLocal::load` forwards it to `PiperVoice::new`.

- [ ] **Step 4: Run to verify it passes**

Run: `nice -n 10 cargo test -p fono-tts --features tts-local`
Expected: PASS, including the existing IPA tests.

- [ ] **Step 5: Commit**

```bash
git add crates/fono-tts/src/piper.rs crates/fono-tts/src/local_router.rs
git commit -s -m "Speak Chinese with the local voice instead of producing noise"
```

---

### Task 4: Generate, host and fetch the pinyin table

**Files:**
- Create: `scripts/gen-pinyin-table.py`
- Modify: `crates/fono-tts/voices/catalog.json` (new `pinyin` object)
- Modify: `crates/fono-tts/src/voices.rs` (`PinyinAsset`, `pinyin_asset`, `ensure_pinyin`, `ensure_voice`, `read_phoneme_type`)

**Interfaces:**
- Consumes: `Asset`, `fetch_asset`, `ensure_voice` from `voices.rs`.
- Produces:
  - `pub const PINYIN_ASSET_FILE: &str = "zh_pinyin.bin";`
  - `pub struct PinyinAsset { pub release_tag: String, #[serde(flatten)] pub asset: Asset }`
  - `pub fn pinyin_asset() -> Result<Option<PinyinAsset>>`
  - `pub async fn ensure_pinyin(voices_dir: &Path, base_url: &str) -> Result<()>`

- [ ] **Step 1: Write the failing tests**

In `voices.rs` tests:

```rust
#[test]
fn catalog_declares_the_pinyin_asset() {
    let p = pinyin_asset().unwrap().expect("pinyin asset in catalog");
    assert_eq!(p.asset.file, "zh_pinyin.bin");
    assert_eq!(p.release_tag, "pinyin-1");
    assert_eq!(p.asset.sha256.len(), 64);
    assert!(p.asset.size > 100_000);
}

#[test]
fn phoneme_type_is_read_from_the_sidecar() {
    assert_eq!(read_phoneme_type(br#"{"phoneme_type":"pinyin"}"#), Some("pinyin".into()));
    assert_eq!(read_phoneme_type(br#"{"espeak":{"voice":"ro"}}"#), None);
}

#[tokio::test]
async fn cached_pinyin_asset_with_matching_hash_skips_download() {
    // mirror `cached_asset_with_matching_hash_skips_download`
}
```

- [ ] **Step 2: Run to verify failure**

Run: `nice -n 10 cargo test -p fono-tts --features tts-local voices::`
Expected: FAIL — `pinyin_asset`/`read_phoneme_type` undefined.

- [ ] **Step 3: Write the generator**

`scripts/gen-pinyin-table.py` (executable, `#!/usr/bin/env python3`, GPL header comment):

- Pins `pypinyin==0.55.0` (its wheel carries the MIT `pinyin-data`/`phrase-pinyin-data` revisions) and refuses to run otherwise.
- Builds: the deduped TONE3 syllable list, single-char defaults for U+3400–U+9FFF, and phrases whose reading differs from the concatenated single-char defaults.
- Writes `zh_pinyin.bin` in the format from Task 1, plus `NOTICE` (MIT text, upstream repo URLs, the exact `pypinyin` version).
- Prints the SHA-256, the size, and the catalog JSON object to paste.
- Usage: `scripts/gen-pinyin-table.py [OUT_DIR]`, default `dev/pinyin-table` (git-ignored, outside the runtime cache).

- [ ] **Step 4: Generate and pin the asset**

Run: `nice -n 10 tmp/venv/bin/python scripts/gen-pinyin-table.py dev/pinyin-table`
(If `tmp/venv` was pruned: `python3 -m venv tmp/venv && tmp/venv/bin/pip install pypinyin==0.55.0`.)

Paste the printed JSON into `crates/fono-tts/voices/catalog.json` as a top-level `pinyin` object. Upload `zh_pinyin.bin` + `NOTICE` to the `fono-voice` mirror under release `pinyin-1` and record both in `../fono-voice/manifest.json` (upstream URL, SHA-256, licence) — that repository may not be checked out here; if it is absent, leave the upload as a documented follow-up in the commit body and continue.

- [ ] **Step 5: Implement the fetch path**

- `pinyin_asset()` reads the new catalog section.
- `ensure_pinyin` calls `fetch_asset` into `voices_dir` (file name `PINYIN_ASSET_FILE`).
- `ensure_voice`: after reading the sidecar bytes, when `read_phoneme_type(&bytes) == Some("pinyin")`, call `ensure_pinyin` and **skip** `ensure_dict` for that voice (a pinyin voice never calls espeak).
- `read_phoneme_type` mirrors `read_espeak_voice`.

- [ ] **Step 6: End-to-end check with the real voice**

Place the generated asset where the router looks for it, then speak and round-trip:

```bash
cp dev/pinyin-table/zh_pinyin.bin ~/.cache/fono/models/voices/
printf '你好，今天天气怎么样？' | nice -n 10 ./target/release-slim/fono speak --out /tmp/zh.wav
nice -n 10 ./target/release-slim/fono transcribe --stt local --no-polish /tmp/zh.wav
```

Expected: the transcript is the same sentence (punctuation may differ). This also proves the catalogued `.ort` loads and synthesises under the shipped minimal runtime — the spec's acceptance step 0. If the voice is not cached, run `fono speak` once online first.

- [ ] **Step 7: Commit**

```bash
git add scripts/gen-pinyin-table.py crates/fono-tts/voices/catalog.json crates/fono-tts/src/voices.rs
git commit -s -m "Download the Chinese pinyin table on first use instead of shipping it"
```

---

### Task 5: Split Chinese sentences for streaming

**Files:**
- Modify: `crates/fono-tts/src/sentence_split.rs` (`next_event`, tests)

**Interfaces:**
- Consumes: existing `SentenceSplitter`.
- Produces: no new public API; `push`/`flush` behave as before.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn splits_chinese_sentences() {
    assert_eq!(split_all("今天天气很好。我们出门吧。"),
               vec!["今天天气很好。", "我们出门吧。"]);
}

#[test]
fn holds_a_very_short_chinese_sentence() {
    let mut s = SentenceSplitter::new();
    assert!(s.push("你好。").is_empty());
    assert_eq!(s.flush().as_deref(), Some("你好。"));
}

#[test]
fn ascii_period_before_cjk_is_a_boundary() {
    assert_eq!(split_all("这是第一句.然后是第二句。"),
               vec!["这是第一句.", "然后是第二句。"]);
}
```

- [ ] **Step 2: Run to verify failure**

Run: `nice -n 10 cargo test -p fono-tts sentence_split::`
Expected: FAIL — one string, not two.

- [ ] **Step 3: Implement**

- Add `const MIN_EMIT_CHARS_CJK: usize = 4;` with a comment: Chinese has no period-bearing abbreviations, so the 24-char English threshold would defeat streaming.
- In `next_event`, at each byte offset `i`, recognise the full-width terminators by their UTF-8 bytes (`。` `E3 80 82`, `！` `EF BC 81`, `？` `EF BC 9F`); when `emit_chars >= MIN_EMIT_CHARS_CJK`, return `Event::Boundary { end: i + 3 }` and advance past it.
- In the existing ASCII branch, also treat the byte after the terminator as a boundary when it starts a CJK character (`>= 0xE0`) even without whitespace.
- Do not change the paragraph-break, code-fence, or inline-code rules.

- [ ] **Step 4: Run to verify it passes**

Run: `nice -n 10 cargo test -p fono-tts sentence_split::`
Expected: PASS, including every existing splitter test.

- [ ] **Step 5: Commit**

```bash
git add crates/fono-tts/src/sentence_split.rs
git commit -s -m "Start speaking Chinese replies sentence by sentence"
```

---

### Task 6: Fall back from Supertonic for languages it cannot speak

**Files:**
- Modify: `crates/fono-tts/src/factory.rs` (`build_local`, new pure helper, tests)

**Interfaces:**
- Consumes: `TtsLocalEngine`, `crate::supertonic::frontend::is_supported_lang`, `crate::local_router::base_lang`.
- Produces: `fn local_engine_filter(engine: TtsLocalEngine, languages: &[String]) -> Option<&'static str>` — `None` means "build Supertonic", otherwise the catalog filter.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn supertonic_keeps_languages_it_speaks() {
    assert_eq!(local_engine_filter(TtsLocalEngine::Supertonic, &["en".into(), "ro".into()]), None);
}

#[test]
fn supertonic_falls_back_for_chinese() {
    assert_eq!(local_engine_filter(TtsLocalEngine::Supertonic, &["zh".into(), "en".into()]), Some("auto"));
}

#[test]
fn explicit_engine_pins_are_untouched() {
    assert_eq!(local_engine_filter(TtsLocalEngine::Piper, &["zh".into()]), Some("piper"));
    assert_eq!(local_engine_filter(TtsLocalEngine::Kokoro, &["zh".into()]), Some("kokoro"));
    assert_eq!(local_engine_filter(TtsLocalEngine::Auto, &["zh".into()]), Some("auto"));
}

#[test]
fn auto_routes_english_to_kokoro_and_chinese_to_piper() {
    use crate::voices::for_language_auto;
    assert_eq!(for_language_auto("zh").unwrap().unwrap().engine, "piper");
    assert_eq!(for_language_auto("en").unwrap().unwrap().engine, "kokoro");
}
```

- [ ] **Step 2: Run to verify failure**

Run: `nice -n 10 cargo test -p fono-tts factory::`
Expected: FAIL — helper undefined.

- [ ] **Step 3: Implement**

- `local_engine_filter`: explicit variants return `catalog_filter()`; `Supertonic` returns `None` when every configured language's `base_lang` is in `supertonic::frontend::is_supported_lang`, otherwise `Some("auto")`. Empty/unparseable language lists keep Supertonic.
- `build_local`: compute the filter with the new helper; `None` → `build_supertonic`; otherwise build the router exactly as the non-Supertonic path does today.

- [ ] **Step 4: Run to verify it passes**

Run: `nice -n 10 cargo test -p fono-tts factory::`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/fono-tts/src/factory.rs
git commit -s -m "Speak Chinese out of the box instead of asking for a voice engine pin"
```

---

### Task 7: Documentation, ADR and session log

**Files:**
- Modify: `docs/providers.md:640-650`
- Modify: `docs/troubleshooting.md:464-477`
- Create: `docs/decisions/0044-chinese-pinyin-frontend.md`
- Modify: `docs/status.md` (new dated entry at the top + "Next" list)

- [ ] **Step 1: Update the provider matrix text**

Replace the "use a cloud TTS backend for Chinese until a pinyin front end ships" paragraph with: local Chinese works via Piper `chaowen`; the pinyin table downloads on first use (~334 KB, MIT data, CC0 voice); `chaowen` is the only licence-clean Piper Chinese voice; cloud TTS remains available.

- [ ] **Step 2: Update troubleshooting**

Rewrite "Local Chinese voice refuses to speak" as the failure the user now sees only when the table cannot download: name `zh_pinyin.bin`, the cache path, and the re-download remedy. Keep the cloud fallback sentence.

- [ ] **Step 3: Write ADR 0044**

Record: pinyin over g2pW; the downloaded-table policy (ADR 0033 asset pattern); the pruned phrase table; licence decisions (`huayan` Unknown, `xiao_ya` non-commercial); the default-engine fallback; Kokoro v1.1-zh deferred to a quality tier.

- [ ] **Step 4: Update `docs/status.md`**

Add a dated session entry (what shipped, the round-trip evidence, the size number after `check.sh`) and remove "Pinyin front end" from "Next".

- [ ] **Step 5: Run the full gate and commit**

```bash
nice -n 10 cargo fmt --all -- --check
nice -n 10 cargo clippy --workspace --all-targets -- -D warnings
nice -n 10 cargo test --workspace --tests --lib
nice -n 10 ./tests/check.sh --size-budget
git add docs/providers.md docs/troubleshooting.md docs/decisions/0044-chinese-pinyin-frontend.md docs/status.md
git commit -s -m "Document local Chinese speech and why the pinyin table downloads"
```

---

## Self-review notes

- **Spec coverage:** tokenizer (T1–T3), asset + fetch (T4), streaming (T5), default engine (T6), docs/ADR (T7). Phase 2 is explicitly out of this plan.
- **Open follow-up:** uploading `zh_pinyin.bin` to `../fono-voice` cannot be done from this checkout; Task 4 Step 4 records it in the commit body if that repo is absent.
