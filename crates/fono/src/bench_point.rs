// SPDX-License-Identifier: GPL-3.0-only
//! Measure how well a vision model points at a control on a screenshot.
//!
//! The assistant can only mark a place on the screen by coordinates if the
//! model's coordinates are good, and that differs by model. This draws a page
//! of 40 buttons whose rectangles are known, renders it with a headless
//! browser, asks each model "where is the button labelled X?" once per
//! button, and scores whether the answer lands inside the button.
//!
//! Two decisions shape it.
//!
//! **The page is generated, not captured.** The rectangles come from the same
//! code that writes the HTML, so a hit is decided by arithmetic and nothing has
//! to be read back from a browser. The page also records clicks, so the same
//! file can be opened by hand to check where a drawn mark lands.
//!
//! **It posts its own requests.** Unlike the actions benchmark, the thing under
//! test is the model, not Fono's turn: the question is whether a model may be
//! offered coordinates at all. The image goes out as PNG at the sizes Fono's
//! own capture produces, and coordinates come back on a 0 to 1000 scale so a
//! provider that resizes the image on its side cannot shift the answer.
//!
//! Feature-gated and off by default, so the shipped binary carries none of it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use fono_assistant::factory::{
    CEREBRAS_CHAT_ENDPOINT, GEMINI_CHAT_ENDPOINT, GROQ_CHAT_ENDPOINT, OPENAI_CHAT_ENDPOINT,
    OPENROUTER_CHAT_ENDPOINT,
};
use fono_core::paths::Paths;
use fono_core::provider_catalog::CLOUD_PROVIDERS;
use fono_core::Secrets;
use futures::StreamExt;
use serde_json::{json, Value};

/// The page, in CSS pixels. A common laptop screen, so the two downscaled
/// sizes are what a real capture would be reduced to.
const PAGE_W: u32 = 1920;
const PAGE_H: u32 = 1200;
const COLS: u32 = 8;
const ROWS: u32 = 5;
/// Coordinates are asked for on this scale, whatever the image size.
const SCALE: f64 = 1000.0;
/// Button widths and heights, one pair per size class.
const SIZES: [(u32, u32); 5] = [(24, 24), (32, 32), (48, 32), (96, 36), (200, 40)];
/// A model is good enough to point by coordinates at this hit rate on
/// buttons of [`GATE_MIN_WIDTH`] and wider.
const GATE_RATE: f64 = 0.90;
const GATE_MIN_WIDTH: u32 = 32;

const ANTHROPIC_ENDPOINT: &str = "https://api.anthropic.com/v1/messages";
const ANTHROPIC_VERSION: &str = "2023-06-01";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);

/// Labels per size class, narrowest first. Short codes where a word would not
/// fit; no two alike, and no code that reads as another with one glyph
/// mistaken (no O/0, I/1, S/5 pairs).
const LABELS: [[&str; 8]; 5] = [
    ["A7", "K2", "M9", "Q4", "R6", "T3", "X8", "Z4"],
    ["B3", "D8", "F2", "G9", "H6", "J4", "N7", "P2"],
    ["Cut", "Pin", "Tag", "Zip", "Fix", "Run", "Log", "Map"],
    ["Export", "Margins", "Borders", "Filters", "Layers", "Preview", "Styles", "Columns"],
    [
        "Page Layout",
        "Print Settings",
        "Insert Table",
        "Track Changes",
        "Word Count",
        "Find and Replace",
        "Save a Copy",
        "Share Link",
    ],
];

/// How the model is asked to write a position.
///
/// Both are measured because models differ in which they follow. Told to use
/// a 0 to 1000 scale, Claude Haiku 5.5 answered in image pixels anyway (run of
/// 2026-12-16): every x on a 1,600 px wide image was 1.6 times too large while
/// every y, on an edge of exactly 1,000 px, was right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coords {
    /// 0 to 1000 on each axis, whatever the image size.
    Scale,
    /// Pixels of the image as sent, whose size the prompt states.
    Pixels,
}

impl Coords {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "scale" => Some(Self::Scale),
            "pixels" => Some(Self::Pixels),
            _ => None,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Scale => "scale",
            Self::Pixels => "pixels",
        }
    }
}

/// One image size, ready to send.
struct Frame {
    edge: u32,
    w: u32,
    h: u32,
    png_b64: String,
}

/// One way of asking: an image and a coordinate convention.
#[derive(Clone, Copy)]
struct Ask<'a> {
    frame: &'a Frame,
    coords: Coords,
    /// Ask for the box around the button, not a place on it.
    boxes: bool,
}

impl Ask<'_> {
    fn system(&self) -> String {
        let how = match self.coords {
            Coords::Scale => "x and y run from 0 to 1000, measured from the left edge and the \
                              top edge of the image."
                .to_string(),
            Coords::Pixels => format!(
                "the image is {} pixels wide and {} pixels high; x and y are pixel positions \
                 in it, measured from the left edge and the top edge.",
                self.frame.w, self.frame.h
            ),
        };
        let what = if self.boxes {
            "the box that tightly encloses the control, as its left, top, right and bottom edges"
        } else {
            "the place to click"
        };
        format!(
            "You help a user find a control on their screen. You are shown a screenshot. Answer \
             by calling the point tool with {what}: {how}"
        )
    }

    /// The largest x and y an answer may hold.
    fn span(&self) -> (f64, f64) {
        match self.coords {
            Coords::Scale => (SCALE, SCALE),
            Coords::Pixels => (f64::from(self.frame.w), f64::from(self.frame.h)),
        }
    }

    /// An answer, as a position on the page.
    fn on_page(&self, x: f64, y: f64) -> (f64, f64) {
        let (sx, sy) = self.span();
        (x / sx * f64::from(PAGE_W), y / sy * f64::from(PAGE_H))
    }

    fn schema(&self) -> Value {
        let (sx, sy) = self.span();
        if self.boxes {
            let across = json!({ "type": "integer", "minimum": 0, "maximum": sx as u32 });
            let down = json!({ "type": "integer", "minimum": 0, "maximum": sy as u32 });
            return json!({
                "type": "object",
                "required": ["left", "top", "right", "bottom"],
                "properties": { "left": across, "top": down, "right": across, "bottom": down }
            });
        }
        json!({
            "type": "object",
            "required": ["x", "y"],
            "properties": {
                "x": { "type": "integer", "minimum": 0, "maximum": sx as u32 },
                "y": { "type": "integer", "minimum": 0, "maximum": sy as u32 },
                "label": { "type": "string" }
            }
        })
    }
}

/// Everything the subcommand was asked to do.
pub struct Args {
    /// Providers to measure. Each uses its catalogue vision model unless
    /// `models` names another.
    pub providers: Vec<String>,
    /// `provider=model` pairs. Naming a provider here replaces its default;
    /// naming it twice measures both.
    pub models: Vec<String>,
    /// Long edge, in pixels, of each image size to try.
    pub sizes: Vec<u32>,
    /// Coordinate conventions to try.
    pub coords: Vec<Coords>,
    /// Ask for the box around each button instead of a place on it.
    pub boxes: bool,
    pub concurrency: usize,
    /// Ask about only the first this many buttons of each size class.
    pub limit: Option<usize>,
    /// Write the page and its images and stop, sending nothing.
    pub page_only: bool,
    pub out: Option<PathBuf>,
}

/// One button on the page.
#[derive(Debug, Clone)]
pub struct Target {
    pub label: &'static str,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Target {
    fn contains(&self, px: f64, py: f64) -> bool {
        px >= f64::from(self.x)
            && px < f64::from(self.x + self.w)
            && py >= f64::from(self.y)
            && py < f64::from(self.y + self.h)
    }

    fn centre_distance(&self, px: f64, py: f64) -> f64 {
        let cx = f64::from(self.x) + f64::from(self.w) / 2.0;
        let cy = f64::from(self.y) + f64::from(self.h) / 2.0;
        (px - cx).hypot(py - cy)
    }
}

/// Where the 40 buttons sit. One per cell of an 8 by 5 grid, at an offset
/// inside the cell that looks random and is the same on every run, so two
/// runs a month apart measure the same page.
pub fn layout() -> Vec<Target> {
    let (cell_w, cell_h) = (PAGE_W / COLS, PAGE_H / ROWS);
    let mut seed: u32 = 0x2026_1216;
    let mut next = |span: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % span.max(1)
    };
    let mut used = [0usize; 5];
    let mut out = Vec::with_capacity((COLS * ROWS) as usize);
    for i in 0..COLS * ROWS {
        // Stepping by 3 through 5 classes keeps one class from filling a column.
        let class = ((i * 3) % 5) as usize;
        let (w, h) = SIZES[class];
        let (col, row) = (i % COLS, i / COLS);
        let x = col * cell_w + 12 + next(cell_w - w - 24);
        let y = row * cell_h + 24 + next(cell_h - h - 48);
        out.push(Target { label: LABELS[class][used[class]], x, y, w, h });
        used[class] += 1;
    }
    out
}

/// The page itself. Clicking anywhere shows which button, if any, was under
/// the pointer, so a mark drawn over the page can be checked by hand.
pub fn page_html(targets: &[Target]) -> String {
    let mut s = String::from(
        "<!doctype html><meta charset=utf-8><title>Fono pointing test</title>\n\
         <style>html,body{margin:0;background:#f3f3f1;overflow:hidden}\n\
         button{position:absolute;box-sizing:border-box;padding:0;margin:0;\
         border:1px solid #8a8a8a;border-radius:3px;background:#fff;color:#111;\
         font-family:sans-serif;white-space:nowrap;overflow:hidden}\n\
         #log{position:fixed;left:8px;bottom:4px;font:12px sans-serif;color:#555}</style>\n",
    );
    for t in targets {
        let font = if t.w <= 32 { 11 } else { 13 };
        let _ = writeln!(
            s,
            "<button style=\"left:{}px;top:{}px;width:{}px;height:{}px;font-size:{font}px\">{}\
             </button>",
            t.x, t.y, t.w, t.h, t.label
        );
    }
    s.push_str(
        "<div id=log></div>\n<script>\nwindow.clicks=[];\n\
         addEventListener('click',e=>{const b=e.target.closest('button');\
         const hit={x:e.clientX,y:e.clientY,on:b?b.textContent:null,t:performance.now()};\
         clicks.push(hit);\
         document.getElementById('log').textContent=\
         `${hit.x}, ${hit.y} — ${hit.on??'nothing'}`;});\n</script>\n",
    );
    s
}

/// A chat endpoint and how to talk to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wire {
    OpenAi(&'static str),
    Anthropic,
}

fn wire_for(provider: &str) -> Option<Wire> {
    Some(match provider {
        "openai" => Wire::OpenAi(OPENAI_CHAT_ENDPOINT),
        "gemini" => Wire::OpenAi(GEMINI_CHAT_ENDPOINT),
        "groq" => Wire::OpenAi(GROQ_CHAT_ENDPOINT),
        "cerebras" => Wire::OpenAi(CEREBRAS_CHAT_ENDPOINT),
        "openrouter" => Wire::OpenAi(OPENROUTER_CHAT_ENDPOINT),
        "anthropic" => Wire::Anthropic,
        _ => return None,
    })
}

/// One model to measure.
#[derive(Debug, Clone)]
struct Subject {
    provider: String,
    model: String,
    wire: Wire,
    key: String,
}

/// Turn the flags into the list of models, each with its key. A provider with
/// no key or no vision model is reported and skipped rather than failing the
/// run: measuring two providers out of three is still worth having.
fn subjects(args: &Args, secrets: &Secrets) -> Result<Vec<Subject>> {
    let mut named: Vec<(String, String)> = Vec::new();
    for pair in &args.models {
        let (p, m) =
            pair.split_once('=').with_context(|| format!("`{pair}` should be provider=model"))?;
        named.push((p.trim().to_string(), m.trim().to_string()));
    }
    let mut providers = args.providers.clone();
    for (p, _) in &named {
        if !providers.contains(p) {
            providers.push(p.clone());
        }
    }
    let mut out = Vec::new();
    for p in &providers {
        let wire = wire_for(p).with_context(|| format!("`{p}` is not a provider to measure"))?;
        let entry = CLOUD_PROVIDERS.iter().find(|c| c.id == p.as_str());
        let Some(key) = entry.and_then(|c| secrets.resolve(c.key_env)) else {
            println!("{p}: no API key, skipped");
            continue;
        };
        let mut models: Vec<String> =
            named.iter().filter(|(np, _)| np == p).map(|(_, m)| m.clone()).collect();
        if models.is_empty() {
            let Some(m) = entry.and_then(|c| c.assistant).and_then(|a| a.multimodal_model) else {
                println!("{p}: no vision model in the catalogue; name one with --model");
                continue;
            };
            models.push(m.to_string());
        }
        for model in models {
            out.push(Subject { provider: p.clone(), model, wire, key: key.clone() });
        }
    }
    Ok(out)
}

fn question(label: &str) -> String {
    format!("Where is the button labelled \"{label}\"?")
}

const POINT_DESCRIPTION: &str = "Mark a place on the user's screen so they can see where to \
    click. x and y are a position on the screenshot.";

fn openai_body(model: &str, provider: &str, label: &str, ask: Ask<'_>) -> Value {
    let png_b64 = &ask.frame.png_b64;
    let mut body = json!({
        "model": model,
        "max_completion_tokens": 2048,
        "messages": [
            { "role": "system", "content": ask.system() },
            { "role": "user", "content": [
                { "type": "text", "text": question(label) },
                { "type": "image_url",
                  "image_url": { "url": format!("data:image/png;base64,{png_b64}") } }
            ]}
        ],
        "tools": [{ "type": "function", "function": {
            "name": "point", "description": POINT_DESCRIPTION, "parameters": ask.schema()
        }}],
        "tool_choice": "required"
    });
    // The assistant sends this to Gemini to keep thinking short; measure the
    // model the way it will be used.
    // OpenAI's luna models refuse function tools on chat completions unless
    // reasoning is off; the assistant sends the same.
    match provider {
        "gemini" => body["reasoning_effort"] = json!("low"),
        "openai" => body["reasoning_effort"] = json!("none"),
        _ => {}
    }
    body
}

fn anthropic_body(model: &str, label: &str, ask: Ask<'_>) -> Value {
    let png_b64 = &ask.frame.png_b64;
    json!({
        "model": model,
        "max_tokens": 1024,
        "system": ask.system(),
        "messages": [{ "role": "user", "content": [
            { "type": "image",
              "source": { "type": "base64", "media_type": "image/png", "data": png_b64 } },
            { "type": "text", "text": question(label) }
        ]}],
        "tools": [{
            "name": "point", "description": POINT_DESCRIPTION, "input_schema": ask.schema()
        }],
        "tool_choice": { "type": "tool", "name": "point" }
    })
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn xy(args: &Value) -> Option<(f64, f64)> {
    Some((number(args.get("x")?)?, number(args.get("y")?)?))
}

/// `(left, top, right, bottom)` as the model wrote them.
fn ltrb(args: &Value) -> Option<(f64, f64, f64, f64)> {
    let n = |k: &str| number(args.get(k)?);
    Some((n("left")?, n("top")?, n("right")?, n("bottom")?))
}

/// The arguments of the tool call in a reply, in either wire format.
fn tool_args(wire: Wire, reply: &Value) -> Option<Value> {
    match wire {
        Wire::OpenAi(_) => {
            let call = reply.pointer("/choices/0/message/tool_calls/0/function/arguments")?;
            match call {
                Value::String(s) => serde_json::from_str(s).ok(),
                other => Some(other.clone()),
            }
        }
        Wire::Anthropic => reply
            .get("content")?
            .as_array()?
            .iter()
            .find(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
            .and_then(|b| b.get("input").cloned()),
    }
}

/// Read the point out of a reply, in either wire format.
fn parse_point(wire: Wire, reply: &Value) -> Option<(f64, f64)> {
    xy(&tool_args(wire, reply)?)
}

/// How well an answered box matches a button: the share of their combined
/// area that both cover (1.0 is exact), and the largest distance any one
/// edge is from where it should be, in page pixels.
fn box_fit(t: &Target, b: (f64, f64, f64, f64)) -> (f64, f64) {
    let (l, top, r, bot) = (b.0.min(b.2), b.1.min(b.3), b.0.max(b.2), b.1.max(b.3));
    let (tl, tt) = (f64::from(t.x), f64::from(t.y));
    let (tr, tb) = (f64::from(t.x + t.w), f64::from(t.y + t.h));
    let inter = (r.min(tr) - l.max(tl)).max(0.0) * (bot.min(tb) - top.max(tt)).max(0.0);
    let union = (r - l).mul_add(bot - top, (tr - tl) * (tb - tt)) - inter;
    let iou = if union > 0.0 { inter / union } else { 0.0 };
    let edge = (l - tl).abs().max((top - tt).abs()).max((r - tr).abs()).max((bot - tb).abs());
    (iou, edge)
}

/// One question and what came back.
#[derive(Debug, Clone)]
struct Shot {
    label: &'static str,
    width: u32,
    /// Where the answer falls on the page, in page pixels. `None` when the
    /// model gave no usable point.
    at: Option<(f64, f64)>,
    hit: bool,
    distance: Option<f64>,
    /// For a box: overlap with the button, and its worst edge in pixels.
    fit: Option<(f64, f64)>,
    ms: u128,
    error: Option<String>,
}

async fn post(
    http: &reqwest::Client,
    subject: &Subject,
    target: &Target,
    ask: Ask<'_>,
) -> Result<Value> {
    let mut wait = Duration::from_secs(2);
    for attempt in 0..4 {
        let req = match subject.wire {
            Wire::OpenAi(url) => http.post(url).bearer_auth(&subject.key).json(&openai_body(
                &subject.model,
                &subject.provider,
                target.label,
                ask,
            )),
            Wire::Anthropic => http
                .post(ANTHROPIC_ENDPOINT)
                .header("x-api-key", &subject.key)
                .header("anthropic-version", ANTHROPIC_VERSION)
                .json(&anthropic_body(&subject.model, target.label, ask)),
        };
        let resp = req.timeout(REQUEST_TIMEOUT).send().await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp.json().await?);
        }
        let text = resp.text().await.unwrap_or_default();
        let busy = status.as_u16() == 429 || status.is_server_error();
        if !busy || attempt == 3 {
            let short: String = text.chars().take(300).collect();
            bail!("HTTP {status}: {short}");
        }
        tokio::time::sleep(wait).await;
        wait *= 3;
    }
    unreachable!("the loop returns or bails on its last pass")
}

async fn shoot(http: &reqwest::Client, subject: &Subject, target: &Target, ask: Ask<'_>) -> Shot {
    let started = Instant::now();
    let reply = post(http, subject, target, ask).await;
    let ms = started.elapsed().as_millis();
    let mut shot = Shot {
        label: target.label,
        width: target.w,
        at: None,
        hit: false,
        distance: None,
        fit: None,
        ms,
        error: None,
    };
    // A box is also scored as a point, by its middle, so the two ways of
    // asking can be read side by side.
    let answer = reply.map(|v| {
        if ask.boxes {
            tool_args(subject.wire, &v).as_ref().and_then(ltrb).map(|(l, t, r, b)| {
                let (l, t) = ask.on_page(l, t);
                let (r, b) = ask.on_page(r, b);
                ((f64::midpoint(l, r), f64::midpoint(t, b)), Some((l, t, r, b)))
            })
        } else {
            parse_point(subject.wire, &v).map(|(x, y)| (ask.on_page(x, y), None))
        }
    });
    match answer {
        Err(e) => shot.error = Some(format!("{e:#}")),
        Ok(None) => shot.error = Some("no point in the reply".into()),
        Ok(Some(((px, py), boxed))) => {
            shot.at = Some((px, py));
            shot.hit = target.contains(px, py);
            shot.distance = Some(target.centre_distance(px, py));
            shot.fit = boxed.map(|b| box_fit(target, b));
        }
    }
    shot
}

fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len().is_multiple_of(2) {
        f64::midpoint(values[mid - 1], values[mid])
    } else {
        values[mid]
    })
}

/// What one model did at one image size.
struct Tally {
    /// Hits and questions per size class, narrowest first.
    by_class: [(usize, usize); 5],
    gate_rate: f64,
    median_px: Option<f64>,
    median_ms: Option<f64>,
    unanswered: usize,
    /// For boxes: median overlap, how many have every edge within
    /// [`EDGE_OK`] pixels, how many were boxes at all, and the median worst
    /// edge.
    boxes: Option<(f64, usize, usize, f64)>,
}

/// An outline drawn this far off still reads as "around this control".
const EDGE_OK: f64 = 8.0;

fn tally(shots: &[Shot]) -> Tally {
    let mut by_class = [(0usize, 0usize); 5];
    for s in shots {
        if let Some(c) = SIZES.iter().position(|(w, _)| *w == s.width) {
            by_class[c].1 += 1;
            by_class[c].0 += usize::from(s.hit);
        }
    }
    let gated: Vec<&Shot> = shots.iter().filter(|s| s.width >= GATE_MIN_WIDTH).collect();
    let gate_rate = if gated.is_empty() {
        0.0
    } else {
        gated.iter().filter(|s| s.hit).count() as f64 / gated.len() as f64
    };
    let mut px: Vec<f64> = shots.iter().filter_map(|s| s.distance).collect();
    let mut ms: Vec<f64> =
        shots.iter().filter(|s| s.error.is_none()).map(|s| s.ms as f64).collect();
    let fits: Vec<(f64, f64)> = shots.iter().filter_map(|s| s.fit).collect();
    let boxes = (!fits.is_empty()).then(|| {
        let mut iou: Vec<f64> = fits.iter().map(|f| f.0).collect();
        let mut edge: Vec<f64> = fits.iter().map(|f| f.1).collect();
        let tight = fits.iter().filter(|f| f.1 <= EDGE_OK).count();
        (median(&mut iou).unwrap_or(0.0), tight, fits.len(), median(&mut edge).unwrap_or(0.0))
    });
    Tally {
        boxes,
        by_class,
        gate_rate,
        median_px: median(&mut px),
        median_ms: median(&mut ms),
        unanswered: shots.iter().filter(|s| s.at.is_none()).count(),
    }
}

fn row(subject: &Subject, ask: Ask<'_>, t: &Tally) -> String {
    let mut s = format!(
        "{:<10} {:<28} {:>5} {:<6} ",
        subject.provider,
        subject.model,
        ask.frame.edge,
        ask.coords.name()
    );
    if let Some((iou, tight, of, edge)) = t.boxes {
        let _ = write!(
            s,
            " boxes: overlap {iou:.2}  every edge within {EDGE_OK:.0} px {tight}/{of}  worst \
             edge {edge:.0} px  middle on the button {}/{}  {} s",
            t.by_class.iter().map(|c| c.0).sum::<usize>(),
            t.by_class.iter().map(|c| c.1).sum::<usize>(),
            t.median_ms.map_or_else(|| "-".into(), |v| format!("{:.1}", v / 1000.0)),
        );
        if t.unanswered > 0 {
            let _ = write!(s, "  ({} unanswered)", t.unanswered);
        }
        return s;
    }
    for (i, (hits, asked)) in t.by_class.iter().enumerate() {
        let _ = write!(s, " {:>3}px {hits}/{asked}", SIZES[i].0);
    }
    let _ = write!(
        s,
        "   {GATE_MIN_WIDTH}px+ {:>3.0}%  off by {:>4} px  {:>5} s",
        t.gate_rate * 100.0,
        t.median_px.map_or_else(|| "-".into(), |v| format!("{v:.0}")),
        t.median_ms.map_or_else(|| "-".into(), |v| format!("{:.1}", v / 1000.0)),
    );
    if t.unanswered > 0 {
        let _ = write!(s, "  ({} unanswered)", t.unanswered);
    }
    s
}

fn find_browser() -> Result<&'static str> {
    ["chromium", "chromium-browser", "google-chrome", "google-chrome-stable"]
        .into_iter()
        .find(|b| fono_core::screen_capture::which_binary(b))
        .ok_or_else(|| anyhow!("no Chromium or Chrome on the PATH to render the page with"))
}

/// Render the page to a PNG of exactly the page size.
fn render(html: &Path, png: &Path) -> Result<()> {
    let browser = find_browser()?;
    // The page is one we wrote a moment ago, so running without the sandbox
    // gives nothing away, and it is the only way the browser starts as root.
    let out = Command::new(browser)
        .args(["--headless", "--no-sandbox", "--disable-gpu", "--hide-scrollbars"])
        .arg("--force-device-scale-factor=1")
        .arg(format!("--window-size={PAGE_W},{PAGE_H}"))
        .arg(format!("--screenshot={}", png.display()))
        .arg(format!("file://{}", html.display()))
        .output()
        .with_context(|| format!("could not start {browser}"))?;
    let bytes = std::fs::read(png).with_context(|| {
        format!("{browser} wrote no screenshot: {}", String::from_utf8_lossy(&out.stderr))
    })?;
    let dims = fono_core::screen_capture::parse_png_dimensions(&bytes);
    if dims != Some((PAGE_W, PAGE_H)) {
        bail!(
            "the screenshot is {dims:?}, not {PAGE_W} by {PAGE_H}; the rectangles would be wrong"
        );
    }
    Ok(())
}

/// Reduce the screenshot so its long edge is `edge`, the way the capture path
/// does. An edge at or above the page's is the page as rendered.
fn resized(full: &Path, edge: u32, dir: &Path) -> Result<PathBuf> {
    if edge >= PAGE_W.max(PAGE_H) {
        return Ok(full.to_path_buf());
    }
    let out = dir.join(format!("page-{edge}.png"));
    let status = Command::new("magick")
        .arg(full)
        .args(["-resize", &format!("{edge}x{edge}>")])
        .arg(&out)
        .status()
        .context("could not start `magick` (ImageMagick) to resize the screenshot")?;
    if !status.success() {
        bail!("`magick` failed to resize the screenshot to {edge} px");
    }
    Ok(out)
}

fn stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    format!("{secs}")
}

fn report_entry(subject: &Subject, ask: Ask<'_>, t: &Tally, shots: &[Shot]) -> Value {
    json!({
        "provider": subject.provider,
        "model": subject.model,
        "long_edge": ask.frame.edge,
        "coords": ask.coords.name(),
        "gate_rate": t.gate_rate,
        "passes": t.gate_rate >= GATE_RATE,
        "median_px": t.median_px,
        "median_ms": t.median_ms,
        "unanswered": t.unanswered,
        "by_width": SIZES.iter().zip(t.by_class).map(|((w, _), (hits, asked))| {
            json!({ "width": w, "hits": hits, "asked": asked })
        }).collect::<Vec<_>>(),
        "shots": shots.iter().map(|s| json!({
            "label": s.label, "width": s.width, "hit": s.hit,
            "at": s.at.map(|(x, y)| [x.round(), y.round()]),
            "distance": s.distance.map(f64::round),
            "overlap": s.fit.map(|f| (f.0 * 100.0).round() / 100.0),
            "worst_edge": s.fit.map(|f| f.1.round()),
            "ms": s.ms as u64, "error": s.error,
        })).collect::<Vec<_>>(),
    })
}

/// Draw the page, ask every model about every button, and write the results.
pub async fn run(paths: &Paths, args: &Args) -> Result<()> {
    let dir = args
        .out
        .clone()
        .unwrap_or_else(|| paths.state_dir.join("bench").join("point").join(stamp()));
    std::fs::create_dir_all(&dir)?;
    let dir = dir.canonicalize()?;

    let all = layout();
    let html = dir.join("page.html");
    std::fs::write(&html, page_html(&all))?;
    let full = dir.join("page.png");
    render(&html, &full)?;
    let mut images = Vec::new();
    for &edge in &args.sizes {
        let path = resized(&full, edge, &dir)?;
        let bytes = std::fs::read(&path)?;
        let (w, h) = fono_core::screen_capture::parse_png_dimensions(&bytes)
            .with_context(|| format!("{} is not a PNG", path.display()))?;
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        images.push(Frame { edge, w, h, png_b64 });
    }
    println!("page and images are in {}", dir.display());
    if args.page_only {
        return Ok(());
    }

    let per_class = args.limit.unwrap_or(usize::MAX);
    let mut taken = [0usize; 5];
    let targets: Vec<Target> = all
        .into_iter()
        .filter(|t| {
            let c = SIZES.iter().position(|(w, _)| *w == t.w).unwrap_or(0);
            taken[c] += 1;
            taken[c] <= per_class
        })
        .collect();

    let secrets = Secrets::load(&paths.secrets_file()).unwrap_or_default();
    let subjects = subjects(args, &secrets)?;
    if subjects.is_empty() {
        bail!("nothing to measure: no provider had both a key and a vision model");
    }
    let http = reqwest::Client::new();
    let mut report = Vec::new();
    for subject in &subjects {
        for frame in &images {
            for &coords in &args.coords {
                let ask = Ask { frame, coords, boxes: args.boxes };
                let shots: Vec<Shot> = futures::stream::iter(&targets)
                    .map(|t| shoot(&http, subject, t, ask))
                    .buffered(args.concurrency.max(1))
                    .collect()
                    .await;
                let t = tally(&shots);
                println!("{}", row(subject, ask, &t));
                if let Some(e) = shots.iter().find_map(|s| s.error.as_deref()) {
                    println!("           first failure: {e}");
                }
                report.push(report_entry(subject, ask, &t, &shots));
            }
        }
    }
    let results = dir.join("results.json");
    std::fs::write(&results, serde_json::to_string_pretty(&report)?)?;
    println!(
        "\nA model passes at {:.0}% hits on buttons {GATE_MIN_WIDTH} px and wider. Details: {}",
        GATE_RATE * 100.0,
        results.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_has_forty_buttons_that_fit_and_do_not_touch() {
        let t = layout();
        assert_eq!(t.len(), 40);
        for (w, _) in SIZES {
            assert_eq!(t.iter().filter(|b| b.w == w).count(), 8, "width {w}");
        }
        for (i, a) in t.iter().enumerate() {
            assert!(a.x + a.w <= PAGE_W && a.y + a.h <= PAGE_H, "{} runs off the page", a.label);
            for b in &t[i + 1..] {
                let apart =
                    a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                assert!(apart, "{} overlaps {}", a.label, b.label);
            }
        }
    }

    #[test]
    fn no_two_buttons_share_a_label() {
        let mut labels: Vec<&str> = layout().iter().map(|t| t.label).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), 40);
    }

    #[test]
    fn the_page_is_the_same_every_time() {
        let (a, b) = (layout(), layout());
        assert!(a.iter().zip(&b).all(|(x, y)| (x.x, x.y, x.label) == (y.x, y.y, y.label)));
    }

    #[test]
    fn every_button_is_written_into_the_page() {
        let t = layout();
        let html = page_html(&t);
        assert_eq!(html.matches("<button").count(), 40);
        assert!(html.contains(&format!("left:{}px;top:{}px", t[7].x, t[7].y)));
    }

    #[test]
    fn a_point_is_read_from_either_wire_format() {
        let openai = json!({"choices": [{"message": {"tool_calls": [{"function": {
            "name": "point", "arguments": "{\"x\": 250, \"y\": \"500\"}"
        }}]}}]});
        assert_eq!(parse_point(Wire::OpenAi(""), &openai), Some((250.0, 500.0)));
        let anthropic = json!({"content": [
            {"type": "text", "text": "Here."},
            {"type": "tool_use", "name": "point", "input": {"x": 10, "y": 990.5}}
        ]});
        assert_eq!(parse_point(Wire::Anthropic, &anthropic), Some((10.0, 990.5)));
        assert_eq!(parse_point(Wire::Anthropic, &json!({"content": []})), None);
    }

    #[test]
    fn an_answer_is_mapped_to_the_page_under_either_convention() {
        let frame = Frame { edge: 1280, w: 1280, h: 800, png_b64: String::new() };
        let scale = Ask { frame: &frame, coords: Coords::Scale, boxes: false };
        let pixels = Ask { frame: &frame, coords: Coords::Pixels, boxes: false };
        assert_eq!(scale.on_page(500.0, 250.0), (960.0, 300.0));
        assert_eq!(pixels.on_page(640.0, 200.0), (960.0, 300.0));
        assert!(pixels.system().contains("1280 pixels wide and 800 pixels high"));
        assert_eq!(pixels.schema()["properties"]["y"]["maximum"], 800);
        assert_eq!(scale.schema()["properties"]["x"]["maximum"], 1000);
    }

    #[test]
    fn a_box_is_scored_by_overlap_and_by_its_worst_edge() {
        let t = Target { label: "x", x: 100, y: 200, w: 40, h: 20 };
        let (iou, edge) = box_fit(&t, (100.0, 200.0, 140.0, 220.0));
        assert!((iou - 1.0).abs() < 1e-9 && edge.abs() < 1e-9);
        // Shifted right by half its width: a third of the combined area.
        let (iou, edge) = box_fit(&t, (120.0, 200.0, 160.0, 220.0));
        assert!((iou - 1.0 / 3.0).abs() < 1e-9, "{iou}");
        assert!((edge - 20.0).abs() < 1e-9);
        // Corners given the other way round are the same box.
        let (iou, _) = box_fit(&t, (140.0, 220.0, 100.0, 200.0));
        assert!((iou - 1.0).abs() < 1e-9);
        assert!(box_fit(&t, (500.0, 500.0, 520.0, 510.0)).0.abs() < 1e-9);
    }

    #[test]
    fn a_hit_is_inside_the_button_and_a_miss_is_measured_from_its_centre() {
        let t = Target { label: "x", x: 100, y: 200, w: 40, h: 20 };
        assert!(t.contains(100.0, 200.0));
        assert!(t.contains(139.9, 219.9));
        assert!(!t.contains(140.0, 210.0));
        assert!((t.centre_distance(120.0, 210.0)).abs() < 1e-9);
        assert!((t.centre_distance(123.0, 214.0) - 5.0).abs() < 1e-9);
    }

    #[test]
    fn the_pass_mark_ignores_the_narrowest_buttons() {
        let shot = |width, hit| Shot {
            label: "x",
            width,
            at: Some((0.0, 0.0)),
            hit,
            distance: Some(1.0),
            fit: None,
            ms: 10,
            error: None,
        };
        let t = tally(&[shot(24, false), shot(24, false), shot(32, true), shot(200, true)]);
        assert!((t.gate_rate - 1.0).abs() < 1e-9);
        assert_eq!(t.by_class[0], (0, 2));
        assert_eq!(t.by_class[4], (1, 1));
    }
}
