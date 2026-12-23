# Qwen4-35B-A3B at 2x speed on the ultrabook

Machine: x1-dev (i7-1255U, Iris Xe, 16 GB LPDDR5-5200). Model: asym k224, 10.2 GB in memory.
Evidence: `llm-testing/notes/qwen4-speed-findings.md`, logs in `x1-dev:/root/burst-work/`.
Labels: **[M]** measured by us, **[R]** reported by others, **[E]** estimate from our numbers.

## Target

Metric: mean generation tok/s of the 5-prompt mix through `llama-server` (`dflash_e2e.py` prompts).

| | tok/s |
| --- | --- |
| Stock llama.cpp, no drafter [M] | 6.9 |
| Best so far: Xe-LP kernels + fence poll + MTP head on the GPU [M] | 11.56 (1.68x, one configuration, one run) |
| **Goal, 2x stock** | **13.8** |
| Stretch, 2x our tuned plain decoding (~9) | 18 |

Quality gate for anything that ships:

- KL to Q8_0 no worse than the published file on en / ro / code / de (0.279 / 0.350 / 0.224 / 0.329).
- 62-item task suite within noise of the published file, plus a tool-call JSON set. KL alone is not enough.

## Why the obvious route is closed

One token needs 3.3 G weight operations and reads 2.06 GB (tensor dump of our file). The GPU does about 50 G weights/s
in every format, so plain decoding has a floor near 66 ms, about 15 tok/s, with zero overhead. Tuned plain decoding is at
11 in `llama-bench`. New quant formats gave at most +3%, and pruning more experts gave nothing [M].

## The lever: the cost of an extra token in a batch

Measured decode time for a batch of N tokens (tuned kernels, 1 GHz) fits

    T(N) = 85 ms + 37 ms x N

The 85 ms is shared by the batch. Speculative decoding already spreads it, so the 37 ms now dominates: 148 of 233 ms at
N = 4. Two parts of it can shrink [E, step 1 measures the split]:

| Part of the 37 ms | Size | Why it is not shared |
| --- | --- | --- |
| Routed experts, 8 per token | 20 to 28 ms | each token picks its own; one dispatch per token in `ggml-vulkan.cpp` |
| Output head, 248,320 rows | up to 10 ms | every draft position needs its own logits |

Verification is about 89% of the wall time [M], so with the drafter unchanged:

| Change | T(4) | Projected tok/s [E] |
| --- | --- | --- |
| today | 233 ms | 11.5 |
| 5 experts instead of 8 | ~197 ms | ~13.3 |
| + two-stage output head | ~165 ms | ~15.5 |
| + drafter with 15% more tokens per step | | ~18 |

No single lever has to carry the goal: roughly two of the three are enough.

### Correction after step 1 (2026-12-22) [M unless marked]

The figures above were taken at 1 GHz. At normal clocks with the merged kernels a batch of 1 / 2 / 4 takes 92 / 120 /
168 ms. An extra token costs 25 ms: 12.5 experts, about 3 output head [E], the rest dense layers.

- An MTP step on one prose prompt from cool takes 147 ms: ~116 verify [E], ~26 draft head. No large hidden overhead.
- With pure spin and no drafter the same prompt runs at 11.5 tok/s, faster than with MTP (10.7).
- Projected for that prompt [E]: 5 experts save ~9 ms and a two-stage head ~7 ms per plain token, 87 -> ~71 ms, ~14 tok/s.
- Long runs lose about 20% to heat or the power limit, so cheaper steps matter more than more drafting.

Order of work from here: step 3 (head, no quality loss expected), step 2 (experts), then 4a. DFlash2 is dropped as the
default and 4b with it: 35% accepted on Romanian even with #33695.

## Two earlier conclusions to reopen

1. **DFlash2 was tested with the wrong input.** Our runs used llama.cpp of 2026-12-08, which feeds the drafter the mean of
   the residual streams. It was trained on the mixed stream. Fixed upstream on 2026-12-16 (#33695, `6d44fea7e`).
   Reported effect: 2.36 -> 3.26 tokens per step, depth-3 acceptance 0.38 -> 0.53 [R]. Every DFlash2 number we have,
   Romanian included, predates it. The pinned llama.cpp of the `qwen4-llama-bump` branch (2026-12-04) predates it too.
2. **"Fewer experts ruins quality" was tested without the norm correction.** llama.cpp renormalises the weights of the
   chosen experts to 1, which inflates the MoE output when k < 8. Dividing by the top-8 mass instead ("Watch Your
   Norms", arXiv 2612.13386, Eq. 4) halves the damage at k = 4: KLD 0.514 -> 0.259, PPL +37% -> +10% [R].
   It does not remove it: k = 4 still lost about 4 points on a 210-item set [R]. So aim for k = 5 or 6, not 4.
   The finished `x2/topk.sh` sweep has no correction, so its KL is the pessimistic case [M, old build 13004, whose
   absolute speeds are below master's 8.05-8.18; only the ratios count]:

   | k | tok/s (r1, r2) | KL en / ro / de / code |
   | --- | --- | --- |
   | 8 | 7.35, 7.59 | 0.280 / 0.349 / 0.329 / 0.227 |
   | 6 | 8.21, 8.25 | 0.333 / 0.420 / 0.388 / 0.269 |
   | 5 | 8.70, 8.19 | 0.409 / 0.528 / 0.503 / 0.325 |
   | 4 | 8.68, 9.27 | 0.556 / 0.748 / 0.746 / 0.431 |

   That is about 5 ms saved per dropped expert. Uncorrected, even k = 6 fails the quality gate by 18 to 20%.

## Steps

### 1. Re-measure on one current tree (no new ideas)

- [x] Wait for `topk.sh` to finish; the machine must be idle.
- [x] Build current master + spin-wait + `iq_row_groups` / `xe1_*` patches. #33695 and #34096 (prompt speed 73 -> 118
      tok/s [M]) must be in it; check the row-group patch against #33745, which replaces the same kernels.
- [x] DFlash2 with the fix: n-max 2, 3, 4, p-min 0.5, against MTP and no drafter, five prompts, two rounds.
- [x] Per-operation time at N = 1 and N = 4, to replace the estimated 37 ms split with a measured one.

Gate (written for the 37 ms estimate): experts + head under 20 ms means step 4 first. Measured: ~15.5 of ~28 ms, the same
share as assumed, but the gate also ignored the fixed cost, where both levers save time too. Overridden, see the correction.

### 2. Fewer active experts, corrected

- [x] Eq. 4 in `build_moe_ffn`, reference k in GGUF metadata. Identity check: k = 8 must give KL 0 against stock.
- [x] KL at k = 4, 5, 6 with the correction, on en / ro / code / de. **Result: k = 4 is out; 5 and 6 fail the gate without
      repair training (step 4a).**
- [ ] Per-layer k: lower k in one group of layers at a time, then spend the budget where KL rises least.
- [ ] Task suite and tool-call JSON on the best two.

Gate: keep the smallest average k that passes the quality gate after step 4a. If k = 6 fails there, drop this lever.

### 3. Two-stage output head

**Result of the offline test (2026-12-22): the low-rank first stage fails the 99.9% gate. A 2-bit first stage with 256 exact
candidates passes (no top-1 miss in 12,032). Where this step says low-rank, read 2-bit.**

Score all 248,320 tokens with a rank-256 projection (64 M weights instead of 509 M, about +65 MB), take the best 256,
compute exact logits only for those.

- [x] Offline first, CPU only: recall of the true top-1 and top-20 on the final hidden states already saved for training.
- [ ] If top-1 recall is at least 99.9%, build it as a graph change and measure T(1) and T(4).
- [ ] Grammar-constrained sampling must fall back to the full head: an allowed token can be outside the shortlist.

Gate: under 99.9% at rank 512, drop it.

### 4. Training (needs a rented or free cloud GPU)

- [ ] **4a. Repair the reduced-k model.** `qwen4-train/job.py` already trains output biases, gains, router deltas and
      low-rank updates against the Q8_0 teacher on a 16 GB GPU. Run it with the k from step 2.
- [ ] **4b. Adapt the drafter** to our 2-bit target and to en/ro/de/fr/es. Only if step 1 still shows Romanian under 70%
      accepted at n-max 2. Do it after 4a: the drafter must learn from the final target.

### 5. New quant, for intelligence

Speed work frees no memory, and about 11 GB is the limit, so quality has to come from better choices:

- [ ] Multilingual expert ranking, 232 experts (`N-x2-k232-ml-nozh`, ~10.5 GB): German KL 0.329 -> 0.275, but Romanian
      0.350 -> 0.364 and code 0.224 -> 0.240 [M]. Needs 4a on top to pass the gate.
- [ ] A/B the Swift-Qwen4-35B-A3B weights (Apache-2.0). Its authors report 26 to 48% fewer thinking tokens at equal or
      better scores [R]. That would multiply with tok/s for thinking tasks and do nothing for dictation. Their own GPQA
      score falls from 87.2 to 83.9 at Q4_K_M, so it must be proven at 2 bits before we build on it.
- [ ] Memory check with the drafter loaded (240 MB for DFlash2 Q4_K_M, 540 to 720 MB for our MTP heads).

### 6. Fono

- [ ] Move the bindings to a llama.cpp with #33695 and check which input `dflash.rs` gets.
- [ ] Carry spin-wait, kernels, Eq. 4 and the two-stage head as patches; choose the drafter per task.
- [ ] Repeat the final comparison on Lunar Lake, where an extra token costs 0.22 of a single one (0.30 here).

## Measuring rules

- Alternate configurations, at least two rounds, log start temperature. Spin-wait runs vary by up to +/-1.7 tok/s when hot.
- Leave 40 s between runs, check that `r9.sh` is not running, log the power profile (default: balanced).
- No monitor above 1 Hz: background CPU activity alone changes the result by about 20%.
- Compare end to end with a drafter. Gains do not add up: the fence poll was worth nothing on top of the CPU MTP head.

## Not pursued

More expert pruning for speed, new formats for the dense layers, n-gram drafting by default, vocabulary trimming
(cuts Romanian and German): each measured, or bounded by measurement, at a few percent or a loss.

## Main risks

- The 37 ms split is inferred. Step 1 settles it before any kernel is written.
- Fewer experts is a real quality loss that 4a has to win back; that is not yet shown on a 2-bit model.
- Upstream moves quickly; #33745 may replace the kernels our patches change.
