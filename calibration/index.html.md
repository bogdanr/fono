<!-- https://fono.page/calibration/ -->

> 629 benchmark runs of Whisper tiny, small and large-v3-turbo at fp16, q8 and q5, on the CPU and on Vulkan GPUs, across five Intel and AMD machines, and the model Fono's setup wizard picks on each.

# How Fono picks a speech model

Fono can turn speech into text on your own computer, with OpenAI's Whisper models. Larger models make fewer mistakes but need more computing power, so the setup wizard picks **the largest model your machine can run comfortably**. To set its rules we timed every model on five Linux machines, on the processor and on the graphics chip. This page has every result, and what the wizard picks on each machine.

629

benchmark runs, across 210 combinations of machine, model, compression and processor.

5

Linux machines, from a 2016 laptop with 2 cores to a 16-core desktop with an RTX 4090 graphics card.

2×

real time is the minimum speed: a 10-second recording must be transcribed in 5 seconds or less, using at most 1 GiB of memory.

3 of 5

machines get the most accurate model, Large v3 Turbo, all three on their graphics chip. The other two get Small.

## What the wizard picks

The model the wizard would choose on each machine from these measurements, and how it performed there.

| Machine | Graphics | Picks | Runs on | Speed | Memory |
|---|---|---|---|---|---|

### How to read the numbers

The charts below use a few technical terms. This is what they mean.

Speed (real-time factor, RTF)

Seconds of audio transcribed per second of computing. At 2× a 10-second recording takes 5 seconds. Higher is faster. “Batch” is a whole recording at once; “stream” is transcription while you are still speaking.

Word error rate (WER)

The share of words the model gets wrong. 0.08 means 8 words in 100. Lower is better.

Compression (quantisation)

Storing the model's weights in fewer bits. fp16 is full precision; q8_0 uses 8 bits; q5_1 and q5_0 use 5. Smaller downloads, sometimes faster, sometimes less accurate.

CPU and GPU (Vulkan)

The CPU is the processor. Vulkan runs the model on the graphics chip (GPU) instead, which can be much faster.

VNNI

Instructions in newer processors that speed up compressed models on the CPU. Here, the 2022 and 2024 Intel laptops have them; the others fall back to AVX2.

Memory

The most memory the transcription used at any moment (peak resident set size), in MiB.

### Key findings

How much faster each compressed model ran than the same model at full precision.

| Where it ran | q8_0 (8-bit) | q5_1 (5-bit) | q5_0 (5-bit, Turbo only) |
|---|---|---|---|

Median speed relative to full precision; below it, the range and the number of model and machine pairs.

## Explore the data

Every chart and table below follows these filters. Your selection is kept in the page address, so you can share it.

### The wizard's choice for each model

Each cell is what the wizard would run if that model were the one it settled on: the compression, the processor, and the measured speed, published error rate and memory. Green cells pass all three limits. The others say which limit they miss, so the wizard skips that model on that machine.

### Speed of every model on every machine

One chart per machine. Each group of bars is one model; the colour is the compression. Solid bars ran on the CPU, light bars on the graphics chip. The dashed line is the 2× minimum. Missing bars were not measured. The speed axis is logarithmic unless you turn on “Stretch 0–10×”.

### Does compression make the CPU faster?

Speed of each compressed model divided by the speed of the same model at full precision, on the CPU only. Bars are the median across machines and models, thin lines the full range, and *n* the number of pairs. Processors with VNNI run compressed models in their vector units; the others fall back to slower paths.

*Speed-up from compression, by processor type*

### CPU or graphics chip?

Speed on the processor and on the graphics chip, for every model measured on both. Hover a pair to see how many times faster the graphics chip was.

*CPU and GPU speed for each model and machine*

### Speed against accuracy

Every measurement as one point. Further left is more accurate and higher is faster, so the best models sit top left. Colour is the machine; circles ran on the CPU and triangles on the graphics chip; larger points are larger models. The dashed line is the 2× minimum. Click a legend entry to hide it.

*Speed against word error rate for every measurement*

### Best trade-offs on each machine

Green diamonds are measurements that nothing else on that machine beats on both speed and accuracy. The red cross is the model the wizard picks. Dashed lines mark the 2× minimum and, for reference, the 15% error limit. The wizard checks accuracy against published error rates rather than these measurements, so a point right of that line can still pass.

### Checking the wizard's estimates

The wizard does not benchmark your machine. It estimates speed from the graphics chip, the processor's instructions and its core count. Dots are measured; the dashed grey line is the estimate. Dots above the line ran faster than estimated, dots below slower.

Graphics chip speed-up

GPU speed divided by CPU speed, by class of graphics chip.

*GPU over CPU speed by graphics class*

VNNI on the CPU

8-bit CPU speed divided by the estimate, with and without VNNI.

*CPU speed over estimate, with and without VNNI*

Core count

CPU speed divided by each model's reference speed, by physical cores.

*CPU speed by physical core count*

### Try your own limits

Set the highest error rate and the lowest speed you would accept. Every measurement falls into one of four groups, listed under the chart. Shape and colour show the model.

Highest word error rate0.10 Lowest speed2.0×

Include

*Measurements grouped by your accuracy and speed limits*

### What was measured

Runs kept for every combination of machine, processor, model and compression. A dot means not measured; a shaded cell has a single run; **!** marks a run with errors. This view ignores the filters.

### All measurements

Medians across runs: speeds in × real time, first text in seconds, memory and size in MiB. Click a column heading to sort. The filters above apply.

| | | | | | | | | | | | | | | |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|

## Method

How the numbers were collected, and the rules this page applies to them. These mirror the wizard in the Fono source.

### Data

The data set was last extended on **2026-05-23**. About 920 runs were made in total; the 629 on this page are the ones still current. Earlier runs were dropped after performance work on Fono's speech engine made them obsolete. Each combination ran three times (one ran twice), on mains power, and the page shows the median.

Each run is `fono-bench equivalence`, which transcribes about a dozen short test recordings in English, Spanish, French, Romanian and Chinese with whisper.cpp. The protocol, host list and raw results are in [`docs/bench/calibration/`](https://github.com/bogdanr/fono/tree/main/docs/bench/calibration).

### Speed, memory and accuracy

Batch speed is seconds of audio divided by wall-clock seconds for whole recordings; stream speed is the same for live transcription. Memory is the peak resident set size of the process.

Measured accuracy is the mean English word error rate across the English recordings. The wizard does not gate on it, because one bad transcript among so few clips would flip the result. It gates on the published Open ASR Leaderboard averages in Fono's model registry (`crates/fono-stt/src/registry.rs`): Tiny 16%, Tiny English 13%, Small 10%, Small English 9%, Large v3 Turbo 8%.

### The wizard's rules

- A combination passes at batch speed of at least 2×, peak memory of at most 1024 MiB, and a published error rate of at most 15% (the `AccuracyBucket::Inaccurate` cutoff in `crates/fono/src/wizard.rs`).
- Within one model it prefers 8-bit, then 5-bit, then full precision ([ADR 0027](https://github.com/bogdanr/fono/blob/main/docs/decisions/0027-stt-quantization-ladder.md), as amended).
- It uses the graphics chip only when that is at least 1.2× faster than the CPU.
- Among models that pass, it takes the most accurate, then the largest download.
- Base was measured but is not offered, so the decision views leave it out.

### Estimates

The estimate charts use the graphics multipliers from [ADR 0028](https://github.com/bogdanr/fono/blob/main/docs/decisions/0028-host-gpu-classification.md) as first written: 1× for older integrated graphics, 2× for integrated, 4× for a discrete card. Its amendment splits integrated graphics into two classes, at 1.3× and 2×; these charts still use three.

Core scaling follows `core_scale` in `crates/fono-core/src/hwcheck.rs`: linear up to 8 cores (at least 0.25), square root above that (at most 1.6). Reference speeds are each model's 8-bit CPU speed on the Core Ultra 7 258V.
