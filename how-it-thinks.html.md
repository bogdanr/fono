<!-- https://fono.page/how-it-thinks.html -->

> Fono's light bar shows a language model as it runs on your own machine: prefill, decode, layers, experts and confidence, all read from real trace data.

# Watch a language model think

Fono runs language models right on your own machine. While one is thinking, **it draws the work on a wordless strip of light**: six rows, forty-six columns.

Depth runs left to right, each sweep of light is the computation behind one word, and the shape tells you what the model is up to. Reading your prompt, writing the answer, sure of itself, or reaching. The bar below is playing back real activation traces I captured from actual models. Hit play, then read on: first how a language model works at all, then how I got that onto 276 lights.

## The light bar

*Fono's light bar: six rows of forty-six cells, lit by a language model's activity, token by token*

Idle. Waiting for a prompt.

Phase

Idle

Rate

0 tok/s

### Model

Synthetic dense stream. Load a real trace to drive it from captured layer norms.

### Behaviour

Speed8 tok/s

Grounded timing (real token gaps) Manual confidence

ConfidenceAuto

UncertaintyAuto

### Display

Phase word on bar edge

Wallpaper

- **Left → right = depth** — The 46 columns are the network’s layers. Signal enters at the left, exits at the right.
- **A sweep = one token** — Each pass of light is one token being computed through every layer, then emitted.
- **Flood vs. single pulse** — A wide bright flood is prefill, reading your whole prompt at once. Single pulses are decode, one word at a time.
- **Height = layer effort** — Dense models: a taller, brighter column means that layer is working harder (larger activation).
- **Sparks = active experts** — MoE models: the 6 rows are expert lanes. Only the few experts routed for this token light up. That’s sparsity.
- **Confident vs. reaching** — A bright, tight, fast pulse is a confident token. When the model is unsure the pulse widens, cools and frays.

## What is a model actually doing

A language model has no thoughts and no plan. It has one trick, run a few dozen times a second: **given everything so far, guess the next little piece of text.** Everything on the bar is that trick, caught in the act.

### Words become numbers

Your prompt gets chopped into **tokens**. Whole words, bits of words, punctuation, the odd stray byte. “Unbelievable” might be three tokens. A comma is one on its own. Each token is looked up as a long list of numbers, and from there on the model never sees letters again. It works entirely in numbers, and it works on all of them at once. That is why this is heavy on compute, and why a laptop can just about keep up.

### A tall stack of the same block

Those numbers climb up through a stack of **layers**. About 24 of them in a small model, 40-odd in a big one. Every layer is the same kind of machine. First an **attention** step, where each token looks back at the ones before it and pulls in whatever is relevant. Then a small **feed-forward network** that does the actual thinking on what attention gathered. Each layer reads the running state, adds its own correction, and passes it up. The early layers deal in surface and grammar. The deep ones carry meaning and intent.

Act one · attention looks back

*Attention: the token being written looks back over the earlier tokens and pulls signal in along weighted arcs that re-form as each new token lands*

Act two · feed-forward thinks

*Feed-forward: the gathered signal expands into a much wider hidden layer where only some units fire, then projects back down*

**Inside one layer, on one clock.** First attention: the cursor (the ember box) re-fans over everything written so far and pulls hardest on the words that matter; watch the sparks flow *into* it, and watch the whole fan re-form each time a new token lands. Then the feed-forward network takes over: the gathered signal blows up into a much wider scratch space, **only some units fire**, the rest sit dark, and the result squeezes back down. Every column on the bar is one whole trip through both acts, stacked dozens deep.

That stack is the one thing the whole bar is built around. **The 46 columns are the depth of the network.** Raw input on the left, finished decision on the right. A sweep of light climbing from left to right *is* one token making the trip up through every layer.

One token, one trip up the stack, one answer out the top: how likely every possible next word is.

*A token climbs the stack of layers while, in lockstep, one column after another lights up on the bar*

**One trip up the stack = one sweep across the bar.** Left: a token climbs the same block over and over: cool early layers dealing in surface and grammar, warmer deep ones carrying meaning. Each layer reads the running state and adds its correction, until the next-word odds pop out the top. Right: the *same trip*, drawn the way the bar draws it: the bright sweep head is the layer being computed right now. When you see light climb left to right, this is what you are watching.

### Two acts: reading, then writing

Every reply has two halves, and they look nothing alike. First is `prefill`, where the model reads your **whole** prompt in a single parallel pass. Fast, wide, one shot. That is the **cool flood** washing across the bar in one breath, and a longer prompt floods brighter.

Then comes `decode`, and now the model can only move one step at a time. It produces a token, sticks it on the end, and feeds the whole thing back in to get the next one. You cannot parallelise this, because each word depends on the one before it. That is the run of **warm pulses**, one sweep per token. How fast those sweeps arrive is, quite literally, how fast the model is writing.

### Confidence is a real number

At the top of every token the model scores how likely each possible next word is. Sometimes one wins in a landslide. After “the United States of” there is really only one word coming, and the model knows it. Other times the field is wide open and a dozen words would fit. I read that two ways. `token_prob` is how much the winner won by, and `entropy` is how spread the whole field was. A confident token burns **bright and tight**. An unsure one **widens, cools, and greys out**. You can watch the model hesitate.

## Dense models use all of it. MoE models use a sliver.

### Dense: everyone works, every time

In a **dense** model every token passes through every parameter of every layer. All the weights fire for all the words. Simple, thorough, and exactly why a capable dense model is heavy to run. Nothing sits out.

For a dense model the bar is an **equalizer**. Each column fills from the middle outward by how hard that layer is working on this token, which I read straight from the **size of the activation** passing through it. Watch a whole reply and you can see the work climb the stack as the model settles on a word.

### MoE: a room of specialists, a few called at a time

A **mixture-of-experts** model splits each layer’s feed-forward part into many small **experts**, 128 or even 256 of them, and adds a little **router** that picks only a handful for each token. A model can hold 35 billion parameters but touch three billion per word. That gap between **total** and **active** is the whole point. You get the knowledge of a huge model at the running cost of a small one.

For an MoE model the six rows turn into **expert lanes**. Only the experts the router actually picked light up. The rest of the column stays dark, and that darkness is the feature. It is sparsity drawn to scale, and it reshuffles on every token as the router changes its mind.

Dense · the whole bank runs

*Dense layer: every one of the six rows works, forming an equalizer of per-layer effort*

MoE · the router fires a few

*MoE layer: a router lights only a few of the six expert lanes; the rest stay dark*

**One layer’s feed-forward stage, drawn the way the bar draws it: six rows, warm ramp.** A **dense** layer is one network where **every row works**, so the rows read as an equalizer of per-layer effort (center-weighted, never uniform). An **MoE** layer adds a little router that lights only a **few of the six lanes** per token (here three) and reshuffles the pick each time. Same grid, a fraction of the work.

Both kinds run the same two acts through the same stack of layers. The only thing the bar cares about is what fills a column: a dense model’s smooth equalizer of layer effort, or an MoE model’s scatter of the few experts on duty.

## Turning a forward pass into 276 lights

The bar is six rows by forty-six columns. That is 276 cells, about the area of a postage stamp. A real model has tens of layers, hundreds of experts, runs faster than you can read, and cannot spare much attention for being watched. **Most of the work was getting an honest picture through that keyhole.**

### I read the model mid-thought

While the model runs on your machine, Fono taps the forward pass and copies out a few plain numbers per token. The **size of the activation** at each layer, which **experts** the router picked and how strongly, the winning token’s **probability**, the **entropy** of the whole guess, and a timestamp. Nothing is guessed or made up. These are the model’s own internals, read straight off as it works.

```
{
"type": "frame",
"token_index": 37, // which token this is
"layer_norms": [0,0,0,1.44, …, 10.72], // each layer's output size · 0 = unsampled
"experts": [], // MoE only: the experts the router chose
"token_prob": 0.835, // confidence in the winner → brightness
"entropy_bits": 1.43 // spread of the guess → width & fray
}
```

**One keyframe, exactly as captured** (`type: "frame"`).

That is the whole vocabulary. A reply is one `reply_begin` (layer count, dense or MoE, how many experts exist and how many actually fire), a `prefill` marker, a run of these `frame` events, and a `reply_end` with the token count, the wall-clock milliseconds and how full the context got. Nothing else leaves the model. I sample roughly every second token and only look at every eighth layer per frame, so on a busy laptop a whole answer can honestly come back as one or two of these. That is exactly why so much of the work below is making a couple of true frames read as a living bar.

### Watching has to be nearly free

Fono is one small binary, and the visualiser is not allowed to make the model slower. So I hold measurement to a strict budget, a few percent of decode time, and pay for it by **not looking at everything**. I sample every eighth layer, and when the machine is busy an adaptive governor widens the gap between snapshots. On a loaded laptop a whole reply can come back as one or two real snapshots. Half the tricks below exist to make one or two honest snapshots read as a living, moving bar.

### The model is far too fast to watch

A model generates at twenty to a hundred tokens a second. That is a strobe, not an animation. So I throw the raw speed away on purpose and keep a steady **beat of about three pulses a second**, roughly the pace of someone reading out loud. When the reply is spoken, I stretch the whole replay to last exactly as long as the audio, so a snapshot taken a third of the way through the answer shows up a third of the way through the voice. It never loops, and it never runs ahead of what actually happened.

### Sparse in, full out, without lying

Real snapshots are few and far between, so I fill the gaps two ways. Across the columns I **interpolate between the layers I did measure**, since activation size changes smoothly with depth. Across time I **ease from one real snapshot toward the next**, and between sweeps a dim breathing floor holds the last real state so the bar never goes dark mid-word. Every lit cell still sits between two numbers the model genuinely produced. I join the dots, I do not draw new ones.

### No GPU, no glow, no blur

The bar is drawn by hand in software into a tiny buffer. No shaders, no bloom, no soft haze. Part of that is the size budget, part of it is taste. A blurred smear reads as decoration, while a crisp grid of stepped cells reads as **data**. Colour comes from two fixed ramps, a cool one for taking things in and a warm ember for active compute, and each cell’s brightness is its own transparency, so the panel sits cleanly over its backing instead of painting black squares where nothing is happening.

### It only ever shows your own work

Fono can also answer other devices on your network from the same local model. Those requests are handled silently and never touch your bar. It reacts only to what **you** set off, on your own machine.

There is one case where the bar is not showing real data, and I would rather say so plainly than dress it up. If you point Fono at a cloud model, the work happens on someone else’s server and all I get back is the text. There is no forward pass to read, nothing to measure. So the bar falls back to a small animation that is clearly just an animation. It keeps the light alive so the screen doesn’t sit frozen while you wait, but it is decoration, not a trace, and it never stands in for a model running on your own machine.

## Not decoration. Real signals.

- **Real layer count** — The 46 columns map onto the model’s actual number of layers, read from the trace. A 24-layer model and a 40-layer model fill the bar differently.
- **Real layer norms** — Column height and brightness come from each layer’s measured `layer_norm`, the size of the activation flowing through it, log-scaled so depth reads clearly.
- **Real expert IDs** — MoE sparks are the actual `experts` routed for each token, placed by expert ID. The routing genuinely reshuffles from one token to the next.
- **Real probability and entropy** — Pulse brightness follows the token’s `token_prob`; its width and fray follow `entropy_bits`, the model’s own measured uncertainty.
- **Real token timing** — Sweeps are spaced by the trace’s actual `token_index` gaps and played once, never looped, so bursts and pauses reflect how generation really unfolded.
- **Where I stylise** — Colour, timing scale and the six-lane layout are design choices. Speed is slowed to a human pace, and a few sparks stand in for the routed set. Grounded, but readable.

Traces are captured activation logs from real models (qwen and gemma, dense and mixture-of-experts). Brightness is normalised within each reply, so it shows relative effort, not absolute magnitude. In Fono itself the panel is driven live and paced to the model’s speech, so a person can actually follow along.
