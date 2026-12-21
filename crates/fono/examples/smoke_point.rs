// SPDX-License-Identifier: GPL-3.0-only
//! End-to-end check of the assistant pointing at the screen.
//!
//! Asks a cloud assistant a "where is" question as text, lets it take a real
//! screenshot of the display in `DISPLAY` and draw a real mark, and prints
//! every step with the screen pixel it marked. The mark stays up for a few
//! seconds so it can be looked at or captured.
//!
//! ```sh
//! cargo run --example smoke_point -p fono -- openrouter "Where is the Margins button?"
//! ```
//!
//! Sends a screenshot of the focused window to the provider named.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use fono_assistant::{AssistantContext, ConversationHistory, ScreenPoint};
use fono_core::config::Config;
use fono_core::screen_capture::GrabberProbe;
use fono_core::{Paths, Secrets};
use futures::stream::StreamExt;

/// On macOS marks are drawn by AppKit, which runs on the main thread only:
/// the main thread runs the same pump the daemon uses and the check runs
/// beside it, as in the daemon.
#[cfg(all(target_os = "macos", feature = "tray", feature = "interactive"))]
fn main() -> Result<()> {
    let jobs = fono_tray::install_main_pump().ok_or_else(|| anyhow!("pump installed twice"))?;
    fono_overlay::backends::macos::set_main_thread_dispatcher(Box::new(fono_tray::dispatch_main));
    let work = std::thread::spawn(|| {
        let result = tokio::runtime::Runtime::new()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(check()));
        fono_tray::stop_main_pump();
        result
    });
    fono_tray::run_main_pump(jobs);
    work.join().map_err(|_| anyhow!("the check panicked"))?
}

#[cfg(not(all(target_os = "macos", feature = "tray", feature = "interactive")))]
#[tokio::main]
async fn main() -> Result<()> {
    check().await
}

async fn check() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let backend = args.next().ok_or_else(|| anyhow!("usage: smoke_point <backend> <question>"))?;
    let question = args.next().ok_or_else(|| anyhow!("usage: smoke_point <backend> <question>"))?;
    let hold: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(4);

    let paths = Paths::resolve()?;
    let secrets = Secrets::load(&paths.secrets_file()).unwrap_or_default();
    let mut cfg = Config::default();
    cfg.assistant.enabled = true;
    cfg.assistant.backend = fono_core::providers::parse_llm_backend(&backend)
        .ok_or_else(|| anyhow!("unknown backend {backend}"))?;
    cfg.assistant.prefer_vision = true;

    let assistant = fono_assistant::build_assistant(&cfg.assistant, &secrets, Path::new("."))?
        .ok_or_else(|| anyhow!("no assistant for {backend}"))?;
    println!("model: {}", assistant.model().unwrap_or_default());

    let probe = GrabberProbe::detect();
    let marked: Arc<Mutex<Option<ScreenPoint>>> = Arc::new(Mutex::new(None));
    let mut point = fono::marks::point_tool(&cfg)
        .ok_or_else(|| anyhow!("{backend} cannot point here (no display, or model unknown)"))?;
    println!("coords: {:?}", point.coords);
    let (draw, seen) = (point.mark.clone(), Arc::clone(&marked));
    point.mark = Arc::new(move |p: ScreenPoint| {
        *seen.lock().unwrap() = Some(p.clone());
        draw(p)
    });

    let ctx = AssistantContext {
        system_prompt: cfg.assistant.prompt_main.clone(),
        instructions: None,
        speaker_note: None,
        language: None,
        history: ConversationHistory::default().snapshot(),
        active_window_context: None,
        screen_capture: Some(Arc::new(move |mode| {
            let img = probe.capture(mode, None);
            if let Ok(i) = &img {
                println!(
                    "screenshot: {}x{} via {}, on screen at {:?}",
                    i.width, i.height, i.tool, i.area
                );
            }
            img
        })),
        point: Some(point),
        actions: None,
        prefer_vision: true,
        max_new_tokens: None,
        allow_brain_capture: false,
    };

    let started = Instant::now();
    let mut stream = assistant.reply_stream(&question, &ctx).await?;
    let mut said = String::new();
    while let Some(item) = stream.next().await {
        let d = item?;
        if let Some(t) = &d.tool_event {
            println!("[{:>5} ms] tool: {t:?}", started.elapsed().as_millis());
        }
        said.push_str(&d.text);
    }
    println!("[{:>5} ms] said: {}", started.elapsed().as_millis(), said.trim());
    match marked.lock().unwrap().as_ref() {
        Some(p) => println!(
            "MARK {:?} {:?} from {:.3},{:.3} to {:.3},{:.3} {:?}",
            p.shape, p.area, p.left, p.top, p.right, p.bottom, p.label
        ),
        None => println!("MARK none"),
    }
    tokio::time::sleep(Duration::from_secs(hold)).await;
    Ok(())
}
